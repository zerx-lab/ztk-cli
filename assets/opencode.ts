// ztk plugin for opencode. Written by `ztk install`, removed by `ztk uninstall`; edits are lost.
import { spawn } from "node:child_process";

const ZTK = "ztk";
const RULE = "";

/** Above the 5 s `ztk` waits for a parallel call and the 15 s it waits for the ranking. */
const LIMIT_MS = 25_000;
/** Sessions whose context is kept. A call of any other one is shaped without it. */
const SESSIONS = 16;
/** How much of each text stands in for the intent the calls do not carry. */
const PURPOSE_CHARS = 300;

/** Our names for opencode's tools; any other tool keeps its own. */
const NAMES: Record<string, string> = {
	shell: "bash",
	subagent: "task",
	execute: "eval",
	webfetch: "web_fetch",
	websearch: "web_search",
};
/** Tools that answer with instructions or state, which must stay whole. */
const WHOLE: Record<string, true> = { skill: true, question: true, todowrite: true, todoread: true };
/** Starts what opencode itself writes as a user message. */
const INJECTED = /^\s*<(?:conversation-checkpoint|background-result)\b/;
const EXIT_CODE = /^Exit code: -?\d+$/;

/** What we use of opencode's plugin API. */
interface Context {
	location: { directory: string };
	tool: { hook(name: "execute.after", run: (event: ToolEvent) => Promise<void>): Promise<unknown> };
	session: {
		hook(name: "context", run: (event: ModelRequest) => void): Promise<unknown>;
		get(input: { sessionID: string }): Promise<{ location?: { directory?: string } }>;
		context(input: { sessionID: string }): Promise<readonly StoredMessage[]>;
	};
}
interface ToolEvent {
	tool: string;
	/** Called by the code of an `execute`, which gets the result in place of the model. */
	codemode: boolean;
	sessionID: string;
	messageID: string;
	id: string;
	input: unknown;
	status: "completed" | "error";
	result?: { content?: string | readonly Part[]; output?: unknown; metadata?: Record<string, unknown> };
}
interface ModelRequest {
	sessionID: string;
	system: { type: "text"; text: string }[];
	messages: readonly HostMessage[];
}
interface HostMessage {
	role: string;
	content: string | readonly Part[];
}
interface StoredMessage {
	id: string;
	content?: unknown;
}
interface Part {
	type: string;
	text?: string;
	id?: string;
	name?: string;
	input?: unknown;
	result?: { value?: unknown };
}

type Block = { type: "text"; text: string } | { type: "toolCall"; id: string; name: string; arguments: unknown };
type Message = { role: string; content: Block[]; toolCallId?: string; synthetic?: boolean };
type Page = { path: string; lines: string[]; shown: string[]; firstLine: number; selected: boolean };
type Session = {
	messages: Message[];
	/** The calls of the reply to `messages` that have ended. */
	calls: Block[];
};

export default {
	id: "ztk",
	async setup(ctx: Context) {
		/** The least recently used one comes first. */
		const sessions = new Map<string, Session>();

		await ctx.session.hook("context", event => {
			if (RULE && !event.system.some(part => part.text.includes(RULE))) event.system.push({ type: "text", text: RULE });
			sessions.delete(event.sessionID);
			sessions.set(event.sessionID, { messages: event.messages.flatMap(toMessages), calls: [] });
			const [oldest] = sessions.keys();
			if (sessions.size > SESSIONS) sessions.delete(oldest);
		});

		await ctx.tool.hook("execute.after", async event => {
			if (event.codemode) return;
			const session = sessions.get(event.sessionID);
			session?.calls.push(toCall(event.id, event.tool, event.input));
			// A hook that throws would fail the call.
			await shape(ctx, event, session).catch(() => undefined);
		});
	},
};

async function shape(ctx: Context, event: ToolEvent, session: Session | undefined): Promise<void> {
	const { result, tool } = event;
	if (event.status !== "completed" || !result || WHOLE[tool]) return;
	const parts = typeof result.content === "string" ? [{ type: "text", text: result.content }] : (result.content ?? []);
	const texts = parts.flatMap(part => (part.type === "text" && part.text !== undefined ? [part.text] : []));
	if (!texts.length || texts.length !== parts.length) return;

	const output = fieldsOf(result.output);
	let text = texts.join("\n");
	let notes: string[] = [];
	let read: Page | undefined;
	if (tool === "shell") {
		// A command in the background has no output yet.
		if (result.metadata?.status !== "completed") return;
		[text, ...notes] = texts;
	} else if (tool === "read") {
		read = toPage(event.input, output);
		if (!read) return;
	}
	if (!text) return;

	const [stored, said] = await Promise.all([
		ctx.session.get({ sessionID: event.sessionID }).catch(() => undefined),
		saidBefore(ctx, event).catch(() => ""),
	]);
	const calls = session?.calls ?? [];
	const messages = session ? [...session.messages, { role: "assistant", content: [...toText(said), ...calls] }] : [];
	const reply = await run({
		session: event.sessionID,
		cwd: stored?.location?.directory ?? ctx.location.directory,
		messages,
		result: {
			call: event.id,
			tool: NAMES[tool] ?? tool,
			args: toArguments(tool, event.input),
			intent: purpose(session?.messages ?? [], said),
			text,
			full_path: typeof output.fullOutputPath === "string" ? output.fullOutputPath : undefined,
			read,
			exit_code: typeof output.exitCode === "number" ? output.exitCode : undefined,
		},
	});
	if (reply === undefined) return;
	// A cut leads with the exit code.
	const kept = reply.startsWith("[exit code ") ? notes.filter(note => !EXIT_CODE.test(note)) : notes;
	event.result = { ...result, content: [reply, ...kept].map(text => ({ type: "text", text })) };
}

/** Asks `ztk` for the cut; undefined leaves the result alone. */
function run(request: object): Promise<string | undefined> {
	const { promise, resolve } = Promise.withResolvers<string | undefined>();
	const child = spawn(process.env.ZTK_BIN || ZTK, ["hook", "opencode"], { stdio: ["pipe", "pipe", "ignore"], windowsHide: true });
	const timer = setTimeout(() => child.kill("SIGKILL"), LIMIT_MS);
	let answer = "";
	child.stdout.setEncoding("utf8").on("data", (chunk: string) => {
		answer += chunk;
	});
	// It may end without reading its input.
	child.stdin.on("error", () => undefined);
	child.on("error", () => resolve(undefined));
	child.on("close", () => {
		clearTimeout(timer);
		try {
			resolve(JSON.parse(answer).text);
		} catch {
			resolve(undefined);
		}
	});
	child.stdin.end(JSON.stringify(request, wellFormed));
	return promise;
}

/** A cut can split an emoji, and serde refuses the lone surrogate. */
function wellFormed(_key: string, value: unknown): unknown {
	return typeof value === "string" ? value.toWellFormed() : value;
}

function fieldsOf(value: unknown): Record<string, unknown> {
	return value !== null && typeof value === "object" ? { ...value } : {};
}

function toText(text: string): Block[] {
	return text ? [{ type: "text", text }] : [];
}

function toCall(id: string, tool: string, input: unknown): Block {
	return { type: "toolCall", id, name: NAMES[tool] ?? tool, arguments: toArguments(tool, input) };
}

/** The arguments under omp's names. */
function toArguments(tool: string, input: unknown): Record<string, unknown> {
	const { path, offset, limit, ...rest } = fieldsOf(input);
	if (tool !== "read") return fieldsOf(input);
	const first = typeof offset === "number" ? offset : 1;
	const last = typeof limit === "number" ? first + limit - 1 : "";
	return { ...rest, path: offset === undefined && limit === undefined ? path : `${path}:${first}-${last}` };
}

/** The file lines a `read` shows as `12: content`; undefined for a folder, an image and anything else. */
function toPage(input: unknown, output: Record<string, unknown>): Page | undefined {
	const { path, offset, limit } = fieldsOf(input);
	if (typeof path !== "string" || output.type !== "text" || typeof output.content !== "string") return;
	const firstLine = typeof output.offset === "number" ? output.offset : 1;
	const lines = output.content.split("\n");
	if (lines.at(-1) === "") lines.pop();
	const shown = lines.map((line, i) => `${firstLine + i}: ${line}`);
	return { path, lines, shown, firstLine, selected: offset !== undefined || limit !== undefined };
}

/** opencode's messages in the form of `types::Message`. */
function toMessages({ role, content }: HostMessage): Message[] {
	const parts: readonly Part[] = typeof content === "string" ? [{ type: "text", text: content }] : content;
	if (role === "tool") {
		return parts.flatMap(({ type, id, result }) =>
			type === "tool-result" ? [{ role: "toolResult", toolCallId: id, content: textsOf(result?.value).flatMap(toText) }] : [],
		);
	}
	const blocks = parts.flatMap(({ type, text, id, name, input }) => {
		if (type === "text" && text) return toText(text);
		return type === "tool-call" && id && name ? [toCall(id, name, input)] : [];
	});
	const synthetic = role === "user" && parts.some(({ text }) => text !== undefined && INJECTED.test(text));
	return [{ role, content: blocks, synthetic }];
}

/** The texts of a string or of a list of parts. */
function textsOf(value: unknown): string[] {
	if (typeof value === "string") return [value];
	return Array.isArray(value) ? value.map(part => fieldsOf(part).text).filter(text => typeof text === "string") : [];
}

/** What the agent said in the reply that made the call. */
async function saidBefore(ctx: Context, event: ToolEvent): Promise<string> {
	const messages = await ctx.session.context({ sessionID: event.sessionID });
	return textsOf(messages.findLast(({ id }) => id === event.messageID)?.content).join("\n").trim();
}

/** The user's last request, then what the agent just said: that often only announces the call, so it comes second. */
function purpose(messages: Message[], said: string): string {
	const request = messages.findLast(({ role, synthetic, content }) => role === "user" && !synthetic && content.length);
	const asked = request?.content.flatMap(block => (block.type === "text" ? [block.text] : [])).join("\n").trim() ?? "";
	return [asked, said].map(text => text.slice(0, PURPOSE_CHARS)).filter(Boolean).join("\n");
}
