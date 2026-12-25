/**
 * Runs scripted agent sessions through omp 19.8.14's shaping and records them.
 *
 * Each call goes the way `spotlight/index.ts` `shapeToolBlocks` takes it: `syncSeen`, `noteCall`, `shapeBlock` per
 * input, then every `settle()`. To follow a newer omp, change the version in every import of this folder.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { buildCallContext, callCommand, callSummary } from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/context";
import { countTokens, shapeBlock } from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/shape";
import { newShapeState, noteCall, syncSeen } from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/state";
import {
	type CallContext,
	type Scorer,
	type ShapeInput,
	type ShapeOutcome,
	shapesItself,
} from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/types";
import { isRawSelector, parseSel, resolveTailSelector } from "@oh-my-pi/pi-coding-agent@19.8.14/tools/read-selector";
import { splitPathAndSel } from "@oh-my-pi/pi-utils@19.8.14";
import { hash } from "./content";

type Messages = Parameters<typeof buildCallContext>[0][number][];

/** One tool result before shaping: the input's own fields, and what `plain` shows for it. */
interface Block extends Omit<ShapeInput, "tool" | "cwd" | "command" | "toolCallId"> {
	plain?: string;
	widthCut?: boolean;
}

export interface CallOptions {
	/** The call's `i` argument. */
	intent?: string;
	/** The agent's text before the call. */
	said?: string;
	/** The scorer answers this call's requests with null. */
	unanswered?: boolean;
	scoreFree?: boolean;
	holdout?: boolean;
	/** `false`: the session offers no context messages, so `syncSeen` is not run. */
	sync?: boolean;
	exitCode?: number;
	artifact?: string;
	archive?: boolean;
	plain?: string;
	widthCut?: boolean;
}

export interface ReadOptions extends CallOptions {
	/** The file's text when it is not (or no longer) what `files` holds. */
	content?: string;
	/** Text before and after the window (omp's `[path#TAG]` header, `more lines` notice). */
	before?: string;
	after?: string;
	/** Printed text that does not hold the window line for line. */
	text?: string;
}

interface Call extends CallOptions {
	tool: string;
	args: Record<string, unknown>;
	source: string;
	command?: string;
	blocks: Block[];
}

interface RecordedCall {
	messages: Messages | null;
	ctx: CallContext;
	command: string;
	inputs: Omit<ShapeInput, "cwd">[];
	plain: ({ text: string; tokens: number; widthCut: boolean } | null)[];
	holdout: boolean;
	score_free?: true;
	requests: { items: string[]; scores: number[] | null }[];
	outcomes: ShapeOutcome[];
	after: {
		hidden: string[];
		names: string[];
		words: string[];
		folded: [string, [number, number][]][];
		last_collapsed: string[] | null;
	};
}

export interface RecordedSession {
	name: string;
	files: Record<string, string>;
	calls: RecordedCall[];
	saved: string[];
}

/**
 * A line's score: a hash of its text in [0, 0.3), a line in 41 in [0.6, 0.9), and a line `hot` matches in [0.7, 1), so
 * peaks and passages occur. Equal lines score alike, which exercises ties.
 */
function scoreOf(line: string, hot: RegExp | undefined): number {
	const h = hash(line);
	const base = (h % 300_000) / 1_000_000;
	const score = hot?.test(line) ? 0.7 + base : h % 41 === 0 ? 0.6 + base : base;
	return Number(score.toFixed(6));
}

function isRawTarget(target: string): boolean {
	try {
		return isRawSelector(parseSel(splitPathAndSel(target).sel));
	} catch {
		// Only another reader parses such a selector (a video's frames).
		return false;
	}
}

/** A read's result as omp's `read` builds it: the window's lines numbered, unless the selector asks for raw bytes. */
function readBlock(target: string, content: string, options: ReadOptions = {}): Block {
	const { path: file, sel } = splitPathAndSel(target);
	const all = content.replace(/\n$/, "").split("\n");
	const parsed = resolveTailSelector(parseSel(sel), all.length);
	const raw = isRawSelector(parsed);
	const range = parsed.kind === "lines" ? parsed.ranges[0] : { startLine: 1, endLine: undefined };
	const lines = all.slice(range.startLine - 1, range.endLine);
	const shown = raw ? lines : lines.map((line, i) => `${range.startLine + i}|${line}`);
	return {
		path: target,
		raw,
		text: options.text ?? `${options.before ?? ""}${shown.join("\n")}${options.after ?? ""}`,
		read: { path: file, lines, shown, firstLine: range.startLine, selected: parsed.kind === "lines" },
		plain: options.plain,
		widthCut: options.widthCut,
	};
}

export class Session {
	readonly #cwd: string;
	readonly #files: Record<string, string>;
	readonly #hot: RegExp | undefined;
	readonly #state = newShapeState();
	readonly #messages: Messages = [];
	readonly calls: RecordedCall[] = [];
	readonly saved: string[] = [];
	readonly #sink = { save: async (text: string) => `local://${this.saved.push(text)}.log` };
	#ids = 0;

	constructor(cwd: string, files: Record<string, string>, hot?: RegExp) {
		this.#cwd = cwd;
		this.#files = files;
		this.#hot = hot;
	}

	user(text: string): void {
		this.#messages.push({ role: "user", content: text, timestamp: 0 });
	}

	/** Compaction: every earlier tool result is replaced by a note, as a new message object. */
	prune(): void {
		this.#messages.forEach((message, i) => {
			if (message.role !== "toolResult") return;
			this.#messages[i] = { ...message, content: [{ type: "text", text: "[Output pruned to save context]" }] };
		});
	}

	bash(command: string, text: string, options: CallOptions = {}): Promise<string> {
		return this.run(this.bashCall(command, text, options));
	}

	bashCall(command: string, text: string, options: CallOptions = {}): Call {
		const { plain, widthCut, exitCode = 0, artifact } = options;
		return {
			...options,
			tool: "bash",
			args: { command },
			source: command,
			command,
			blocks: [{ text, exitCode, artifact, plain, widthCut }],
		};
	}

	eval(code: string, text: string, options: CallOptions = {}): Promise<string> {
		const { plain, exitCode = 0, archive = false } = options;
		const blocks = [{ text, exitCode, archive, plain }];
		return this.run({ ...options, tool: "eval", args: { language: "py", code }, source: code, command: code, blocks });
	}

	read(target: string, options: ReadOptions = {}): Promise<string> {
		return this.run({
			...options,
			tool: "read",
			args: { path: target },
			source: `read ${target}`,
			blocks: [this.window(target, options)],
		});
	}

	/** One call reading several paths (`a.ts;b.ts:1-20`): a block per path. */
	readList(targets: string[], options: CallOptions = {}): Promise<string> {
		const target = targets.join(";");
		const blocks = targets.map(part => this.window(part));
		return this.run({ ...options, tool: "read", args: { path: target }, source: `read ${target}`, blocks });
	}

	/** A read whose text is no file window: a URL, an internal page. */
	readText(target: string, text: string, options: CallOptions = {}): Promise<string> {
		const blocks = [{ path: target, raw: isRawTarget(target), text }];
		return this.run({ ...options, tool: "read", args: { path: target }, source: `read ${target}`, blocks });
	}

	window(target: string, options: ReadOptions = {}): Block {
		const content = options.content ?? this.#files[splitPathAndSel(target).path];
		if (content === undefined) throw new Error(`no file for ${target}`);
		return readBlock(target, content, options);
	}

	/** Any other tool: shaped as command output, its source the name and arguments. */
	tool(name: string, args: Record<string, unknown>, text: string, options: CallOptions = {}): Promise<string> {
		return this.run(this.toolCall(name, args, text, options));
	}

	toolCall(name: string, args: Record<string, unknown>, text: string, options: CallOptions = {}): Call {
		if (shapesItself(name)) throw new Error(`${name} shapes itself`);
		const source = callSummary(name, args);
		const target = typeof args.path === "string" ? { path: args.path } : {};
		return {
			...options,
			tool: name,
			args,
			source,
			command: callCommand(name, args) ?? source,
			blocks: [{ text, plain: options.plain, widthCut: options.widthCut, ...target }],
		};
	}

	async run(call: Call): Promise<string> {
		const [shown] = await this.batch([call]);
		return shown;
	}

	/** The calls of one assistant turn, run in order; their results reach the context once all have ended. */
	async batch(calls: Call[]): Promise<string[]> {
		const ids = calls.map(() => `call_${++this.#ids}`);
		const said = calls[0].said;
		this.#messages.push({
			role: "assistant",
			content: [
				...(said ? [{ type: "text", text: said }] : []),
				...calls.map(({ tool, args, intent }, i) => ({
					type: "toolCall",
					id: ids[i],
					name: tool,
					arguments: intent ? { i: intent, ...args } : args,
				})),
			],
			timestamp: 0,
		} as Messages[number]);
		const results: string[] = [];
		for (const [i, call] of calls.entries()) results.push(await this.#shape(call, ids[i]));
		calls.forEach(({ tool }, i) => {
			this.#messages.push({
				role: "toolResult",
				toolCallId: ids[i],
				toolName: tool,
				content: [{ type: "text", text: results[i].toWellFormed() }],
				isError: false,
				timestamp: 0,
			});
		});
		return results;
	}

	async #shape(call: Call, toolCallId: string): Promise<string> {
		const { scoreFree = false, holdout = false } = call;
		const requests: RecordedCall["requests"] = [];
		const scorer: Scorer = {
			...(scoreFree ? { scoreFree } : {}),
			score: async items => {
				if (scoreFree) return null;
				const scores = call.unanswered ? null : items.map(item => scoreOf(item, this.#hot));
				requests.push({ items: [...items], scores });
				return scores;
			},
		};
		const command = call.command ?? "";
		const inputs = call.blocks.map(({ plain: _plain, widthCut: _widthCut, ...block }): ShapeInput => ({
			...block,
			tool: call.tool,
			...(call.command !== undefined ? { command } : {}),
			toolCallId,
		}));
		const plain = call.blocks.map(({ text, plain: shown, widthCut = false }) =>
			shown === undefined || shown === text ? null : { text: shown, tokens: countTokens(shown), widthCut },
		);
		const ctx = buildCallContext(this.#messages, toolCallId, call.source, call.intent);
		const messages = call.sync === false ? null : structuredClone(this.#messages);
		if (messages) syncSeen(this.#state, this.#messages as Parameters<typeof syncSeen>[1]);
		const cuts = noteCall(this.#state, ctx, call.tool, command, toolCallId);
		const shaped = [];
		for (const [i, input] of inputs.entries()) {
			const own = { ...input, cwd: this.#cwd };
			const shownPlain = plain[i] ?? undefined;
			shaped.push(
				await shapeBlock(own, ctx, scorer, this.#state, cuts, this.#sink, undefined, holdout, shownPlain),
			);
		}
		for (const block of shaped) block.settle();
		const outcomes = shaped.map(({ outcome }) => {
			const { spotlightMs: _wallClock, ...stats } = outcome.stats;
			return { ...outcome, stats };
		});
		const { hidden, names, words, folded, lastCollapsed } = this.#state;
		this.calls.push({
			messages,
			ctx,
			command,
			inputs,
			plain,
			holdout,
			...(scoreFree ? { score_free: true as const } : {}),
			requests,
			outcomes,
			after: {
				hidden: [...hidden].sort(),
				names: [...names].sort(),
				words: [...words].sort(),
				// Folds are keyed by absolute path; nothing else in a fixture may hold the temp folder's.
				folded: [...folded]
					.map(([file, spans]): [string, [number, number][]] => [
						file.replace(this.#cwd, "$CWD"),
						spans.map(([from, to]) => [from, to]),
					])
					.sort(([a], [b]) => (a < b ? -1 : 1)),
				last_collapsed: lastCollapsed ? [...lastCollapsed].sort() : null,
			},
		});
		return outcomes
			.map(({ text, capped }, i) =>
				text !== inputs[i].text && !holdout && !capped ? text : (plain[i]?.text ?? inputs[i].text),
			)
			.join("\n\n");
	}
}

export interface SessionScript {
	files?: Record<string, string>;
	/** Lines the scorer ranks high. */
	hot?: RegExp;
	run(session: Session): Promise<void>;
}

/** Plays a script in a fresh temp folder holding its files. */
export async function record(name: string, script: SessionScript): Promise<RecordedSession> {
	const cwd = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "ztk-parity-")));
	const files = script.files ?? {};
	try {
		for (const [file, text] of Object.entries(files)) {
			await fs.mkdir(path.dirname(path.join(cwd, file)), { recursive: true });
			await fs.writeFile(path.join(cwd, file), text);
		}
		const session = new Session(cwd, files, script.hot);
		await script.run(session);
		const recorded = { name, files, calls: session.calls, saved: session.saved };
		if (JSON.stringify(recorded).includes(cwd)) throw new Error(`${name}: a fixture names the temp folder`);
		return recorded;
	} finally {
		await fs.rm(cwd, { recursive: true });
	}
}
