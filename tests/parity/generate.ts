/**
 * Records what omp 19.8.14's Spotlight shaping does, for the Rust port's parity tests:
 *
 *     bun ztk-cli/tests/parity/generate.ts
 *
 * rewrites `sessions/*.json` and `units/*.json` beside this file, byte for byte the same on every run, and fails when a
 * step or a counter of omp's shaping occurs in no session.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { record, type RecordedSession } from "./harness";
import { SESSIONS } from "./sessions";
import { UNITS } from "./units";

const STEPS = ["outline", "docs", "tests", "dump", "window", "seen", "lines", "raw-truncated", "none", "plain-cap"];
/** Every counter `spotlight/shape/*.ts` writes, but the wall-clock `spotlightMs`. */
const COUNTERS =
	"charsIn charsOut pageBacks rawReads wholeReads short reasks unlocated reverted plainCapped windowed windowHiddenLines seenLines cappedLines spotlightCalls spotlightItems spotlightFailures fallbacks outlines outlineHiddenLines outlineKeptLines outlineNamed outlineRecoveries docSections docHiddenLines compacted testShaped testHiddenLines".split(
		" ",
	);
const MAX_BYTES = 400_000;

/**
 * JSON as the fixtures hold it. A cut can split a surrogate pair; half a pair is no text a Rust string (or the UTF-8 an
 * agent is sent) can hold, so it is written as U+FFFD, which is also one UTF-16 unit.
 */
function encode(value: unknown): string {
	return JSON.stringify(value, (_key, field) => (typeof field === "string" ? field.toWellFormed() : field));
}

/** One call per line, so a changed call shows as one changed line. */
function encodeSession({ name, files, calls, saved }: RecordedSession): string {
	const list = (items: readonly unknown[]) => (items.length ? `[\n${items.map(encode).join(",\n")}\n]` : "[]");
	return `{\n"name": ${encode(name)},\n"files": ${encode(files)},\n"calls": ${list(calls)},\n"saved": ${list(saved)}\n}\n`;
}

async function emptyDir(name: string): Promise<string> {
	const dir = path.join(import.meta.dir, name);
	await fs.rm(dir, { recursive: true, force: true });
	await fs.mkdir(dir, { recursive: true });
	return dir;
}

if (process.env.NODE_ENV === "test") throw new Error("omp only estimates tokens under NODE_ENV=test");

const sessionsDir = await emptyDir("sessions");
const seenIn = new Map([...STEPS, ...COUNTERS].map(key => [key, [] as string[]]));
for (const [name, script] of Object.entries(SESSIONS)) {
	const session = await record(name, script);
	const json = encodeSession(session);
	const bytes = Buffer.byteLength(json);
	if (bytes > MAX_BYTES) throw new Error(`${name} takes ${bytes} bytes, over ${MAX_BYTES}`);
	await Bun.write(path.join(sessionsDir, `${name}.json`), json);
	const outcomes = session.calls.flatMap(call => call.outcomes);
	const keys = new Set(outcomes.flatMap(({ steps, stats }) => [...steps, ...Object.keys(stats)]));
	for (const key of keys) {
		const names = seenIn.get(key);
		if (!names) throw new Error(`${name}: ${key} is no step or counter this script knows`);
		names.push(name);
	}
	console.log(`${name} (${Math.ceil(bytes / 1000)} kB): ${outcomes.map(o => o.steps.join("+")).join(" | ")}`);
}

const unitsDir = await emptyDir("units");
for (const [name, unit] of Object.entries(UNITS)) {
	const { notes, vectors } = unit();
	const json = `{\n"notes": ${encode(notes)},\n"vectors": [\n${vectors.map(encode).join(",\n")}\n]\n}\n`;
	await Bun.write(path.join(unitsDir, `${name}.json`), json);
	console.log(`units/${name}: ${vectors.length} vectors`);
}

for (const [key, names] of seenIn) console.log(`${key}: ${names.length} sessions${names.length ? ` (${names[0]}, …)` : ""}`);
const missing = [...seenIn].filter(([, names]) => !names.length).map(([key]) => key);
if (missing.length) throw new Error(`no session shows ${missing.join(", ")}`);
process.exit(0);
