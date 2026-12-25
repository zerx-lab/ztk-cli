/**
 * Synthetic files and tool outputs for the parity fixtures. Everything is a pure function of its seed: no clock, no
 * environment, no `Math.random`.
 */

/** FNV-1a over the UTF-8 bytes of `text`. */
export function hash(text: string): number {
	let h = 0x811c9dc5;
	for (const byte of new TextEncoder().encode(text)) h = Math.imul(h ^ byte, 0x01000193) >>> 0;
	return h;
}

/** A seeded generator (mulberry32) with the draws the builders need. */
export class Rng {
	#state: number;

	constructor(seed: string) {
		this.#state = hash(seed);
	}

	next(): number {
		this.#state = (this.#state + 0x6d2b79f5) | 0;
		let t = Math.imul(this.#state ^ (this.#state >>> 15), 1 | this.#state);
		t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
		return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
	}

	/** An integer in [lo, hi]. */
	int(lo: number, hi: number): number {
		return lo + Math.floor(this.next() * (hi - lo + 1));
	}

	pick<T>(items: readonly T[]): T {
		return items[this.int(0, items.length - 1)];
	}

	hex(digits: number): string {
		let out = "";
		while (out.length < digits) out += this.int(0, 15).toString(16);
		return out;
	}
}

const NOUNS =
	"order invoice session ledger packet tensor cursor bucket tenant window shard digest lease quota replica snapshot".split(
		" ",
	);
const VERBS =
	"merge flush resolve rotate settle encode replay verify expand trim attach publish drain reserve split audit".split(" ");
const LEVELS = ["DEBUG", "INFO", "INFO", "INFO", "WARN", "TRACE"];

/** `count` distinct verb/noun pairs. */
function pairs(r: Rng, count: number): [string, string][] {
	const all = VERBS.flatMap(verb => NOUNS.map((noun): [string, string] => [verb, noun]));
	for (let i = all.length - 1; i > 0; i--) {
		const j = r.int(0, i);
		[all[i], all[j]] = [all[j], all[i]];
	}
	return all.slice(0, count);
}

const title = (word: string) => word[0].toUpperCase() + word.slice(1);

/** One log line; wordings vary, so a log of them is not uniform. */
export function logLine(r: Rng): string {
	const at = `${String(r.int(0, 23)).padStart(2, "0")}:${String(r.int(0, 59)).padStart(2, "0")}:${String(r.int(0, 59)).padStart(2, "0")}`;
	const verb = r.pick(VERBS);
	const noun = r.pick(NOUNS);
	switch (r.int(0, 4)) {
		case 0:
			return `${at} ${r.pick(LEVELS)} ${noun}-service: ${verb} finished for ${r.pick(NOUNS)} ${r.hex(8)} in ${r.int(2, 900)}ms`;
		case 1:
			return `${at} ${r.pick(LEVELS)} worker[${r.int(1, 64)}] ${verb} ${noun} batch=${r.int(1, 999)} size=${r.int(10, 9999)}`;
		case 2:
			return `${at} ${r.pick(LEVELS)} retrying ${verb} of ${noun} after ${r.int(1, 30)}s (${r.pick(VERBS)} pending)`;
		case 3:
			return `${at} ${r.pick(LEVELS)} cache ${r.pick(["hit", "miss"])} key=${noun}:${r.hex(6)} ttl=${r.int(1, 3600)}`;
		default:
			return `${at} ${r.pick(LEVELS)} ${title(verb)}${title(noun)}Handler returned ${r.pick(["ok", "partial", "empty"])}, queue depth ${r.int(0, 80)}`;
	}
}

export function logLines(seed: string, count: number): string[] {
	const r = new Rng(seed);
	return Array.from({ length: count }, () => logLine(r));
}

/** Lines from `line` joined to exactly `length` UTF-16 units; the last one is filled up with `fill`. */
export function exactly(length: number, line: () => string, fill = "."): string {
	let out = line();
	for (;;) {
		const next = `${out}\n${line()}`;
		if (next.length > length) break;
		out = next;
	}
	const missing = length - out.length;
	if (missing % fill.length) throw new Error(`cannot fill ${missing} units with ${JSON.stringify(fill)}`);
	return out + fill.repeat(missing / fill.length);
}

export function exactLog(seed: string, length: number): string {
	const r = new Rng(seed);
	return exactly(length, () => logLine(r));
}

function pyBody(r: Rng, indent: string, lines: number): string[] {
	const out: string[] = [];
	while (out.length < lines) {
		const noun = r.pick(NOUNS);
		const verb = r.pick(VERBS);
		switch (r.int(0, 6)) {
			case 0:
				out.push(`${indent}if ${noun} is None:`, `${indent}    raise ValueError(f"no ${noun} to ${verb}: {limit}")`);
				break;
			case 1:
				out.push(
					`${indent}for index, item in enumerate(${noun}s):`,
					`${indent}    total += item.${verb}_count * ${r.int(2, 90)}`,
					`${indent}    if total > limit:`,
					`${indent}        break`,
				);
				break;
			case 2:
				out.push(`${indent}${noun} = self_or_default(${noun}, ${r.int(1, 500)})`);
				break;
			case 3:
				out.push(`${indent}logger.debug("${verb} %s after %d", ${noun}, ${r.int(1, 99)})`);
				break;
			case 4:
				out.push("", `${indent}# ${title(verb)} the ${noun} before the ${r.pick(NOUNS)} moves.`);
				break;
			case 5:
				out.push(
					`${indent}with lock_for(${noun}, timeout=${r.int(1, 30)}):`,
					`${indent}    state["${noun}"] = ${verb}(state.get("${noun}"), ${r.int(1, 50)})`,
				);
				break;
			default:
				out.push(`${indent}total = max(total, len(${noun}s) - ${r.int(1, 20)})`);
		}
	}
	return out;
}

/** A Python module: functions and classes with short and long docstrings and multi-line signatures. */
export function python(seed: string, functions: number, bodies: [number, number] = [6, 24]): string {
	const r = new Rng(seed);
	const out = [
		`"""${title(r.pick(NOUNS))} helpers of the ${seed} service."""`,
		"",
		"import logging",
		"from dataclasses import dataclass",
		"",
		"logger = logging.getLogger(__name__)",
		`LIMIT = ${r.int(100, 900)}`,
		"",
	];
	pairs(r, functions).forEach(([verb, noun], i) => {
		const body = () => pyBody(r, i % 4 === 3 ? "        " : "    ", r.int(...bodies));
		if (i % 4 === 3) {
			out.push("", "@dataclass", `class ${title(noun)}${title(verb)}er:`, `    """Owns one ${noun}."""`, "");
			out.push(`    ${noun}_id: str`, `    limit: int = ${r.int(1, 99)}`, "");
			out.push(`    def ${verb}(self, ${noun}, limit=LIMIT):`, ...body(), "        return total", "");
			out.push(`    def ${verb}_all(self, ${noun}s):`, "        total = 0", ...body(), "        return total", "");
			return;
		}
		out.push("");
		if (i % 4 === 1) {
			out.push(`def ${verb}_${noun}(`, `    ${noun},`, "    limit=LIMIT,", "    *,", "    state=None,", ") -> int:");
		} else out.push(`def ${verb}_${noun}(${noun}, limit=LIMIT, state=None):`);
		if (i % 4 === 0) out.push(`    """${title(verb)} one ${noun}."""`);
		if (i % 4 === 2) {
			out.push(
				`    """${title(verb)} every ${noun} up to the limit.`,
				"",
				"    The caller holds the lock.",
				"    Raises when the state is gone.",
				'    """',
			);
		}
		out.push("    total = 0", ...body(), "    return total", "");
	});
	return `${out.join("\n")}\n`;
}

function tsBody(r: Rng, tabs: string, lines: number): string[] {
	const out: string[] = [];
	while (out.length < lines) {
		const noun = r.pick(NOUNS);
		const verb = r.pick(VERBS);
		switch (r.int(0, 5)) {
			case 0:
				out.push(`${tabs}if (!${noun}) {`, `${tabs}\tthrow new Error(\`no ${noun} to ${verb}: \${limit}\`);`, `${tabs}}`);
				break;
			case 1:
				out.push(
					`${tabs}for (const item of ${noun}s) {`,
					`${tabs}\ttotal += item.${verb}Count * ${r.int(2, 90)};`,
					`${tabs}\tif (total > limit) break;`,
					`${tabs}}`,
				);
				break;
			case 2:
				out.push(`${tabs}const ${noun}${r.int(1, 99)} = await ${verb}(${noun}, ${r.int(1, 500)});`);
				break;
			case 3:
				out.push(`${tabs}logger.debug("${verb} ${noun}", { total, after: ${r.int(1, 99)} });`);
				break;
			case 4:
				out.push("", `${tabs}// ${title(verb)} the ${noun} before the ${r.pick(NOUNS)} moves.`);
				break;
			default:
				out.push(`${tabs}total = Math.max(total, ${noun}s.length - ${r.int(1, 20)});`);
		}
	}
	return out;
}

/** A TypeScript module: interfaces, functions, arrow constants and a class. */
export function typescript(seed: string, functions: number, bodies: [number, number] = [6, 24]): string {
	const r = new Rng(seed);
	const names = pairs(r, functions);
	const out = [
		`/** ${title(r.pick(NOUNS))} helpers of the ${seed} service. */`,
		'import { logger } from "./logger";',
		"",
		`const LIMIT = ${r.int(100, 900)};`,
		"",
		"export interface Options {",
		...NOUNS.slice(0, 8).map(noun => `\t${noun}: string;`),
		"}",
		"",
	];
	names.forEach(([verb, noun], i) => {
		const name = `${verb}${title(noun)}`;
		if (i % 5 === 4) {
			out.push(`export class ${title(verb)}${title(noun)}Store {`, `\t#${noun} = new Map<string, number>();`, "");
			for (const member of ["open", "close"]) {
				out.push(`\tasync ${member}${title(noun)}(${noun}: string, limit = LIMIT): Promise<number> {`, "\t\tlet total = 0;");
				out.push(...tsBody(r, "\t\t", r.int(...bodies)), "\t\treturn total;", "\t}", "");
			}
			out.push("}", "");
			return;
		}
		if (i % 5 === 2) {
			out.push(`export const ${name} = async (${noun}: string, limit = LIMIT) => {`);
		} else if (i % 5 === 3) {
			out.push(`export async function ${name}(`, `\t${noun}: string,`, "\toptions: Options,", "\tlimit = LIMIT,", "): Promise<number> {");
		} else out.push(`export async function ${name}(${noun}: string, limit = LIMIT): Promise<number> {`);
		out.push("\tlet total = 0;", ...tsBody(r, "\t", r.int(...bodies)), "\treturn total;", i % 5 === 2 ? "};" : "}", "");
	});
	return `${out.join("\n")}\n`;
}

/** A Rust module: structs, impls, generic and multi-line signatures, `match` arms. */
export function rust(seed: string, functions: number, bodies: [number, number] = [5, 20]): string {
	const r = new Rng(seed);
	const body = (pad: string, lines: number) => {
		const out: string[] = [];
		while (out.length < lines) {
			const noun = r.pick(NOUNS);
			const verb = r.pick(VERBS);
			switch (r.int(0, 4)) {
				case 0:
					out.push(
						`${pad}match ${noun}.${verb}(${r.int(1, 99)}) {`,
						`${pad}    Some(found) => total += found.len(),`,
						`${pad}    None => return Err(Error::Missing("${noun}")),`,
						`${pad}}`,
					);
					break;
				case 1:
					out.push(`${pad}let ${noun} = ${verb}(&state, ${r.int(1, 500)})?;`);
					break;
				case 2:
					out.push(`${pad}for item in ${noun}s.iter().take(${r.int(2, 60)}) {`, `${pad}    total += item.${verb}_count;`, `${pad}}`);
					break;
				case 3:
					out.push("", `${pad}// ${title(verb)} the ${noun} before the ${r.pick(NOUNS)} moves.`);
					break;
				default:
					out.push(`${pad}tracing::debug!(total, "${verb} ${noun} after ${r.int(1, 99)}");`);
			}
		}
		return out;
	};
	const out = [`//! ${title(r.pick(NOUNS))} helpers of the ${seed} crate.`, "", "use std::collections::HashMap;", "", "use crate::Error;", ""];
	pairs(r, functions).forEach(([verb, noun], i) => {
		if (i % 4 === 2) {
			const type = `${title(noun)}${title(verb)}`;
			out.push(`pub struct ${type}<'a> {`, `    pub ${noun}: &'a str,`, "    pub limit: usize,", "}", "", `impl<'a> ${type}<'a> {`);
			out.push(`    pub fn ${verb}(&mut self, state: &HashMap<String, usize>) -> Result<usize, Error> {`, "        let mut total = 0;");
			out.push(...body("        ", r.int(...bodies)), "        Ok(total)", "    }", "}", "");
			return;
		}
		if (i % 4 === 3) {
			out.push(`pub fn ${verb}_${noun}<T>(`, `    ${noun}: &T,`, "    limit: usize,", ") -> Result<usize, Error>", "where", "    T: AsRef<str>,", "{");
		} else out.push(`${i % 2 ? "" : "pub "}fn ${verb}_${noun}(${noun}: &str, limit: usize) -> Result<usize, Error> {`);
		out.push("    let mut total = 0;", ...body("    ", r.int(...bodies)), "    Ok(total)", "}", "");
	});
	return `${out.join("\n")}\n`;
}

/** A Go file: receivers, `if err != nil`, struct types. */
export function go(seed: string, functions: number, bodies: [number, number] = [4, 16]): string {
	const r = new Rng(seed);
	const out = [`// Package ${seed.replace(/\W/g, "")} holds ${r.pick(NOUNS)} helpers.`, `package ${seed.replace(/\W/g, "")}`, "", "import (", '\t"errors"', '\t"fmt"', ")", ""];
	pairs(r, functions).forEach(([verb, noun], i) => {
		if (i % 5 === 0) out.push(`type ${title(noun)}${i} struct {`, ...NOUNS.slice(i % 7, (i % 7) + 6).map(n => `\t${title(n)} string`), "}", "");
		const receiver = i % 2 ? `(s *${title(noun)}Store) ` : "";
		out.push(`// ${title(verb)}${title(noun)} runs once per ${r.pick(NOUNS)}.`, `func ${receiver}${title(verb)}${title(noun)}(${noun} string, limit int) (int, error) {`, "\ttotal := 0");
		for (let left = r.int(...bodies); left > 0; left -= 3) {
			const n = r.pick(NOUNS);
			const v = r.pick(VERBS);
			switch (r.int(0, 3)) {
				case 0:
					out.push(`\t${n}, err := ${v}(${n}ID, ${r.int(1, 99)})`, "\tif err != nil {", `\t\treturn 0, fmt.Errorf("${v} ${n}: %w", err)`, "\t}");
					break;
				case 1:
					out.push(`\tfor _, item := range ${n}s {`, `\t\ttotal += item.${title(v)}Count * ${r.int(2, 40)}`, "\t}");
					break;
				case 2:
					out.push(`\tif total > limit-${r.int(1, 30)} {`, `\t\treturn total, errors.New("${n} over ${v} limit")`, "\t}", "");
					break;
				default:
					out.push(`\ttotal += len(${n}s) - ${r.int(1, 20)}`);
			}
		}
		out.push("\treturn total, nil", "}", "");
	});
	return `${out.join("\n")}\n`;
}

/** Prose of about `words` words. */
export function prose(r: Rng, words: number): string {
	const out: string[] = [];
	while (out.length < words) {
		out.push("the", r.pick(NOUNS), r.pick(["must", "can", "may", "should"]), r.pick(VERBS), "each", r.pick(NOUNS), r.pick(["before", "after", "while"]));
	}
	const text = out.slice(0, words).join(" ");
	return `${title(text)}.`;
}

/** A Markdown document with nested headings, fences holding `#` lines, lists and a pipe table. */
export function markdown(seed: string, sections: number, paragraphs = 3): string {
	const r = new Rng(seed);
	const out = [`# ${title(seed)} guide`, "", prose(r, 30), ""];
	pairs(r, sections).forEach(([verb, noun], i) => {
		out.push(`${"#".repeat(2 + (i % 3 === 2 ? 1 : 0))} ${title(verb)} the ${noun}`, "");
		if (i % 5 === 4) {
			out.push("See above.", "");
			return;
		}
		for (let p = 0; p < paragraphs; p++) out.push(prose(r, r.int(12, 34)), "");
		if (i % 4 === 1) out.push("```sh", "# not a heading", `${verb} --${noun} ${r.int(1, 99)}`, "```", "");
		if (i % 4 === 2) for (let k = 0; k < 4; k++) out.push(`- \`${verb}.${r.pick(NOUNS)}\`: ${prose(r, 8)}`);
		if (i % 4 === 3) {
			out.push("| name | default | meaning |", "| --- | ---: | --- |");
			for (let k = 0; k < 4; k++) out.push(`| ${r.pick(NOUNS)}_${k} | ${r.int(1, 90)} | ${prose(r, 6)} |`);
		}
		out.push("");
	});
	return `${out.join("\n")}\n`;
}

/** Rows of flat records, for JSON, JSONL and CSV. */
export function records(seed: string, count: number): Record<string, string | number | boolean | null>[] {
	const r = new Rng(seed);
	return Array.from({ length: count }, (_, i) => ({
		id: 1000 + i,
		name: `${r.pick(VERBS)}-${r.pick(NOUNS)}`,
		owner: r.pick(["ana", "bo", "chen", "dee", ""]),
		price: r.int(1, 90000) / 100,
		active: r.next() > 0.3,
		note: r.next() > 0.8 ? null : `${r.pick(NOUNS)} | ${r.int(1, 9)}`,
	}));
}

export function pytest(seed: string, tests: number, failures: number): string {
	const r = new Rng(seed);
	const names = pairs(r, tests).map(([verb, noun], i) => ({ file: `tests/test_${NOUNS[i % 5]}.py`, name: `test_${verb}_${noun}` }));
	const failed = new Set(Array.from({ length: failures }, (_, i) => Math.floor(((i + 1) * tests) / (failures + 1))));
	const out = [
		"============================= test session starts ==============================",
		"platform linux -- Python 3.12.4, pytest-8.3.2, pluggy-1.5.0 -- /srv/app/.venv/bin/python",
		"cachedir: .pytest_cache",
		"rootdir: /srv/app",
		"configfile: pyproject.toml",
		`collected ${tests} items`,
		"",
		...names.map((t, i) => `${t.file}::${t.name} ${failed.has(i) ? "FAILED" : "PASSED"}${" ".repeat(10)}[${String(Math.floor(((i + 1) * 100) / tests)).padStart(3)}%]`),
		"",
	];
	if (failures) {
		out.push("=================================== FAILURES ===================================");
		for (const i of failed) {
			const { file, name } = names[i];
			const got = r.int(1, 99);
			out.push(
				`_________________________ ${name} __________________________`,
				"",
				`    def ${name}():`,
				`        ledger = build_ledger(rows=${r.int(3, 40)})`,
				`>       assert ledger.total() == ${got + 1}`,
				`E       assert ${got} == ${got + 1}`,
				`E        +  where ${got} = total()`,
				"",
				`${file}:${r.int(10, 200)}: AssertionError`,
			);
		}
		out.push("=========================== short test summary info ============================");
		for (const i of failed) out.push(`FAILED ${names[i].file}::${names[i].name} - AssertionError`);
		out.push(`================== ${failures} failed, ${tests - failures} passed in ${r.int(1, 60)}.${r.int(10, 99)}s ===================`);
	} else out.push(`============================= ${tests} passed in ${r.int(1, 60)}.${r.int(10, 99)}s =============================`);
	return `${out.join("\n")}\n`;
}

export function cargoTest(seed: string, tests: number, failures: number): string {
	const r = new Rng(seed);
	const names = pairs(r, tests).map(([verb, noun]) => `${noun}::tests::${verb}_${noun}`);
	const failed = names.filter((_, i) => i % Math.ceil(tests / Math.max(1, failures)) === 3).slice(0, failures);
	const out = ["   Compiling ledger v0.4.1 (/srv/ledger)", "    Finished `test` profile [unoptimized + debuginfo] target(s) in 8.41s", "     Running unittests src/lib.rs (target/debug/deps/ledger-1f0c2b)", "", `running ${tests} tests`];
	for (const name of names) out.push(`test ${name} ... ${failed.includes(name) ? "FAILED" : "ok"}`);
	out.push("");
	if (failed.length) {
		out.push("failures:", "");
		for (const name of failed) {
			out.push(`---- ${name} stdout ----`, "", `thread '${name}' panicked at src/${name.split("::")[0]}.rs:${r.int(20, 400)}:9:`, "assertion `left == right` failed", `  left: ${r.int(1, 50)}`, ` right: ${r.int(51, 99)}`, "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace", "");
		}
		out.push("", "failures:", ...failed.map(name => `    ${name}`), "");
	}
	out.push(`test result: ${failed.length ? "FAILED" : "ok"}. ${tests - failed.length} passed; ${failed.length} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.${r.int(10, 99)}s`, "");
	if (failed.length) out.push("error: test failed, to rerun pass `--lib`");
	return `${out.join("\n")}\n`;
}

export function jest(seed: string, suites: number, failing: boolean): string {
	const r = new Rng(seed);
	const out: string[] = ["> web@2.1.0 test", "> jest --verbose", ""];
	let passed = 0;
	for (let s = 0; s < suites; s++) {
		const broken = failing && s === Math.floor(suites / 2);
		out.push(`${broken ? "FAIL" : "PASS"} src/${NOUNS[s % NOUNS.length]}/${NOUNS[(s * 3) % NOUNS.length]}.test.ts`, `  ${title(NOUNS[s % NOUNS.length])} store`);
		for (let t = 0; t < 7; t++) {
			const bad = broken && t === 4;
			if (!bad) passed++;
			out.push(`    ${bad ? "✕" : "✓"} can ${r.pick(VERBS)} the ${r.pick(NOUNS)} (${r.int(1, 90)} ms)`);
		}
		if (broken) {
			out.push("", "  ● Store › can settle the lease", "", "    expect(received).toBe(expected) // Object.is equality", "", "    Expected: 41", "    Received: 40", "", "      17 |   const store = open();", "    > 18 |   expect(store.total()).toBe(41);", "         |                         ^", "      19 | });", "", "      at Object.<anonymous> (src/lease/store.test.ts:18:25)");
		}
		out.push("");
	}
	out.push(`Test Suites: ${failing ? "1 failed, " : ""}${suites - (failing ? 1 : 0)} passed, ${suites} total`, `Tests:       ${failing ? "1 failed, " : ""}${passed} passed, ${suites * 7} total`, "Snapshots:   0 total", `Time:        ${r.int(2, 20)}.${r.int(100, 999)} s`, "Ran all test suites.");
	return out.join("\n");
}

/** `go test -v` output; each test logs `logs` lines. */
export function goTest(seed: string, tests: number, failures: number, logs = 0): string {
	const r = new Rng(seed);
	const out: string[] = [];
	pairs(r, tests).forEach(([verb, noun], i) => {
		const name = `Test${title(verb)}${title(noun)}`;
		const bad = failures > 0 && i % Math.floor(tests / failures) === 5;
		out.push(`=== RUN   ${name}`);
		for (let k = 0; k < logs; k++) out.push(`    ${noun}_test.go:${r.int(10, 300)}: ${r.pick(VERBS)} ${r.pick(NOUNS)} ${r.hex(6)}`);
		if (bad) out.push(`    ${noun}_test.go:${r.int(10, 300)}: got ${r.int(1, 40)}, want ${r.int(41, 90)}`);
		out.push(`--- ${bad ? "FAIL" : "PASS"}: ${name} (0.${String(r.int(0, 99)).padStart(2, "0")}s)`);
	});
	if (failures) out.push("FAIL", `FAIL\texample.com/ledger/store\t0.${r.int(100, 999)}s`, "FAIL");
	else out.push("PASS", `ok  \texample.com/ledger/store\t0.${r.int(100, 999)}s`);
	return `${out.join("\n")}\n`;
}

/** `git diff` over `files` files with `hunks` hunks each; every third file is renamed. */
export function gitDiff(seed: string, files: number, hunks: number, dirs = "src"): string {
	const r = new Rng(seed);
	const out: string[] = [];
	pairs(r, files).forEach(([verb, noun], f) => {
		const to = `${dirs}/${noun}/${verb}.ts`;
		const from = f % 3 === 2 ? `${dirs}/legacy/${noun}/${verb}.ts` : to;
		out.push(`diff --git a/${from} b/${to}`);
		if (from !== to) out.push("similarity index 91%", `rename from ${from}`, `rename to ${to}`);
		if (f % 5 === 4) out.push("old mode 100644", "new mode 100755");
		out.push(`index ${r.hex(9)}..${r.hex(9)} 100644`, `--- a/${from}`, `+++ b/${to}`);
		let at = r.int(5, 40);
		for (let h = 0; h < hunks; h++) {
			out.push(`@@ -${at},8 +${at},9 @@ export function ${verb}${title(noun)}(`);
			const context = () => ` \tconst ${r.pick(NOUNS)} = ${r.pick(VERBS)}(${r.int(1, 900)});`;
			out.push(context(), context(), context());
			out.push(`-\treturn ${r.pick(VERBS)}(${r.pick(NOUNS)}, ${r.int(1, 99)});`, `-\t// ${prose(r, 7)}`);
			out.push(`+\tconst total = ${r.pick(VERBS)}(${r.pick(NOUNS)}, ${r.int(1, 99)});`, `+\t// ${prose(r, 9)}`, "+\treturn total;");
			out.push(context(), context(), context());
			at += r.int(20, 90);
		}
	});
	return `${out.join("\n")}\n`;
}

/** `git log` with `--stat` or `-p` bodies. */
export function gitLog(seed: string, commits: number, body: "stat" | "patch"): string {
	const r = new Rng(seed);
	const out: string[] = [];
	pairs(r, commits).forEach(([verb, noun], c) => {
		out.push(`commit ${r.hex(40)}`);
		if (c % 4 === 3) out.push(`Merge: ${r.hex(7)} ${r.hex(7)}`);
		out.push(`Author: Dev ${c % 3} <dev${c % 3}@example.com>`, `Date:   Mon Mar ${1 + (c % 28)} 10:${String(r.int(0, 59)).padStart(2, "0")}:00 2026 +0000`, "", `    fix(${noun}): ${verb} the ${noun} ${c % 2 ? "when the lease of its replica has already expired" : "twice"}`, "");
		if (body === "stat") {
			const files = r.int(1, 5);
			for (let f = 0; f < files; f++) out.push(` src/${r.pick(NOUNS)}/${r.pick(VERBS)}.ts | ${r.int(1, 60)} ${"+".repeat(r.int(1, 20))}${"-".repeat(r.int(0, 9))}`);
			out.push(` ${files} file${files > 1 ? "s" : ""} changed, ${r.int(1, 99)} insertions(+), ${r.int(1, 40)} deletions(-)`, "");
		} else out.push(...gitDiff(`${seed}:${c}`, 1, 1).split("\n"));
	});
	return out.join("\n");
}

/** `grep` tool output: lines grouped under `# dir/` and `## file` headings. */
export function groupedMatches(seed: string, line: (r: Rng) => string, length?: number, dirs = 4): string {
	const r = new Rng(seed);
	const lines: string[] = [];
	for (let d = 0; d < dirs; d++) {
		lines.push(`# src/${NOUNS[d]}/`);
		for (let f = 0; f < 3; f++) {
			lines.push(`## ${VERBS[(d * 3 + f) % VERBS.length]}.ts`);
			for (let m = r.int(4, 9), at = 1; m > 0; m--) lines.push(`${(at += r.int(1, 40))}:${line(r)}`);
			lines.push("");
		}
	}
	if (length === undefined) return lines.join("\n").trimEnd();
	let next = 0;
	return exactly(length, () => lines[next++] ?? `${900 + next}:${line(r)}`);
}

export function codeMatch(r: Rng): string {
	return `\tconst ${r.pick(NOUNS)} = await ${r.pick(VERBS)}(${r.pick(NOUNS)}, { limit: ${r.int(1, 900)} });`;
}

/** `rg -n` output: `path:line:text`. */
export function flatMatch(r: Rng): string {
	return `src/${r.pick(NOUNS)}/${r.pick(VERBS)}.ts:${r.int(1, 900)}:${codeMatch(r)}`;
}

export function pipeTable(seed: string, rows: number, heading?: string): string {
	const r = new Rng(seed);
	const out = heading ? [heading, ""] : [];
	out.push("| service | region | p50 | p99 | owner | remark |", "|---|---|---:|---:|---|---|");
	for (let i = 0; i < rows; i++) {
		out.push(`| ${r.pick(VERBS)}-${r.pick(NOUNS)}-${i} | ${r.pick(["eu", "us", "ap"])}-${r.int(1, 4)} | ${r.int(1, 90)} | ${r.int(91, 999)} | ${r.pick(["ana", "bo", "chen"])} | ${prose(r, r.int(3, 8))} |`);
	}
	return out.join("\n");
}

/** A picture in box-drawing characters: every row one width, few distinct characters. */
export function boxes(rows: number, columns: number): string {
	const cell = 12;
	const bar = (left: string, mid: string, right: string) => left + Array.from({ length: columns }, () => "─".repeat(cell)).join(mid) + right;
	const out = [bar("┌", "┬", "┐")];
	for (let r = 0; r < rows; r++) {
		if (r) out.push(bar("├", "┼", "┤"));
		for (let k = 0; k < 2; k++) {
			out.push(`│${Array.from({ length: columns }, (_, c) => ((r * 3 + c + k) % 4 ? " " : "█").repeat((r + c) % cell).padEnd(cell)).join("│")}│`);
		}
	}
	out.push(bar("└", "┴", "┘"));
	return out.join("\n");
}

const HAN = "订单会话账本数据包游标租户窗口分片摘要租约配额副本快照合并刷新解析轮换结算编码重放校验展开修剪发布预留拆分审计".split("");

/** A sentence of `length` Han characters. */
export function han(r: Rng, length: number): string {
	return Array.from({ length }, () => r.pick(HAN)).join("");
}

export function hanLine(r: Rng): string {
	return `${r.int(1, 999)} ${han(r, r.int(8, 40))}，${han(r, r.int(4, 20))}。`;
}

const EMOJI = ["🚀", "🧪", "🔥", "🐛", "📦", "👩‍💻", "𝒳", "𠮷"];

/** A log line with text outside the BMP. */
export function emojiLine(r: Rng): string {
	return `${r.pick(EMOJI)} ${r.pick(VERBS)} ${r.pick(NOUNS)} ${r.pick(EMOJI)}${r.pick(EMOJI)} ${han(r, r.int(2, 9))} ${r.int(1, 9999)}`;
}
