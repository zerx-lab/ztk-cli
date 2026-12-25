/** Vectors of single functions, one group per omp module. */
import {
	buildCallContext,
	callCommand,
	callSummary,
} from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/context";
import { alignLines, lineIndex, matchLine } from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/align";
import {
	DATA_EXT,
	DOC_FILE,
	isPageBack,
	isSearch,
	isTestRun,
	namesSource,
	printsFiles,
	readsOnlyData,
	readTargets,
	runsAgent,
	runsProgram,
	segments,
	SOURCE_PATH,
} from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/command";
import {
	identifiers,
	indentOfFirst,
	MARKER,
	norm,
	pairKey,
	words,
} from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/lines";
import { countTokens, traceUnchanged } from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/shape";
import type { Seen } from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/state";
import {
	fileSpans,
	readCall,
	rebasePeaks,
	renderFolds,
	runSpan,
	type SourcePeak,
	type Span,
} from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/view";
import {
	diffHeaders,
	fillSmallGaps,
	foldDividers,
	frameLines,
	isDiff,
	isGrid,
	keepCommitHeaders,
	keepHeadings,
	lineShape,
	peakLines,
	rankLines,
	scoreOrder,
	tableOf,
	tableStructure,
	uniformShape,
	type WindowKnobs,
	witnessedRuns,
} from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/shape/window";
import type { ShapeInput } from "@oh-my-pi/pi-coding-agent@19.8.14/spotlight/types";
import {
	encodeHeat,
	encodeRankPart,
	heatRanks,
	keptRanges,
	type SpotlightReason,
} from "@oh-my-pi/pi-coding-agent@19.8.14/tools/details/spotlight";
import {
	isRawSelector,
	type ParsedSelector,
	parseSel,
	resolveTailSelector,
} from "@oh-my-pi/pi-coding-agent@19.8.14/tools/read-selector";
import { splitPathAndSel } from "@oh-my-pi/pi-utils@19.8.14";
import {
	boxes,
	emojiLine,
	gitDiff,
	gitLog,
	groupedMatches,
	codeMatch,
	hanLine,
	logLines,
	markdown,
	pipeTable,
	python,
	Rng,
	typescript,
} from "./content";

interface Vector {
	fn: string;
	args: unknown[];
	result: unknown;
}

const ENCODING =
	"args are the call's arguments in order, taken before the call. undefined is null (also as an object field), a Set is its values sorted by UTF-16 code unit, a Map its [key, value] pairs sorted by key. A call that throws has the result {\"error\": message}. Positions and lengths count UTF-16 units; half a surrogate pair is written as U+FFFD.";

function plain(value: unknown): unknown {
	if (value === undefined) return null;
	if (value instanceof Set) return [...value].sort();
	if (value instanceof Map) return [...value].sort(([a], [b]) => (a < b ? -1 : 1)).map(plain);
	if (Array.isArray(value)) return Array.from(value, plain);
	if (typeof value !== "object" || value === null) return value;
	return Object.fromEntries(Object.entries(value).map(([key, field]) => [key, plain(field)]));
}

class Vectors {
	readonly list: Vector[] = [];

	/** Records `call(...args)`; `shown` stands for the arguments where they are not plain data. */
	add<A extends unknown[]>(fn: string, call: (...args: A) => unknown, args: A, shown: unknown[] = args): void {
		const before = shown.map(plain);
		let result: unknown;
		try {
			result = plain(call(...args));
		} catch (error) {
			result = { error: (error as Error).message };
		}
		this.list.push({ fn, args: before, result });
	}
}

const COMMANDS = [
	"",
	"   ",
	"ls -la",
	"cat src/a.py",
	"cat 'src/a b.py'",
	"cat -n src/a.ts",
	"cat -An src/a.ts",
	"cat a.py b.rs notes.md",
	"cat > out.py",
	"cat <<'EOF' > a.py\nprint(1)\nEOF",
	"cat >out.txt <<EOF\nx\nEOF",
	"cat a.py | head -50",
	"cat a.py | head -n 50",
	"cat a.py | tail -5",
	"cat a.py | sed -n '1,9p'",
	"cat src/*.go",
	"cd src && cat a.go",
	"cd 'my dir' && cd sub; cat x.go",
	"cd src\ncat a.go",
	"cd a b && cat x.go",
	"sed -n '1,9p' a.py",
	"sed -n '1,9p;20,30p' a.py",
	"sed -n 1,9p a.py",
	"sed -n 7p a.py",
	'sed -n "5,6p" "a.py"',
	"sed -n '/foo/p' a.py",
	"sed -n '1,$p' a.py",
	"sed -n '3,1p;;4p' a.py",
	"sed -i 's/a/b/' a.py",
	"head -20 a.rs",
	"head -n 20 a.rs",
	"head -n20 a.rs",
	"head a.rs",
	"tail -n 20 a.rs",
	"nl -ba a.c",
	"nl a.c",
	"nl -b a a.c",
	"nl -ba a.c | sed -n '10,20p'",
	"cat -n a.c | sed -n 10,20p",
	"bat a.c; less b.h; more c.md",
	"head -80 /results/EXP_A.log",
	"cat data.json | head -3; tail -2 rows.csv",
	"cat data.json a.py",
	"cat 'quoted.csv' \"other.tsv\"",
	"tail -f",
	"echo 'a;b' && echo \"c && d\" || echo e\\;f",
	'echo "unclosed; echo b',
	'echo "a\\"; b"; echo c',
	"a & b; c || d | e",
	"grep -rn foo src",
	"egrep x y",
	"FOO=1 rg foo",
	"rg foo | head",
	"cd /srv && rg foo; fd bar",
	"rg foo && ls",
	"git grep foo",
	"find . -name '*.py'",
	"finder x",
	"pytest",
	"pytest -v tests/ 2>&1 | tail -40",
	"cd app && pytest",
	"uv run pytest -q",
	"uv run --with pytest-xdist --group dev pytest",
	"poetry run mypy .",
	"python -m pytest",
	"python3 -m unittest",
	"python runtests.py",
	"./node_modules/.bin/jest",
	"/usr/local/bin/pytest x",
	"npx vitest run",
	"bunx tsc --noEmit",
	"bun test",
	"bun run test:unit",
	"npm run lint",
	"npm test",
	"pnpm exec eslint .",
	"yarn typecheck",
	"cargo test --workspace",
	"RUST_LOG=debug A=b cargo clippy",
	"cargo build",
	"go test ./...",
	"make test",
	"make install",
	"pytest && cat a.py",
	"pytest > t.log; cat t.log",
	"pytest; tail -20",
	"pytest; head -n 20",
	"pytest; git diff",
	"python3 - <<'EOF'\nprint(1)\nEOF",
	"python3 -c 'print(1)'",
	"python a.py",
	"ls; node x.js",
	"echo python",
	"cat x | python -",
	"Rscript a.R",
	"wc << END\nx\nEND",
	"omp -p 'do it'",
	"X=1 claude --print hi",
	"claude chat",
	"codex exec 'fix'",
	"bun run src/cli.ts -p hi",
	"omp | tee -p",
	"read local://3.log",
	"rg foo local://12.log:1-30",
	"cat local://3.logs local://plan.md",
	"LOCAL://4.LOG",
	"wc -l 'local://5.log' local://6.log.bak",
	"cat 文档/表.py",
	"cat ~/a.py ~root/b.py",
	"vim a.tsx,b.vue",
	"x=a.sh(b.cmake)`c.fish`",
	"echo a.pyc b.json",
];

const PATHS = ["a.py", "a.pyi", "a.pyc", "dir/a.tsx", "a.mjs", "a.PY", "a.h", "CMakeLists.txt", "x.cmake", "README.md", "README.MD", "a/b-c.d.rst", "notes.txt", "a b.md", "dir/.md", "data.json", "data.JSONL", "x.log", "x.logs", "a.cls", "md", "", "表.md", "a.md\n"];

const LINES = [
	"",
	"   ",
	"plain line",
	"12:const a = 1;",
	"   12\tconst a = 1;",
	"src/a.ts:12:  const a = 1;",
	"src/a.ts-12-  const a = 1;",
	"12|const a = 1;",
	"12|  indented",
	"12 | spaced",
	"2026-01-02 03:04:05 log",
	"10:32:07 INFO x",
	"a b.ts:12:x",
	"C:12:x",
	"… [12-40]",
	"    … [lines 12-40]",
	"… [3 lines: read local://1.log:4-6]",
	"…[x",
	"↺ :4-19",
	"  ↺ :4-19 (1 commit: abc)",
	"↺ :4-19x",
	"↺ 4",
	"[cut: local://1.log]",
	"[uniform: x]",
	"[exit code 1]",
	"[display only: compacted]",
	"[outline]",
	"(12 rows) a|b",
	"(12 rows",
	"[other]",
	"\u00a0\u3000全角 空格\u3000",
	"\ufeff12:bom",
	"tab\tinside",
	"trailing cr\r",
	"9:表:12:x",
];

const TEXTS = [
	"",
	"Find where the leaseManager reads index.ts and gen:rpc in shard-3 v1.2",
	"check read inspect whether where what",
	"snake_case_name __dunder__ $scope a1b2 _x abc abcd ABCD İstanbul",
	"src/lib/mod.rs:120 a.b.c.d x-y 1.2.3.4 http://host:80/p?q=1",
	"检查租约 lease 过期 renewLease() 🚀rocket",
	"a.b a.bc -lead trail- mid--dle a..b",
	"lineſ KELVIN Kelvin",
];

function command() {
	const v = new Vectors();
	for (const text of COMMANDS) {
		v.add("segments", segments, [text]);
		v.add("printsFiles", printsFiles, [text]);
		v.add("namesSource", namesSource, [text]);
		v.add("readsOnlyData", readsOnlyData, [text]);
		v.add("isTestRun", isTestRun, [text]);
		v.add("runsProgram", runsProgram, [text]);
		v.add("runsAgent", runsAgent, [text]);
		v.add("isSearch", isSearch, [text]);
		v.add("isPageBack", isPageBack, [text]);
		v.add("readTargets", readTargets, [text]);
	}
	for (const file of PATHS) {
		v.add("SOURCE_PATH", text => SOURCE_PATH.test(text), [file]);
		v.add("DOC_FILE", text => DOC_FILE.test(text), [file]);
		v.add("DATA_EXT", text => DATA_EXT.test(text), [file]);
	}
	const notes = `${ENCODING} SOURCE_PATH, DOC_FILE and DATA_EXT are omp's regular expressions: whether they match the argument. resolveTarget and fileLines read files; sessions cover them.`;
	return { notes, vectors: v.list };
}

function lines() {
	const v = new Vectors();
	for (const line of LINES) {
		v.add("norm", norm, [line]);
		v.add("MARKER", text => MARKER.test(text), [line]);
	}
	for (const text of [...TEXTS, ...LINES]) {
		v.add("words", words, [text]);
		v.add("identifiers", identifiers, [text]);
	}
	v.add("pairKey", pairKey, ["a", "b"]);
	v.add("pairKey", pairKey, ["", ""]);
	const block = ["", "  ", "\t two", "    four", "none", "\u00a0nbsp"];
	v.add("indentOfFirst", indentOfFirst, [block]);
	v.add("indentOfFirst", indentOfFirst, [[]]);
	for (const [from, to] of [[0, 2], [0, 3], [3, 4], [3, 6], [4, 6], [5, 6], [6, 6]]) v.add("indentOfFirst", indentOfFirst, [block, from, to]);
	return { notes: `${ENCODING} MARKER is omp's regular expression: whether it matches the argument.`, vectors: v.list };
}

function align() {
	const v = new Vectors();
	const long = `head ${"abc ".repeat(150)}tail/name.ts`;
	const base = ["alpha", "beta", "", "alpha", long, "beta", "(a+b)*[c]", long, "gamma np.float64(1.5)"];
	const capped = `${long.slice(0, 280)} …[+${long.length - 280} chars: line 5]`;
	const twoGaps = `${long.slice(0, 20)} …[+100 chars: line 5]${long.slice(120, 140)} …[+1,200 chars: line 5]${long.slice(-40)}`;
	v.add("lineIndex", lineIndex, [base]);
	v.add("lineIndex", lineIndex, [[]]);
	const at = (line: string, from: number) => matchLine(base, lineIndex(base), line, from);
	for (const line of ["alpha", "beta", "", "missing", capped, twoGaps, "(a+b)*[c] …[+4 chars: line 7]", "(a+b) …[+4 chars: line 7]", "head …[+1 chars: line x]"]) {
		for (const from of [0, 1, 4, 5, 9]) v.add("matchLine", at, [line, from], [base, line, from]);
	}
	const wide = Array.from({ length: 4_200 }, (_, i) => (i === 4_150 ? "needle and more" : `r${i % 9}`));
	for (const from of [0, 54, 55, 4_150]) {
		const line = "needle …[+9 chars: line 1]";
		v.add("matchLine", (text: string, start: number) => matchLine(wide, lineIndex(wide), text, start), [line, from], [wide, line, from]);
	}
	v.add("alignLines", alignLines, [base, ["alpha", "… [2-3]", "alpha", capped, "beta", "note", long]]);
	v.add("alignLines", alignLines, [base, ["beta", "alpha", "beta", "beta"]]);
	v.add("alignLines", alignLines, [[], ["a"]]);
	v.add("alignLines", alignLines, [base, []]);
	const log = logLines("align", 40);
	v.add("alignLines", alignLines, [log, log.filter((_, i) => i % 3)]);
	const astral = `${"🚀".repeat(210)}end`;
	v.add("alignLines", alignLines, [["x", astral], [`${astral.slice(0, 280)} …[+143 chars: line 2]`]]);
	return { notes: `${ENCODING} matchLine's index argument is left out: it is lineIndex of the first argument.`, vectors: v.list };
}

function view() {
	const v = new Vectors();
	const rebase = (peaks: SourcePeak[], folds: { from: number; to: number }[], offset?: number) => {
		rebasePeaks(peaks, folds, offset);
		return peaks;
	};
	const peaks = () => [
		{ line: 2, head: 1, headEnd: 1, score: 0.9 },
		{ line: 12, head: 9, headEnd: 10, score: 0.8 },
		{ line: 21, head: 18, headEnd: 19, score: 0.7 },
		{ line: 40, head: 40, headEnd: 40, score: 0.6 },
	];
	const folds = [{ from: 3, to: 6 }, { from: 14, to: 17 }, { from: 21, to: 25 }];
	v.add("rebasePeaks", rebase, [peaks(), folds, 0]);
	v.add("rebasePeaks", rebase, [peaks(), folds, 5]);
	v.add("rebasePeaks", rebase, [peaks(), [{ from: 9, to: 9 }], 0]);
	v.add("rebasePeaks", rebase, [peaks(), [], 0]);
	v.add("rebasePeaks", rebase, [[], folds, 0]);
	v.add("readCall", readCall, ["src/a.ts", 3, 9]);
	const spans: Span[] = [null, [4, 4], [5, 9], null, [12, 12], null];
	for (const [i, j] of [[0, 1], [0, 2], [1, 3], [2, 5], [3, 4], [0, 6], [5, 6], [2, 2]]) v.add("runSpan", runSpan, [spans, i, j]);
	v.add("fileSpans", fileSpans, [0, 1]);
	v.add("fileSpans", fileSpans, [4, 37]);
	const content = ["def a():", "", "    x = 1", "    y = 2", "    return x", "", "def b():", "\tz = 3", "\treturn z"];
	const shown = content.map((line, i) => `${10 + i}|${line}`);
	for (const indent of [true, false]) {
		v.add("renderFolds", renderFolds, [content, shown, 10, [{ from: 1, to: 4 }, { from: 7, to: 8 }], indent]);
		v.add("renderFolds", renderFolds, [content, content, 1, [{ from: 0, to: 0 }], indent]);
		v.add("renderFolds", renderFolds, [content, content, 1, [], indent]);
	}
	return { notes: `${ENCODING} rebasePeaks changes its first argument: the result is that argument afterwards.`, vectors: v.list };
}

type Why = (SpotlightReason | undefined)[];

function window() {
	const v = new Vectors();
	const r = new Rng("window units");
	const scoresOf = (list: readonly string[]) => list.map(line => (line.trim() ? r.int(0, 999) / 1000 : null));
	const log = logLines("window log", 60);
	const code = typescript("window-code", 4, [5, 12]).split("\n");
	const table = `intro\n${pipeTable("window table", 24, "## Latency")}\n\nend\n| lonely | names |\n|---|---|\nafter`.split("\n");
	const diff = gitDiff("window diff", 5, 2).split("\n");
	const history = gitLog("window history", 7, "stat").split("\n");
	const doc = markdown("window doc", 6, 2).split("\n");
	const wide = log.map((line, i) => (i % 11 === 3 ? `${line} ${"wide ".repeat(50)}` : line));
	const chinese = Array.from({ length: 40 }, () => hanLine(r));
	const samples: Record<string, string[]> = { log, code, table, diff, history, doc, wide, chinese };

	const seenOf = (text: readonly string[]): Seen => {
		const keys = text.map(norm);
		return { lines: new Set(keys.filter(key => key.length >= 12)), pairs: new Set(keys.slice(1).map((key, i) => pairKey(keys[i], key))) };
	};
	const braces = [...log.slice(0, 5), "}", ...log.slice(5, 10), "", ...log.slice(10, 15), "if (x) {", ...log.slice(15, 20)];
	const changed = [...log.slice(0, 5), "};", ...log.slice(5, 10), "", ...log.slice(10, 15), "status: new", ...log.slice(15, 20)];
	const runs: [string[], Seen[], number, boolean[] | undefined][] = [
		[log.slice(0, 20), [], 4, undefined],
		[log.slice(0, 20), [seenOf(log.slice(3, 12))], 4, undefined],
		[log.slice(0, 20), [seenOf(log.slice(3, 6))], 4, undefined],
		[log.slice(0, 20), [seenOf(log.slice(3, 6))], 3, undefined],
		[log.slice(0, 20), [seenOf(log.slice(0, 8)), seenOf(log.slice(8, 20))], 4, undefined],
		[log.slice(0, 20), [seenOf(log.slice(0, 20))], 4, log.slice(0, 20).map((_, i) => i === 9 || i === 19)],
		[changed, [seenOf(braces)], 4, undefined],
		[braces.map((line, i) => `${i + 1}|${line}`), [seenOf(braces)], 4, undefined],
		[["… [1-9]", ...log.slice(0, 5), "[cut: x]"], [seenOf(["… [1-9]", ...log.slice(0, 5), "[cut: x]"])], 4, undefined],
	];
	for (const args of runs) v.add("witnessedRuns", witnessedRuns, args);

	const ranked: [string, number[]][] = [];
	for (const [name, list] of Object.entries(samples)) {
		const scores = scoresOf(list);
		v.add("scoreOrder", scoreOrder, [scores]);
		v.add("rankLines", rankLines, [list, scores]);
		const { density, order } = rankLines(list, scores);
		ranked.push([name, density]);
		v.add("peakLines", peakLines, [list, undefined, scores, order]);
		v.add("peakLines", peakLines, [list, list.map((_, i) => i % 4 === 0), scores, order]);
		const lists = tableOf(list);
		v.add("tableOf", tableOf, [list]);
		if (lists.some(at => at >= 0)) list.forEach((_, i) => v.add("tableStructure", tableStructure, [lists, i]));
	}
	v.add("scoreOrder", scoreOrder, [[0.5, null, 0.5, 0, 0.25]]);
	v.add("rankLines", rankLines, [["only"], [0.4]]);
	v.add("rankLines", rankLines, [[], []]);
	v.add("peakLines", peakLines, [["only"], undefined, [0.4], [0]]);
	v.add("peakLines", peakLines, [["{", "a b", "```ts", "- x", "---", "12|}", "}"], undefined, [1, 1, 1, 1, 1, 1, 1], [0, 1, 2, 3, 4, 5, 6]]);

	const headers = (list: string[], witnessed: boolean[]) => ({ headers: diffHeaders(list, witnessed), witnessed });
	const binary = ["diff --git a/x.png b/x.png", "index 1..2 100644", "GIT binary patch", "literal 12", "zcmV;Z00012345", "", "delta 4", "Hcmabcde", "", "after"];
	for (const list of [diff, log.slice(0, 6), binary, [...diff.slice(0, 20), " M src/a.ts", "?? b.ts"], ["diff --git a/a b/a", "old mode 100644", "new mode 100755", "diff --git a/b b/b", "Binary files a/b and b/b differ"], ["diff --git a/a b/a", "@@ bad", "x"], ["diff --git a/a b/a", "--- a/a", "+++ b/a", "@@ -1,2 +1 @@", "-x", "", "\\ No newline at end of file", "extra"]]) {
		v.add("diffHeaders", headers, [list, list.map(() => false)]);
		v.add("diffHeaders", headers, [list, list.map((_, i) => i % 13 < 9)]);
	}

	const frame = (width: number[], list: string[], skip: boolean[], scores: number[], knobs: WindowKnobs, named: number[]) => {
		const passages = knobs.passages && { ...knobs.passages, named: (i: number) => named.includes(i) };
		return frameLines(width, list, skip, scores, { ...knobs, passages });
	};
	for (const [name, density] of ranked) {
		const list = samples[name];
		const width = list.map(line => (line.length > 400 ? 316 : line.length));
		const none = list.map(() => false);
		const some = list.map((_, i) => i % 9 < 3);
		const total = width.reduce((sum, chars) => sum + chars + 1, 0);
		const budget = Math.floor(total / 3);
		const order = [...density.keys()].sort((a, b) => density[a] - density[b]);
		const peaks = peakLines(list, undefined, density, order);
		const knobs = { budget, ctx: 1, head: 3, tail: 4, table: tableOf(list) };
		const variants: [boolean[], WindowKnobs][] = [
			[none, knobs],
			[some, knobs],
			[none, { ...knobs, ctx: 0, pick: list.map((_, i) => i % 2 === 0) }],
			[none, { ...knobs, budget: 200 }],
			[none, { ...knobs, passages: { peaks, named: () => false } }],
			[some, { ...knobs, passages: { peaks: peakLines(list, some, density, order), named: () => false, previewChars: total * 3 } }],
			[none, { ...knobs, source: peaks.slice(0, 4).map(line => ({ line, head: Math.max(0, line - 5), headEnd: Math.max(0, line - 4), score: density[line] })), passages: { peaks, named: () => false } }],
		];
		if (name === "diff") for (const skip of [none, some]) variants.push([skip, { ...knobs, diff: diffHeaders(list, [...skip]) }]);
		for (const [skip, k] of variants) {
			const named = [7, 21];
			const { passages } = k;
			const shown = passages ? { ...k, passages: { peaks: passages.peaks, named, previewChars: passages.previewChars } } : k;
			v.add("frameLines", frame, [width, list, skip, density, k, named], [width, list, skip, density, shown]);
		}
	}

	const reasons = (length: number, letters: string): Why => Array.from({ length }, () => {
		const letter = r.pick(letters.split(""));
		return letter === "." ? undefined : (letter as SpotlightReason);
	});
	v.add("fillSmallGaps", (width: number[], why: Why) => (fillSmallGaps(width, why), why), [[1, 2], [undefined, undefined]]);
	for (let k = 0; k < 8; k++) {
		const width = Array.from({ length: 40 }, () => r.int(0, 70));
		v.add("fillSmallGaps", (w: number[], why: Why) => (fillSmallGaps(w, why), why), [width, reasons(40, k % 2 ? "aabbr" : ".sbbcr")]);
	}
	const headed: string[][] = [groupedMatches("units", codeMatch, undefined, 2).split("\n"), doc, ["# a", "", "text", "## b", "x", "# c", "", "### d", "y"]];
	for (const list of headed) {
		for (const letters of ["bbbbbba", "bbr.", "bbbbbbbbbc"]) v.add("keepHeadings", (l: string[], why: Why) => (keepHeadings(l, why), why), [list, reasons(list.length, letters)]);
	}
	for (const list of [history, gitLog("units patches", 4, "patch").split("\n"), log.slice(0, 9)]) {
		for (const letters of ["bbbbbbbba", "rrrrb.", "bbbbbbbbbbbbbbbc"]) v.add("keepCommitHeaders", (l: string[], why: Why) => (keepCommitHeaders(l, why), why), [list, reasons(list.length, letters)]);
	}
	const divided = ["a", "---", "", "b", "…", "text", "- •", "", "```", "...", "c"];
	const fold = (chosen: Parameters<typeof foldDividers>[0], list: string[]) => (foldDividers(chosen, list), chosen);
	for (const letters of ["bbaccbccaab", "sssbaabscba", "baabcbaacab"]) {
		for (const item of [1, 4, 5]) v.add("foldDividers", fold, [{ why: letters.split("") as SpotlightReason[], budget: 90, used: 40, last: { item, chars: 9 } }, divided]);
	}

	for (const line of [...LINES, "sync batch 12: 3,401 rows 4.5ms", "٣ rows ４"]) v.add("lineShape", lineShape, [line]);
	const batch = (count: number, odd: (i: number) => string | undefined) => Array.from({ length: count }, (_, i) => odd(i) ?? `batch ${i}: ok`);
	const uniform = [
		batch(49, () => undefined),
		batch(50, () => undefined),
		batch(60, i => (i === 30 ? "batch 30: lost" : undefined)),
		["header", ...batch(80, i => (i % 40 === 39 ? "torn" : undefined)), "", "done"],
		batch(90, i => (i % 3 ? undefined : `row ${i} packed`)),
		batch(90, i => ["a", "b", "c", undefined][i % 4]),
		batch(60, i => (i % 12 === 5 ? `odd ${"x".repeat(i)}` : undefined)),
		batch(60, i => (i % 10 ? undefined : "… [1-9]")),
	];
	for (const list of uniform) {
		v.add("uniformShape", uniformShape, [list, list.map(() => false)]);
		v.add("uniformShape", uniformShape, [list, list.map((_, i) => i < 8)]);
	}
	for (const list of [diff, history, log, ["@@ -1 +1 @@", "+++ b/x"], ["@@ -1 +1 @@", "--- b/x"], ["12|@@ -1 +1 @@", "12|+++ x"], ["@@ -1 +1 @@", "--- a/x"]]) v.add("isDiff", isDiff, [list]);
	const grids = [
		boxes(6, 3).split("\n"),
		boxes(3, 2).split("\n").slice(0, 9),
		Array.from({ length: 12 }, () => "#..#..#"),
		Array.from({ length: 12 }, () => "#..#..#."),
		Array.from({ length: 12 }, (_, i) => "#".repeat(8 + (i % 4))),
		Array.from({ length: 12 }, () => "🟥🟦🟩🟨"),
		Array.from({ length: 12 }, () => "abcdefghijklmnop"),
		Array.from({ length: 12 }, () => "abcdefghijklmnopq"),
		log,
	];
	for (const list of grids) v.add("isGrid", isGrid, [list]);
	return {
		notes: `${ENCODING} diffHeaders changes its second argument: the result is {headers, witnessed} with that argument afterwards. fillSmallGaps, keepHeadings and keepCommitHeaders change \`why\` and foldDividers its window: the result is the changed argument (a removed \`last\` is absent). In frameLines' knobs, passages.named is a function in omp; here it is the list of lines it is true for.`,
		vectors: v.list,
	};
}

function context() {
	const v = new Vectors();
	type Messages = Parameters<typeof buildCallContext>[0];
	const call = (id: string, name: string, args: Record<string, unknown>) => ({ type: "toolCall", id, name, arguments: args });
	const text = (value: string) => ({ type: "text", text: value });
	const assistant = (...content: unknown[]) => ({ role: "assistant", content, timestamp: 0 });
	const user = (content: unknown, extra: object = {}) => ({ role: "user", content, timestamp: 0, ...extra });
	const result = (id: string) => ({ role: "toolResult", toolCallId: id, toolName: "bash", content: [text("ok")], isError: false, timestamp: 0 });
	const long = `${"0123456789".repeat(205)}`;
	const session = [
		user("reminder", { synthetic: true }),
		user([text("  "), { type: "image", data: "", mimeType: "image/png" }]),
		user([text("Fix the lease."), text("Then test it.\n")]),
		assistant(text("Looking."), call("c1", "bash", { i: "Listing", command: "ls" }), call("c2", "bash", { command: "pwd" })),
		result("c1"),
		result("c2"),
		assistant(call("c3", "read", { path: "a.ts" }), call("c4", "bash", { command: 7 })),
		user("later message"),
		assistant(text(" Now "), call("c5", "bash", { command: "cat a" }), text("run it. "), call("c6", "bash", { command: "cat b" }), text("never read"), call("c7", "bash", { command: "cat c" })),
	];
	const cases: [unknown[], string, string, string | undefined][] = [
		[[], "x", "ls", undefined],
		[session, "c1", "ls", "Listing"],
		[session, "c2", "pwd", "  "],
		[session, "c3", "read a.ts", undefined],
		[session, "c5", "cat a", " Reading a "],
		[session, "c6", "cat b", undefined],
		[session, "c7", "cat c", undefined],
		[session, "missing", "cat d", "x"],
		[[user(`${long}🚀`), assistant(text(`${long}end`), call("a", "bash", { command: long }), call("b", "bash", { command: long }))], "b", long, long],
		[[user(`${"0".repeat(1_999)}🚀`), assistant(text(`🚀${"0".repeat(1_999)}`), call("a", "bash", {}))], "a", "x", "租约🚀"],
		[[assistant(text("no user"), call("a", "bash", { command: "ls" })), result("a"), assistant(call("b", "bash", { command: "pwd" }))], "b", "pwd", ""],
	];
	for (const [messages, id, source, intent] of cases) {
		v.add("buildCallContext", (m: unknown[], ...rest: [string, string, string | undefined]) => buildCallContext(m as unknown as Messages, ...rest), [messages, id, source, intent]);
	}
	const calls: [string, unknown][] = [
		["grep", { pattern: "TODO", path: "src" }],
		["grep", { i: "Finding", pattern: "TODO" }],
		["wait", { i: "Waiting" }],
		["wait", {}],
		["wait", undefined],
		["wait", null],
		["list", ["a"]],
		["odd", { a: undefined, b: null, n: 1.5, big: 1e21, deep: { z: 1, a: ["é", "\u2028", "\n", "🚀", "\u0001"] } }],
		["bash", { command: "ls" }],
		["bash", { command: 7 }],
		["eval", { language: "py", code: "print(1)" }],
		["read", { path: "a.ts" }],
		["edit", { input: "[a.ts#1A2B]\n+added\n+++ keep\n-removed\n+" }],
		["edit", { path: "a.ts", old_string: "a", new_string: "+b\nc" }],
		["edit", { edits: [{ diff: "+x\n y" }, { diff: 3 }, "z", { diff: "@@\n+w" }] }],
		["edit", { input: "in", new_string: "new", edits: [{ diff: "+d" }] }],
		["edit", { path: "a.ts" }],
		["edit", "text"],
		["write", { path: "a.ts", content: "x\ny" }],
	];
	for (const args of calls) {
		v.add("callSummary", callSummary, args);
		v.add("callCommand", callCommand, args);
	}
	return { notes: `${ENCODING} An argument field that is undefined in omp is also null here, though JSON.stringify leaves it out of a summary.`, vectors: v.list };
}

function selector() {
	const v = new Vectors();
	const paths = "a.ts|a.ts:5|a.ts:5-9|a.ts:5-|a.ts:5+3|a.ts:5+|a.ts:5..9|a.ts:5..|a.ts:L5-L9|a.ts:-20|a.ts:raw|a.ts:RAW|a.ts:img|a.ts:conflicts|a.ts:1-5,9-12|a.ts:1-5,-15|a.ts:1-5:raw|a.ts:raw:1-5|a.ts:raw:-60|a.ts:-60:raw|a.ts:1-3:raw,9:raw|a.ts:raw:5,raw:9-12|a.ts:1-30,:-30|a.ts:20:40,85:100|a.ts:12:5|clip.mp4:1:30|a.ts:raw:raw|a.ts:|:5|a:b.ts|C:\\x\\a.ts:3|a.ts:abc|a.ts:5-9:conflicts|a.ts:1,2,3|local://3.log:1-30|local://3.log|https://x.dev:80|https://x.dev/p:5-9|文档/表.md:3-4|a.ts:0|a.ts:9-5|a.ts:1-5,|a.ts:L5|a.ts:5L|a.ts: 5|dir:5/a.ts|a.ts:1-2,3:4,5-6|".split("|");
	for (const target of paths) {
		v.add("splitPathAndSel", splitPathAndSel, [target]);
		v.add("splitPathAndSel", splitPathAndSel, [target, { foldListColons: false }]);
	}
	const selectors = [undefined, ..."|5|5-9|5-|5+3|5+|5+0|5..9|5..|L5-L9|l5-l9|-20|-0|0|9-5|raw|Raw|img|conflicts|1-5,9-12|9-12,1-5|1-5,4-9|1-5,6-9|1-5,7-9|5-,1-2|5-,9-12|1-5,-15|-5,-15|1-5,-15,30|raw:1-5|1-5:raw|raw:-60|-60:raw|raw:1-5,-3|1-5:conflicts|raw:raw|1-5:9-12|abc|abc:raw|1-5:abc|raw:1-5:raw|-5-9|-5+9:1|constructor|1,,2|1-5, 7|00012|1e3|99999999999".split("|")];
	for (const sel of selectors) {
		v.add("parseSel", parseSel, [sel]);
		let parsed: ParsedSelector;
		try {
			parsed = parseSel(sel);
		} catch {
			continue;
		}
		v.add("isRawSelector", isRawSelector, [parsed]);
		for (const total of parsed.kind === "tail" ? [0, 1, 10, 100] : [100]) v.add("resolveTailSelector", resolveTailSelector, [parsed, total]);
	}
	return { notes: `${ENCODING} An open-ended range has endLine null; \`raw\` and \`ranges\` are absent or null when unset.`, vectors: v.list };
}

function trace() {
	const v = new Vectors();
	const r = new Rng("trace units");
	const random = Array.from({ length: 90 }, (_, i) => (i % 7 === 3 ? null : r.int(0, 400) / 1000));
	const scores: (number | null)[][] = [[], [null, null], [0.5], [null, 0.5, null], [0.1, 0.1, 0.1], [0.3, 0.1, null, 0.2, 0.3], [0, -1, 5, 2.5], random];
	for (const list of scores) {
		v.add("heatRanks", heatRanks, [list]);
		v.add("encodeHeat", encodeHeat, [list]);
		v.add("encodeHeat", encodeHeat, [list, 3]);
	}
	const masks = [[], [true], [false], [true, true, false, true], [false, true, true], random.map(score => score !== null && score > 0.1)];
	for (const mask of masks) v.add("keptRanges", keptRanges, [mask]);
	for (const max of [1, 2, 0]) v.add("encodeRankPart", encodeRankPart, [[0, 1, 0.5, -1, 3, 1 / 3, 0.0004, 0.99999], max]);
	v.add("encodeRankPart", encodeRankPart, [[], 1]);
	v.add("encodeRankPart", encodeRankPart, [Array.from({ length: 5_003 }, (_, i) => (i % 1_296) / 1_295), 1]);

	const base = [...logLines("trace", 14), "", "same", "same", "same", "end"];
	const text = base.join("\n");
	const input: ShapeInput = { tool: "bash", text };
	const read: ShapeInput = {
		tool: "read",
		path: "src/a.ts",
		text,
		read: { path: "src/a.ts", lines: base, shown: base.map((line, i) => `${41 + i}|${line}`), firstLine: 41, selected: true },
	};
	const numbered = read.read!.shown;
	const long = `start ${"x".repeat(600)} end`;
	const shown: [ShapeInput, string][] = [
		[input, text],
		[input, ""],
		[input, "nothing of it"],
		[input, [...base.slice(0, 3), "… [4-12]", ...base.slice(12)].join("\n")],
		[input, [...base.slice(0, 3), "… [9 lines: read local://1.log:4-12]", ...base.slice(12), "[cut: local://1.log]"].join("\n")],
		[input, [...base.slice(0, 3), "… [4 lines hidden]", "note", "… [2 rows]", ...base.slice(12)].join("\n")],
		[input, [...base.slice(0, 3), "↺ :4-6", "… [7-9] (2 commits: 1a2b3c4 \"x\", 5d6e7f8)", ...base.slice(9)].join("\n")],
		[input, [...base.slice(0, 3), "… [400-900]", ...base.slice(12)].join("\n")],
		[input, [base[0], "…  [", "… [x]", "… [y]", base[13]].join("\n")],
		[input, ["same", "same"].join("\n")],
		[read, [...numbered.slice(0, 3), "    … [lines 44-52]", ...numbered.slice(12)].join("\n")],
		[read, ["[src/a.ts#1A2B]", numbered[0], "↺ :42-50", "… [51-59]"].join("\n")],
		[read, [numbered[0], "… [9 lines: read src/a.ts:42-50]", numbered[10]].join("\n")],
		[read, [numbered[0], "… [9 lines: read src/b.ts:42-50]", numbered[10]].join("\n")],
		[read, [numbered[0], "… [1-9]", numbered[10]].join("\n")],
		[{ tool: "bash", text: `a\n${long}\nb` }, `a\n${long.slice(0, 280)} …[+${long.length - 280} chars: line 2]\nb`],
		[{ tool: "bash", text: "" }, ""],
	];
	for (const args of shown) v.add("traceUnchanged", traceUnchanged, args);
	return { notes: `${ENCODING} traceUnchanged's input has the fields of ShapeInput that it reads.`, vectors: v.list };
}

function tokens() {
	const v = new Vectors();
	const r = new Rng("token units");
	const texts = [
		...TEXTS,
		...LINES,
		"<|endoftext|>",
		"<|endofprompt|> x <|fim_prefix|>",
		" ".repeat(300),
		"\n".repeat(300),
		"\r\n\t\r\n",
		"x".repeat(1_000),
		"0123456789".repeat(40),
		"👩‍💻🇨🇳é e\u0301 \u200b",
		"\u0000spotlight-copy\u0000",
		"\ufffd half",
		logLines("tokens", 60).join("\n"),
		python("tokens", 5),
		typescript("tokens", 4),
		markdown("tokens", 5),
		gitDiff("tokens", 2, 2),
		boxes(6, 4),
		pipeTable("tokens", 12),
		Array.from({ length: 40 }, () => hanLine(r)).join("\n"),
		Array.from({ length: 40 }, () => emojiLine(r)).join("\n"),
		logLines("tokens long", 2_500).join("\n"),
	];
	for (const text of texts) v.add("countTokens", countTokens, [text]);
	return { notes: `${ENCODING} countTokens is o200k_base; text that spells a special token counts as ordinary text or not, as recorded.`, vectors: v.list };
}

export const UNITS: Record<string, () => { notes: string; vectors: Vector[] }> = {
	command,
	lines,
	align,
	view,
	window,
	context,
	selector,
	trace,
	tokens,
};
