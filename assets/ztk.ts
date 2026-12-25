// ztk extension for pi and omp. Written by `ztk install`, removed by `ztk uninstall`; edits are lost.
import { type ChildProcess, spawn } from "node:child_process";
import { readFileSync, statSync } from "node:fs";

const ZTK = "ztk";

/** How long the child may work on one request. */
const REQUEST_MS = 20_000;
/** How long a result may wait in all: below the 30 s after which omp ignores a handler. */
const RESULT_MS = 27_000;
const OPEN_MS = 5_000;
const EXIT_MS = 1_000;
const RESTARTS = 3;
/** Largest original `ztk serve` reads (`FULL_BYTES` in `serve.rs`). */
const FULL_BYTES = 4 * 1024 * 1024;

/** One line either host adds below a tool's own output. */
const NOTICE = new RegExp(
	`^(?:\\[(?:${[
		"exit code -?\\d+",
		"took [\\d.]+s",
		"timed out.*",
		"timeout clamped: .*",
		"shell busy; state not kept",
		"jobs invisible to .*",
		"ended by exit/errexit",
		"next call: .*",
		"output incomplete: .*",
		"output summarized by the .*",
		"raw output: .*",
		"Showing .*",
		"Some lines truncated to .*",
		"Full output was not saved .*",
		"\\d+ more lines in file\\. .*",
		"\\d+ (?:matches|results) limit reached.*",
	].join("|")})\\]|Command (?:exited with code -?\\d+|timed out after .*|terminated without an exit code))$`,
);
/** Notices about the host's own cut: untrue once the text comes from the complete output. */
const HOST_CUT = /^\[(?:Showing |Some lines truncated |output summarized |raw output: )/;
const EXIT_CODE = /^(?:\[exit code |Command exited with code )/;
/** What omp puts above the output of a command that did not end by itself; the complete output lacks it. */
const LEAD = /^\[(?:timed out(?: after \d+s)?|output incomplete: .*)\]\n/;
/** `[src/a.ts#1F77]` or `## a.ts#1F77`: edits refer to the rows below it. */
const HASHLINE = /^(?:\[.+|#+ .+)#[0-9A-F]{4}\]?$/m;
const SELECTOR = /(?::(?:raw|-?\d[\d,+-]*))+$/;
/** How much of each text stands in for an intent the call does not carry. */
const PURPOSE_CHARS = 300;

type Reply = { id: number; text?: string; rule?: string; error?: string };
type Block = { type: "text"; text: string } | { type: "toolCall"; id: string; name: string; arguments: unknown };
type Message = { role: string; content: string | Block[]; toolCallId?: string; synthetic?: boolean };
type Page = { path: string; lines: string[]; shown: string[]; firstLine: number; selected: boolean };
type Request = { op: Record<string, unknown>; limit: number; answer: (reply?: Reply) => void };

/** What we use of either host's extension API; fields one host lacks are optional. */
interface Host {
	on(event: "session_start" | "session_shutdown", handler: (event: unknown, ctx: Context) => void | Promise<void>): void;
	on(
		event: "before_agent_start",
		handler: (event: { systemPrompt: string | string[] }, ctx: Context) => Promise<{ systemPrompt: string | string[] } | undefined>,
	): void;
	on(event: "context", handler: (event: { messages: HostMessage[] }, ctx: Context) => void): void;
	on(
		event: "tool_result",
		handler: (event: ToolResult, ctx: Context) => Promise<{ content: { type: "text"; text: string }[] } | undefined>,
	): void;
}
interface Context {
	cwd: string;
	signal?: AbortSignal;
	sessionManager: Sessions;
}
interface Sessions {
	getSessionId(): string;
	getLeafEntry(): Entry | undefined;
	getEntry(id: string): Entry | undefined;
	/** omp only. */
	getArtifactPath?(id: string): Promise<string | null>;
}
interface Entry {
	type: string;
	parentId?: string | null;
	message?: HostMessage;
}
interface HostMessage {
	role: string;
	content?: string | HostBlock[];
	summary?: string;
	output?: string;
	toolCallId?: string;
	synthetic?: boolean;
	excludeFromContext?: boolean;
}
interface HostBlock {
	type: string;
	text?: string;
	id?: string;
	name?: string;
	arguments?: unknown;
	intent?: string;
}
interface ToolResult {
	toolName: string;
	toolCallId: string;
	parentToolCallId?: string;
	input: { path?: string; offset?: number; limit?: number };
	content: HostBlock[];
	details?: Details;
	structuredContent?: { exit_code?: number };
	isError: boolean;
}
interface Details {
	exitCode?: number;
	raw?: boolean;
	path?: string;
	perFileResults?: unknown[];
	async?: unknown;
	backgroundJobs?: unknown[];
	spotlight?: unknown;
	/** pi. */
	fullOutputPath?: string;
	truncation?: { firstLineExceedsLimit?: boolean };
	/** omp's outline of a source file. */
	summary?: unknown;
	rowPrefixes?: boolean;
	displayContent?: { lineNumbers?: (number | null)[] };
	meta?: {
		source?: { type: string; value: string };
		truncation?: Artifact;
		minimized?: Artifact;
		limits?: { columnTruncated?: Artifact };
	};
}
interface Artifact {
	artifactId?: string;
	artifactElidedBytes?: number;
}

export default function (pi: Host) {
	let child: ChildProcess | undefined;
	let session: string | undefined;
	let omp = false;
	/** Children lost since the last answered result. */
	let crashes = 0;
	let lastId = 0;
	/** The child has the first one; it answers one at a time, so the others wait here and can still be withdrawn. */
	const queue: Request[] = [];
	let deadline: NodeJS.Timeout | undefined;
	/** The model's context, and what the child was told of it. */
	let model: Message[] = [];
	let known: Message[] = [];
	let rule: string | undefined;
	let opened: Promise<void> = Promise.resolve();

	/** Gives up on a child that ended, failed or hangs; every waiting result stays as the host made it. */
	function lose(dead: ChildProcess) {
		if (dead !== child) return;
		child = undefined;
		crashes++;
		dead.kill("SIGKILL");
		giveUp();
	}

	function giveUp() {
		clearTimeout(deadline);
		for (const request of queue.splice(0)) request.answer();
	}

	/** Hands the first request to the child. */
	function send() {
		const to = child;
		if (!to || !queue.length) return;
		deadline = setTimeout(() => lose(to), queue[0].limit);
		to.stdin!.write(`${JSON.stringify({ id: ++lastId, ...queue[0].op }, wellFormed)}\n`);
	}

	function start(cwd: string) {
		let started: ChildProcess;
		try {
			started = spawn(process.env.ZTK_BIN || ZTK, ["serve"], { cwd, stdio: ["pipe", "pipe", "ignore"], windowsHide: true });
		} catch {
			crashes++;
			return;
		}
		child = started;
		const failed = () => lose(started);
		started.on("error", failed);
		started.on("close", failed);
		started.stdin!.on("error", failed);
		started.stdout!.on("error", failed);
		let rest = "";
		started.stdout!.setEncoding("utf8").on("data", (chunk: string) => {
			const lines = (rest + chunk).split("\n");
			rest = lines.pop()!;
			for (const line of lines) {
				let reply: Reply;
				try {
					reply = JSON.parse(line);
				} catch {
					return failed();
				}
				if (started !== child || reply.id !== lastId || !queue.length) continue;
				clearTimeout(deadline);
				const { op, answer } = queue.shift()!;
				if (op.op === "result" && !reply.error) crashes = 0;
				answer(reply);
				send();
			}
		});
		// The child must not keep a finished host alive; a waiting result does so with its timer.
		for (const handle of [started, started.stdin, started.stdout]) {
			if (handle && "unref" in handle && typeof handle.unref === "function") handle.unref();
		}
	}

	function ask(op: Record<string, unknown>, limit = REQUEST_MS): Promise<Reply | undefined> {
		if (!child) return Promise.resolve(undefined);
		const { promise, resolve } = Promise.withResolvers<Reply | undefined>();
		if (queue.push({ op, limit, answer: resolve }) === 1) send();
		return promise;
	}

	/** Asks about a result. The host gets its own text back when it is aborted or the queue is too long. */
	async function askResult(op: Record<string, unknown>, signal?: AbortSignal): Promise<Reply | undefined> {
		if (!child || signal?.aborted) return;
		const { promise, resolve } = Promise.withResolvers<Reply | undefined>();
		const request: Request = { op, limit: REQUEST_MS, answer: resolve };
		const leave = () => {
			// The child still answers the first one, and the next must wait for that.
			if (queue.indexOf(request) > 0) queue.splice(queue.indexOf(request), 1);
			resolve(undefined);
		};
		const timer = setTimeout(leave, RESULT_MS);
		signal?.addEventListener("abort", leave);
		if (queue.push(request) === 1) send();
		const reply = await promise;
		clearTimeout(timer);
		signal?.removeEventListener("abort", leave);
		return reply;
	}

	/** Has a child running with the host's current session open. */
	function ready(ctx: Context) {
		omp = isOmp(ctx);
		const current = ctx.sessionManager.getSessionId();
		const switched = current !== session;
		if (switched) {
			session = current;
			crashes = 0;
			model = [];
		}
		const fresh = !child && crashes <= RESTARTS;
		if (fresh) start(ctx.cwd);
		if (!child || !(fresh || switched)) return;
		known = [];
		opened = ask({ op: "open", host: omp ? "omp" : "pi", session, cwd: ctx.cwd }, OPEN_MS).then(reply => {
			rule ??= reply?.rule;
		});
	}

	/** Tells the child what changed in the model's context. */
	function sync() {
		const to = child;
		if (!to) return;
		const now = omp ? withoutStaleReads(model) : model;
		let keep = 0;
		while (keep < known.length && keep < now.length && same(known[keep], now[keep])) keep++;
		if (keep === known.length && keep === now.length) return;
		known = now;
		void ask({ op: "messages", keep, add: now.slice(keep) }).then(reply => {
			if (!reply?.error || keep === 0 || to !== child) return;
			known = [];
			sync();
		});
	}

	async function shape(event: ToolResult, ctx: Context): Promise<string | undefined> {
		const { toolName: tool, input, content, isError } = event;
		const details = event.details ?? {};
		const original = content.length === 1 && content[0].type === "text" ? content[0].text : undefined;
		if (!original || event.parentToolCallId) return;
		if (details.spotlight || details.async || details.backgroundJobs?.length) return;
		// The deny list sees one path per call.
		if (details.perFileResults && details.perFileResults.length > 1) return;
		if (tool !== "bash" && (isError || HASHLINE.test(original))) return;

		ready(ctx);
		let { body, trailer } = splitTrailer(original, isError);
		let lead = "";
		let args = input;
		let read: Page | undefined;
		let full: string | undefined;
		if (tool === "read" && !input.path) return;
		if (tool === "read" && details.summary) {
			// omp outlined the file: shape the file, and hand over the outline as what the model would see.
			const source = details.meta?.source;
			const lines = source?.type === "path" && !details.rowPrefixes ? fileLines(source.value) : undefined;
			if (!lines) return;
			body = original;
			trailer = [];
			full = source!.value;
			read = { path: input.path!, lines, shown: lines, firstLine: 1, selected: false };
		} else if (tool === "read" && omp) {
			read = ompPage(input.path!, body, details);
		} else if (tool === "read") {
			if (details.truncation?.firstLineExceedsLimit) return;
			const { path = "", offset, limit } = input;
			// pi reads offset 0 as line 1.
			const firstLine = offset || 1;
			const lines = splitLines(body);
			const selected = offset !== undefined || limit !== undefined;
			read = { path, lines, shown: lines, firstLine, selected };
			if (selected) args = { path: `${path}:${firstLine}-${limit === undefined ? "" : firstLine + limit - 1}` };
		} else if (tool === "edit" && !input.path && details.path) {
			args = { ...input, path: details.path };
		}
		if (!body) return;
		if (!read) {
			// pi names the file only in its notice when the command timed out.
			const path = omp
				? await ompOriginal(details, ctx.sessionManager)
				: (details.fullOutputPath ?? /Full output: (.+)\]$/m.exec(trailer.join("\n"))?.[1]);
			if (path && sizeOf(path) <= FULL_BYTES) full = path;
		}
		if (tool === "bash" && (full || isError)) {
			lead = LEAD.exec(body)?.[0] ?? "";
			body = body.slice(lead.length);
		}

		const turn = turnOf(event.toolCallId, ctx.sessionManager);
		if (turn) {
			// The call runs before `context` carries the message that made it.
			const message = toMessage(turn.message);
			const last = model.findLast(({ role }) => role === "assistant");
			if (!last || !same(last, message)) model = [...model, message];
		}
		sync();
		const reply = await askResult(
			{
				op: "result",
				call: event.toolCallId,
				tool,
				args,
				intent: turn?.call.intent?.trim() || purpose(model, turn?.message),
				text: body,
				full_path: full,
				read,
				raw: details.raw === true,
				// Undefined when the command was stopped before it ended.
				exit_code: isError ? (details.exitCode ?? event.structuredContent?.exit_code) : tool === "bash" ? 0 : undefined,
			},
			ctx.signal,
		);
		if (reply?.text === undefined) return;
		const text = lead + reply.text;
		const saysExit = reply.text.startsWith("[exit code ");
		const kept = trailer.filter(line => !(full && HOST_CUT.test(line)) && !(saysExit && EXIT_CODE.test(line)));
		return kept.length ? `${text}\n\n${kept.join("\n")}` : text;
	}

	pi.on("session_start", (_event, ctx) => ready(ctx));

	pi.on("before_agent_start", async (event, ctx) => {
		ready(ctx);
		await opened;
		const prompt = event.systemPrompt;
		if (!rule || prompt.includes(rule)) return;
		return { systemPrompt: Array.isArray(prompt) ? [...prompt, rule] : `${prompt}\n\n${rule}` };
	});

	pi.on("context", (event, ctx) => {
		ready(ctx);
		model = event.messages.filter(message => !message.excludeFromContext).map(toMessage);
		sync();
	});

	pi.on("tool_result", async (event, ctx) => {
		// The hosts print what a handler throws over their own screen.
		const text = await shape(event, ctx).catch(() => undefined);
		return text === undefined ? undefined : { content: [{ type: "text", text }] };
	});

	pi.on("session_shutdown", async () => {
		const last = child;
		if (!last) return;
		child = undefined;
		session = undefined;
		giveUp();
		const { promise, resolve } = Promise.withResolvers<void>();
		const timer = setTimeout(() => {
			last.kill("SIGKILL");
			resolve();
		}, EXIT_MS);
		last.on("close", () => {
			clearTimeout(timer);
			resolve();
		});
		last.stdin!.end();
		await promise;
	});
}

function isOmp(ctx: Context): boolean {
	return ctx.sessionManager.getArtifactPath !== undefined;
}

/** A cut can split an emoji, and serde refuses the lone surrogate. */
function wellFormed(_key: string, value: unknown): unknown {
	return typeof value === "string" ? value.toWellFormed() : value;
}

/** The form of `types::Message`. Summaries and the user's own commands keep their text in other fields. */
function toMessage(message: HostMessage): Message {
	const content = message.content ?? message.summary ?? message.output ?? "";
	return {
		role: message.role,
		content: typeof content === "string" ? content : content.flatMap(toBlock),
		toolCallId: message.toolCallId,
		synthetic: message.synthetic,
	};
}

function toBlock({ type, text, id, name, arguments: args }: HostBlock): Block[] {
	if (type === "text" && text) return [{ type, text }];
	if (type === "toolCall" && id && name) return [{ type, id, name, arguments: args }];
	return [];
}

/**
 * omp blanks a read once a newer one shows the same lines (`compaction.supersedeReads`, `readToolSupersedeKey`), and
 * does not know that ours may point back at the older one. So the older one does not count as shown: its result is
 * empty, also before the host has it.
 */
function withoutStaleReads(messages: Message[]): Message[] {
	const newer = new Set<string>();
	const stale = new Set<string>();
	for (const { content } of messages.toReversed()) {
		if (typeof content === "string") continue;
		for (const block of content.toReversed()) {
			if (block.type !== "toolCall" || block.name !== "read") continue;
			const args = block.arguments;
			const path = args && typeof args === "object" && "path" in args ? args.path : undefined;
			if (typeof path !== "string") continue;
			const file = path.replace(SELECTOR, "");
			// A read of the whole file replaces its ranges, but not `:raw` ones.
			if (newer.has(path) || (newer.has(file) && !path.slice(file.length).includes("raw"))) stale.add(block.id);
			newer.add(path);
		}
	}
	if (!stale.size) return messages;
	const present = new Set(messages.map(message => message.toolCallId));
	return messages.flatMap(message => {
		if (message.toolCallId && stale.has(message.toolCallId)) return [{ ...message, content: "" }];
		if (message.role !== "assistant" || typeof message.content === "string") return [message];
		const missing = message.content.flatMap(block =>
			block.type === "toolCall" && stale.has(block.id) && !present.has(block.id)
				? [{ role: "toolResult", content: "", toolCallId: block.id }]
				: [],
		);
		return [message, ...missing];
	});
}

/** The user's last request, then what the agent just said: that often only announces the call, so it comes second. */
function purpose(messages: Message[], turn?: HostMessage): string {
	const request = messages.findLast(message => message.role === "user" && !message.synthetic && textOf(message));
	return [request, turn && toMessage(turn)]
		.map(message => (message ? textOf(message).slice(0, PURPOSE_CHARS) : ""))
		.filter(Boolean)
		.join("\n");
}

function textOf({ content }: Message): string {
	if (typeof content === "string") return content.trim();
	return content.flatMap(block => (block.type === "text" ? [block.text] : [])).join("\n").trim();
}

/** The hosts copy their messages for every event, so only the content tells. */
function same(a: Message, b: Message): boolean {
	if (a.role !== b.role || a.toolCallId !== b.toolCallId) return false;
	if (typeof a.content === "string" || typeof b.content === "string") return a.content === b.content;
	const other = b.content;
	return (
		a.content.length === other.length &&
		a.content.every((block, i) => {
			const twin = other[i];
			if (block.type === "text") return twin.type === "text" && block.text === twin.text;
			return twin.type === "toolCall" && block.id === twin.id;
		})
	);
}

/** The assistant message that made the call, and the call with omp's `intent`. Finished siblings lie in between. */
function turnOf(id: string, sessions: Sessions): { message: HostMessage; call: HostBlock } | undefined {
	let entry = sessions.getLeafEntry();
	while (entry) {
		const message = entry.type === "message" ? entry.message : undefined;
		if (message?.role === "user") return;
		if (message?.role === "assistant" && Array.isArray(message.content)) {
			const call = message.content.find(block => block.type === "toolCall" && block.id === id);
			if (call) return { message, call };
		}
		entry = entry.parentId ? sessions.getEntry(entry.parentId) : undefined;
	}
}

/**
 * Takes the host's notices off the end. A tool's own last line that looks like one is put back like the rest, except
 * an exit code: the host adds one, and only to a failed command.
 */
function splitTrailer(text: string, failed: boolean): { body: string; trailer: string[] } {
	const trailer: string[] = [];
	let exits = failed ? 1 : 0;
	let end = text.length;
	for (;;) {
		let stop = end;
		while (stop > 0 && text[stop - 1] === "\n") stop--;
		if (stop === 0) break;
		const start = text.lastIndexOf("\n", stop - 1) + 1;
		const line = text.slice(start, stop);
		if (!NOTICE.test(line) || (EXIT_CODE.test(line) && exits-- === 0)) break;
		trailer.unshift(line);
		end = start;
	}
	return { body: trailer.length ? text.slice(0, end).replace(/\n{1,2}$/, "") : text, trailer };
}

/** The complete output behind omp's cut; undefined when omp saved none or only a sample. */
async function ompOriginal({ meta }: Details, sessions: Sessions): Promise<string | undefined> {
	const cut = meta?.minimized ?? meta?.truncation ?? meta?.limits?.columnTruncated;
	if (cut?.artifactId === undefined || cut.artifactElidedBytes) return;
	return (await sessions.getArtifactPath?.(cut.artifactId)) ?? undefined;
}

/** The lines omp's `read` shows; undefined for several ranges, folders and anything else without one block of lines. */
function ompPage(target: string, body: string, details: Details): Page | undefined {
	const numbers = details.displayContent?.lineNumbers ?? [];
	const firstLine = numbers[0];
	if (!firstLine || numbers.some((number, i) => number !== firstLine + i)) return;
	const shown = body.split("\n");
	if (shown.length === numbers.length + 1 && shown.at(-1) === "") shown.pop();
	if (shown.length !== numbers.length) return;
	let lines = details.rowPrefixes ? shown.map(line => line.replace(/^\d+\|/, "")) : shown;
	const source = details.meta?.source;
	if (details.meta?.limits?.columnTruncated && source?.type === "path") {
		const whole = fileLines(source.value)?.slice(firstLine - 1, firstLine - 1 + shown.length);
		if (whole?.length === shown.length) lines = whole;
	}
	const path = target.replace(SELECTOR, "");
	return { path, lines, shown, firstLine, selected: path !== target };
}

function sizeOf(path: string): number {
	return statSync(path, { throwIfNoEntry: false })?.size ?? Infinity;
}

/** Undefined for a file that is gone, too large or not text. */
function fileLines(path: string): string[] | undefined {
	if (sizeOf(path) > FULL_BYTES) return;
	const text = readFileSync(path, "utf8");
	return text.includes("\0") ? undefined : splitLines(text);
}

function splitLines(text: string): string[] {
	const lines = text.split("\n");
	if (lines.at(-1) === "") lines.pop();
	return lines;
}
