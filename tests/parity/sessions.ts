/** The scripted sessions, by file name. A session's calls share one shaping state, as in omp. */
import {
	boxes,
	cargoTest,
	codeMatch,
	emojiLine,
	exactLog,
	exactly,
	flatMatch,
	gitDiff,
	gitLog,
	go,
	goTest,
	groupedMatches,
	han,
	hanLine,
	jest,
	logLine,
	logLines,
	markdown,
	pipeTable,
	prose,
	pytest,
	python,
	records,
	Rng,
	rust,
	typescript,
} from "./content";
import type { SessionScript } from "./harness";

const TASK = "Find out why the ledger total drifts after a replica lease expires, then fix it.";

/** `cat -n` of a file's lines from `first`. */
function numbered(text: string, first = 1): string {
	const lines = text.replace(/\n$/, "").split("\n");
	return `${lines.map((line, i) => `${String(first + i).padStart(6)}\t${line}`).join("\n")}\n`;
}

/** Lines `from`–`to` of a file, as `sed -n` prints them. */
function range(text: string, from: number, to: number): string {
	return `${text.replace(/\n$/, "").split("\n").slice(from - 1, to).join("\n")}\n`;
}

/** The names a module defines, in order. */
function defined(text: string): string[] {
	return [...text.matchAll(/(?:def|function|const|fn|func(?: \([^)]*\))?) (\w{6,})/g)].map(match => match[1]);
}

const ledgerPy = python("ledger", 16);
const widePy = python("wide", 32, [12, 44]);
const storeTs = typescript("store", 13);
const wideTs = typescript("wide-store", 30, [14, 40]);
const leaseRs = rust("lease", 22);
const queueGo = go("queue", 24);
const guideMd = markdown("operations", 18);
const agentsMd = markdown("agents", 16);
const readmeMd = markdown("readme", 14, 2);

const prettyJson = (seed: string, count: number) => JSON.stringify({ page: 1, items: records(seed, count) }, null, 2);
const csv = (seed: string, count: number) =>
	[
		'"id","name","owner","price","active"',
		...records(seed, count).map(r => `"${r.id}","${r.name}","${r.owner}","${r.price}","${r.active}"`),
	].join("\n");
const aligned = (seed: string, count: number) =>
	[
		"id      name                      owner     price",
		...records(seed, count).map(
			r => `${String(r.id).padEnd(8)}${String(r.name).padEnd(26)}${String(r.owner || "none").padEnd(10)}${r.price}`,
		),
	].join("\n");
const batches = (count: number, odd: readonly number[]) =>
	Array.from({ length: count }, (_, i) =>
		odd.includes(i) ? `sync batch ${i}: checksum mismatch, skipped` : `sync batch ${i}: wrote ${(i * 37) % 500} rows in ${(i * 7) % 90} ms ok`,
	).join("\n");

/** JavaScript whose one array is strict JSON, over 30k characters even compacted, without a block to outline. */
const fixturesJs = `export default [\n${records("rows", 200)
	.map((row, i) => JSON.stringify({ ...row, note: prose(new Rng(`row ${i}`), 24) }))
	.join(",\n")}\n]\n`;

/** A fixed-width table whose columns line up; `lead` is printed before every row. */
function columns(seed: string, count: number, lead = ""): string[] {
	const r = new Rng(seed);
	return Array.from(
		{ length: count },
		(_, i) => `${lead}${[r.hex(6), r.pick(["open", "held", "gone"]), 1000 + i, r.pick(["eu-west", "us-east", "ap-main"])].join(" ".repeat(12))}`,
	);
}

/**
 * Python whose bodies repeat one line, so only the distinct headers rank as peaks: whole bodies are opened, or, when
 * the hottest one is `giant` lines long, the run around its hottest line.
 */
function steadyPy(functions: number, body: number, giant = 0): string {
	const steps = (count: number) => Array.from<string>({ length: count }).fill("    state.step()");
	const out: string[] = [];
	for (let i = 0; i < functions; i++) out.push(`def phase_${i}_of_replay(state):`, ...steps(body), "");
	if (giant) out.push("def settle_everything(state):", ...steps(giant), "");
	return `${out.join("\n")}\n`;
}

/** One function whose long body holds no inner block, so an outline can only open the run around its hottest line. */
function flatPy(): string {
	const r = new Rng("flat");
	const out = ["import tables", "", "def small(ledger):", "    return ledger", "", "def build_everything(state):"];
	for (let i = 0; i < 230; i++) {
		if (i % 17 === 9) out.push("");
		out.push(i >= 120 && i < 126 ? `    state = settle_expired(state, ${i})` : `    state = apply_step(state, "${r.hex(6)}", ${i})`);
	}
	out.push("    return state", "", "def with_rollback(state):", "    def rollback(error):");
	for (let i = 0; i < 9; i++) out.push(`        state.undo(error, ${i})`);
	out.push("    return settle_expired(state, rollback)", "");
	for (let i = 0; i < 6; i++) out.push(`TABLE_${i} = tables.load("${r.hex(4)}")`);
	return `${out.join("\n")}\n`;
}

/** A Markdown document in Chinese. */
function hanGuide(): string {
	const r = new Rng("han doc");
	const out = ["# 运维说明", ""];
	for (let i = 0; i < 24; i++) {
		out.push(`## ${han(r, 4)} ${i}`, "", hanLine(r) + hanLine(r), "");
		out.push(`- ${hanLine(r)}`, `- ${hanLine(r)} 🚀`, `- ${hanLine(r)}`, "");
	}
	return `${out.join("\n")}\n`;
}

function emojiText(length: number): string {
	const r = new Rng(`emoji file ${length}`);
	return exactly(length, () => emojiLine(r));
}

const longDir = (part: string) => `packages/${Array.from({ length: 9 }, (_, i) => `${part}-module-directory-${i}`).join("/")}`;

export const SESSIONS: Record<string, SessionScript> = {
	"bash-limits": {
		async run(s) {
			s.user(TASK);
			for (const length of [3_600, 3_899, 3_900, 3_901]) {
				await s.bash(`journalctl -u ledger --since ${length}`, exactLog(`journal ${length}`, length));
			}
			await s.bash("systemctl status ledger", exactLog("status", 9_000), {
				intent: "Checking worker: which worker retried the lease",
				said: "The journal shows retries. I will look at the service status next.",
			});
		},
	},
	"program-limits": {
		async run(s) {
			s.user(TASK);
			for (const length of [7_799, 7_800, 7_801]) {
				await s.bash(`python3 report.py --rows ${length}`, exactLog(`report ${length}`, length));
			}
			await s.eval("for row in rows:\n    print(row)", exactLog("eval rows", 7_801));
			await s.eval("print(archive.show(7))", exactLog("eval archive", 9_500), { archive: true });
		},
	},
	"search-limits": {
		async run(s) {
			s.user(TASK);
			for (const length of [2_599, 2_600, 2_601]) {
				await s.tool("grep", { pattern: `await ${length}` }, groupedMatches(`grep ${length}`, codeMatch, length, 9));
			}
			await s.tool("glob", { path: "src/**/*.ts" }, logLines("glob", 60).map((_, i) => `src/part${i % 7}/${["merge", "flush"][i % 2]}-${i}.ts`).join("\n"));
			await s.tool("find", { query: "where leases expire" }, groupedMatches("find", codeMatch, 5_200, 12), { intent: "Finding rotate: where rotate awaits the lease" });
		},
	},
	"bash-search": {
		hot: /await verify\(lease/,
		async run(s) {
			s.user(TASK);
			const r = new Rng("rg");
			const matches = (length: number) => exactly(length, () => flatMatch(r));
			await s.bash("rg -n 'await' src", matches(2_600));
			await s.bash("cd /srv/app && grep -rn await src", matches(2_601));
			await s.bash("git grep -n await; fd store", matches(7_000), { intent: "Finding verify calls on the lease" });
			await s.bash("rg -n await src | sort | uniq -c", matches(3_800));
		},
	},
	pytest: {
		async run(s) {
			s.user(TASK);
			await s.bash("uv run pytest -v", pytest("unit", 90, 3), { exitCode: 1, said: "Running the tests first." });
			await s.bash("python -m pytest -v tests/test_order.py", pytest("orders", 70, 0));
			await s.bash("pytest -v -q | tail -30", pytest("short", 24, 1), { exitCode: 1 });
			await s.bash("pytest -v --maxfail=20", pytest("many", 200, 20), { exitCode: 1, intent: "Checking failures: which ledger tests fail" });
		},
	},
	"cargo-test": {
		async run(s) {
			s.user(TASK);
			await s.bash("cargo test", cargoTest("crate", 120, 3), { exitCode: 101 });
			await s.bash("cargo test --workspace 2>&1", cargoTest("workspace", 160, 0));
			await s.bash("cd crates/ledger && RUST_LOG=debug cargo test", cargoTest("nested", 110, 1), { exitCode: 101 });
		},
	},
	"jest-go-test": {
		async run(s) {
			s.user(TASK);
			await s.bash("npx jest --verbose", jest("web", 14, true), { exitCode: 1 });
			await s.bash("npm run test", jest("web again", 11, false));
			await s.bash("go test -v ./...", goTest("store", 40, 3, 4), { exitCode: 1 });
			await s.bash("go test -v ./store", goTest("passing", 50, 0, 3));
			await s.bash("go test -v ./queue", goTest("quiet", 130, 2), { exitCode: 1 });
			await s.bash("cat test.log && npx vitest", jest("vitest", 12, true), { exitCode: 1 });
		},
	},
	"read-python": {
		files: { "src/ledger.py": ledgerPy },
		hot: /raise ValueError\(f"no lease/,
		async run(s) {
			s.user(TASK);
			await s.read("src/ledger.py", { before: "[src/ledger.py#3F2A]\n", intent: "Reading ledger: where a missing lease raises" });
			await s.read("src/ledger.py:60-110", { after: "\n\n[400 more lines in file. Use src/ledger.py:111- to continue]" });
			await s.read("src/ledger.py:1-12");
		},
	},
	"read-python-named": {
		files: { "src/ledger.py": ledgerPy, "src/other.py": python("other", 15) },
		async run(s) {
			const [, , third, , , , seventh] = defined(ledgerPy);
			s.user(`${TASK} Start with ${third}.`);
			await s.read("src/ledger.py", { said: `${seventh} calls it, so I need both.` });
			await s.read("src/other.py:20-", { intent: "Reading other: the rest of the module" });
			await s.read("src/ledger.py:30-", { intent: "Reading ledger: the folded bodies" });
		},
	},
	"read-ranges": {
		files: { "src/store.ts": storeTs, "src/lease.rs": leaseRs, "docs/operations.md": guideMd },
		hot: /logger\.debug\("settle/,
		async run(s) {
			s.user(TASK);
			await s.read("src/store.ts:100-250", { before: "[src/store.ts#91BC]\n", after: "\n\n[Use src/store.ts:251- to continue]" });
			await s.read("src/lease.rs:150-", { intent: "Reading lease: the last match arms" });
			await s.read("docs/operations.md:60-", { intent: "Reading operations: defaults" });
		},
	},
	"read-python-wide": {
		files: { "src/wide.py": widePy },
		hot: /with lock_for\(lease/,
		async run(s) {
			s.user(TASK);
			const names = defined(widePy);
			await s.read("src/wide.py", { intent: `Reading wide: how ${names[9]} and ${names[20]} take the lock` });
		},
	},
	"read-typescript": {
		files: { "src/store.ts": storeTs },
		hot: /throw new Error\(`no quota/,
		async run(s) {
			s.user(TASK);
			await s.read("src/store.ts", { before: "[src/store.ts#91BC]\n" });
			await s.read("src/store.ts:200-", { said: "The second half holds the class." });
			await s.read("src/store.ts:40-60");
			await s.read("src/store.ts:-30");
		},
	},
	"read-typescript-wide": {
		files: { "src/wide-store.ts": wideTs },
		hot: /No such line/,
		async run(s) {
			s.user(`${TASK} Look at ${defined(wideTs)[4]}.`);
			await s.read("src/wide-store.ts:10-700", { intent: "Reading store: how the total is limited" });
		},
	},
	"read-rust": {
		files: { "src/lease.rs": leaseRs },
		hot: /match lease\./,
		async run(s) {
			s.user(TASK);
			await s.read("src/lease.rs", { intent: "Reading lease: which match arms fail" });
			await s.read("src/lease.rs:100-180");
			await s.read("src/lease.rs:100-180,300-", { text: range(leaseRs, 100, 180), sync: false });
		},
	},
	"read-go": {
		files: { "queue/queue.go": queueGo },
		async run(s) {
			s.user(TASK);
			await s.read("queue/queue.go", { unanswered: true, said: `${defined(queueGo)[3]} looks wrong.` });
			await s.read("queue/queue.go:90-260", { intent: "Reading queue: the limit errors" });
			await s.read("queue/queue.go:90-120");
		},
	},
	"cat-python": {
		files: { "src/ledger.py": ledgerPy, "src/small.py": python("small", 4) },
		async run(s) {
			s.user(TASK);
			await s.bash("cat src/ledger.py", ledgerPy, { intent: "Reading ledger: how the total is kept" });
			await s.bash("sed -n '80,140p' src/ledger.py", range(ledgerPy, 80, 140));
			await s.bash("cd src && cat small.py", python("small", 4));
			await s.bash("sed -n '1,40p;60,90p' src/ledger.py", range(ledgerPy, 1, 40) + range(ledgerPy, 60, 90));
		},
	},
	"cat-numbered": {
		files: { "src/store.ts": storeTs, "src/lease.rs": leaseRs },
		hot: /await rotate\(/,
		async run(s) {
			s.user(TASK);
			await s.bash("cat -n src/store.ts", numbered(storeTs));
			await s.bash("nl -ba src/lease.rs | sed -n '20,290p'", numbered(range(leaseRs, 20, 290), 20));
		},
	},
	"cat-many": {
		files: {
			"queue/a.go": go("alpha", 13),
			"queue/b.go": go("beta", 14),
			"queue/note.txt": "short\n",
			"src/c.go": go("gamma", 16),
			"src/d.go": go("delta", 16),
		},
		hot: /over settle limit/,
		async run(s) {
			s.user(TASK);
			await s.bash("cat queue/*.go", go("alpha", 13) + go("beta", 14), { intent: "Reading queue: every limit error" });
			await s.bash("wc -l queue/note.txt; head -n 230 src/c.go", `1 queue/note.txt\n${range(go("gamma", 16), 1, 230)}`);
			await s.bash("cat src/missing.go; cat src/d.go | head -220", `cat: src/missing.go: No such file or directory\n${range(go("delta", 16), 1, 220)}`, { exitCode: 1 });
		},
	},
	"sed-ranges": {
		files: { "src/store.ts": storeTs, "src/lease.rs": leaseRs },
		async run(s) {
			s.user(TASK);
			await s.bash("sed -n '1,260p' src/store.ts", range(storeTs, 1, 260), { scoreFree: true });
			await s.bash("cat src/lease.rs | sed -n '1,240p'", range(leaseRs, 1, 240));
			await s.bash("cat src/lease.rs | sed -n '250,330p'", range(leaseRs, 250, 330));
		},
	},
	"grep-context": {
		files: { "src/ledger.py": ledgerPy },
		async run(s) {
			s.user(TASK);
			const lines = ledgerPy.replace(/\n$/, "").split("\n");
			const window = (from: number, to: number, prefix = "") =>
				lines.slice(from - 1, to).map((line, i) => `${prefix}${from + i}${/total/.test(line) ? ":" : "-"}${line}`).join("\n");
			await s.bash("grep -n -C 120 'total = 0' src/ledger.py", `${window(1, 250)}\n--\n${window(280, 300)}`);
			await s.bash("rg -n total --context 90 src", `${window(20, 240, "src/ledger.py-")}\n--\n${window(300, 320, "src/ledger.py-")}`);
		},
	},
	"print-and-test": {
		files: { "src/ledger.py": ledgerPy, "README.md": readmeMd },
		hot: /raise ValueError|must verify/,
		async run(s) {
			s.user(TASK);
			await s.bash("bat src/ledger.py README.md; pytest -v", ledgerPy + readmeMd + pytest("after print", 80, 2), { exitCode: 1 });
			await s.bash("more README.md; pytest -v", `${readmeMd}${pytest("second", 70, 0)}`);
		},
	},
	"markdown-read": {
		files: { "docs/operations.md": guideMd, "docs/short.md": markdown("short", 7, 2) },
		hot: /must (?:settle|verify) each/,
		async run(s) {
			s.user(TASK);
			await s.read("docs/operations.md", { intent: "Reading operations: how leases settle" });
			await s.read("docs/short.md");
			await s.read("docs/operations.md:40-75");
			await s.read("docs/operations.md:20-");
		},
	},
	"markdown-cat": {
		files: { "docs/operations.md": guideMd, "README.md": readmeMd },
		async run(s) {
			s.user(`${TASK} Rotate the ${/## \w+ the (\w+)/.exec(readmeMd)?.[1]} too.`);
			await s.bash("cat README.md", readmeMd, { scoreFree: true });
			await s.bash("cat docs/operations.md", guideMd);
			await s.bash("cat README.md docs/operations.md", readmeMd + guideMd, { unanswered: true });
		},
	},
	json: {
		files: { "data/orders.json": prettyJson("orders", 60) },
		hot: /"owner": "chen"|\|chen\|/,
		async run(s) {
			s.user(TASK);
			await s.bash("curl -s localhost/orders", prettyJson("api", 70), { intent: "Checking orders: which orders chen owns" });
			await s.read("data/orders.json");
			await s.bash("cat data/orders.json | head -300", range(prettyJson("orders", 60), 1, 300));
			await s.bash("jq . data/nested.json", JSON.stringify({ meta: { pages: 3, tags: ["a", "b"], empty: {}, none: [] }, groups: records("groups", 14).map((r, i) => ({ ...r, total: 9007199254740993n.toString(), ratio: i / 8, inner: { rows: [[1, "x|y"], [2, "null"]], text: "a\n  b" } })) }, null, 2));
		},
	},
	jsonl: {
		async run(s) {
			s.user(TASK);
			await s.bash("cat events.jsonl", records("events", 60).map(r => JSON.stringify(r)).join("\n"));
			await s.eval("for row in rows: print(row)", records("reprs", 90).map(r => `{'id': ${r.id}, 'name': '${r.name}', 'owner': ${r.owner ? `"${r.owner}"` : "None"}, 'active': ${r.active ? "True" : "False"}, 'loss': nan}`).join("\n"));
			await s.eval("print(big)", `result = [${records("one line", 50).map(r => `{'id': ${r.id}, 'pair': (1, ${r.price}), 'name': '${r.name}'}`).join(", ")}]\ndone\n${logLines("after repr", 45).join("\n")}`);
		},
	},
	"json-large-cat": {
		files: { "src/fixtures.js": fixturesJs },
		async run(s) {
			s.user(TASK);
			await s.bash("cat src/fixtures.js", fixturesJs);
		},
	},
	"json-large-read": {
		files: { "src/fixtures.js": fixturesJs },
		async run(s) {
			s.user(TASK);
			await s.read("src/fixtures.js", { sync: false });
		},
	},
	tabular: {
		files: { "data/orders.csv": csv("csv file", 80) },
		async run(s) {
			s.user(TASK);
			await s.bash("sqlite3 -csv ledger.db 'select * from orders'", csv("csv", 120), { intent: "Checking orders: prices of merge-lease" });
			await s.read("data/orders.csv");
			await s.bash("psql -c 'select * from orders'", aligned("aligned", 90));
			await s.eval("print(df.to_string())", aligned("frame", 190).replace(/none/g, "    "), { exitCode: 0 });
			await s.eval("print(weights)", Array.from({ length: 130 }, (_, i) => ` [ ${i}.5    ${i * 3}.25   -${i}.125    0.     1e-0${i % 9} ]`).join("\n"));
		},
	},
	"numpy-and-cut-json": {
		async run(s) {
			s.user(TASK);
			await s.eval("print(scores)", Array.from({ length: 160 }, (_, i) => `fold ${i}: ${["loss", "gain", "drift", "bias", "error"][i % 5]} np.float64(${i}.${i % 7}5) of np.int64(${i * 13}) ${logLines(`np ${i}`, 1)[0].slice(9)}`).join("\n"));
			await s.bash("curl -s localhost/orders | head -400", prettyJson("cut", 80).split("\n").slice(0, 400).join("\n"));
			await s.eval("print(stats)", `np.float64(nan) np.float32(-1.5e-3)\n${exactLog("np short", 3_700)}`);
		},
	},
	"diff-small": {
		async run(s) {
			s.user(TASK);
			await s.bash("git diff", gitDiff("small", 5, 3));
			await s.bash("git diff --stat", gitDiff("stat", 40, 1).split("\n").filter(l => l.startsWith("+++")).map((l, i) => ` ${l.slice(6)} | ${i} +-`).join("\n"));
			await s.bash("git diff HEAD~1 && git status --short", `${gitDiff("status", 6, 2)}${logLines("st", 30).map((_, i) => ` M src/file-${i}.ts`).join("\n")}\n`);
		},
	},
	"diff-large": {
		hot: /return settle\(lease|rename to/,
		async run(s) {
			s.user(TASK);
			await s.bash("git diff main", gitDiff("large", 14, 3), { intent: "Reviewing main: what changed around replica" });
			await s.bash("git diff main -- src", gitDiff("large", 14, 3));
		},
	},
	"diff-renames": {
		async run(s) {
			s.user(TASK);
			const diff = (part: string) => gitDiff(part, 12, 1, longDir(part));
			await s.bash("git diff -M main", diff("alpha"));
			const paths = [longDir("omega"), `${longDir("omega")}/${"nested-".repeat(30)}leaf`];
			const renames = paths.map((dir, i) => `diff --git a/${dir}/old-name/index.ts b/${dir}/new-name/index.ts\nsimilarity index 100%\nrename from ${dir}/old-name/index.ts\nrename to ${dir}/new-name/index.ts\ndiff --git a/img/${i}.png b/img/${i}.png\nindex 1a2b3c4..5d6e7f8 100644\nBinary files a/img/${i}.png and b/img/${i}.png differ`);
			await s.bash("git show --stat -M", `${renames.join("\n")}\n${gitDiff("tail", 12, 3)}`);
			await s.bash("git diff --binary", `diff --git a/logo.png b/logo.png\nnew file mode 100644\nindex 0000000..5d6e7f8\nGIT binary patch\nliteral 120\n${`z${"cmV;Z0001Q".repeat(4)}`}\nzabcde12345\n\nliteral 0\nHcmV?d00001\n\n${exactLog("after binary", 4_500)}`);
		},
	},
	"git-log": {
		async run(s) {
			s.user(TASK);
			await s.bash("git log -p -12", gitLog("patches", 22, "patch"), { intent: "Checking history: which commit touched the quota" });
			await s.bash("git log --stat -30", gitLog("stats", 34, "stat"));
			await s.bash("git log --stat -4", gitLog("stats", 34, "stat"));
		},
	},
	tables: {
		async run(s) {
			s.user(TASK);
			await s.bash("./bench --markdown", pipeTable("bench", 70, "## Latency by service"), { intent: "Checking latency: which region is slow" });
			await s.tool("query", { sql: "select 1" }, `# Report\n\n${pipeTable("first", 25, "## First half")}\n\nNothing else.\n\n${pipeTable("second", 30, "## Second half")}`);
		},
	},
	pictures: {
		async run(s) {
			s.user(TASK);
			await s.bash("./draw --grid", boxes(24, 5));
			await s.eval("print(board)", Array.from({ length: 140 }, (_, i) => Array.from({ length: 70 }, (_, k) => ((i * k) % 5 ? "." : "#")).join("")).join("\n"));
			await s.bash("./draw --flow", Array.from({ length: 70 }, (_, i) => `${"  ".repeat(i % 6)}┌──────┐ ${prose(new Rng(`flow ${i}`), 9)} ──▶ step ${i}`).join("\n"));
		},
	},
	"long-lines": {
		files: { "data/min.txt": `${"head line\n"}${prose(new Rng("min"), 3_200)}\ntail line\n` },
		async run(s) {
			s.user(TASK);
			await s.bash("cat bundle.map", `first\n${prose(new Rng("long line"), 260)}\nlast\n`);
			await s.bash("cat minified.txt", `first\n${prose(new Rng("very long line"), 3_100)}\nlast\n`);
			await s.read("data/min.txt");
			await s.bash("env", `${logLines("env", 12).join("\n")}\nPATH=${"/usr/local/bin:".repeat(140)}\n${logLines("env tail", 60).join("\n")}\nLS_COLORS=${"*.tar=01;31:".repeat(50)}`);
			await s.eval("print('x' * 20000)", "x".repeat(20_000));
		},
	},
	uniform: {
		async run(s) {
			s.user(TASK);
			await s.bash("./sync", batches(120, [71]));
			await s.bash("./push --again", batches(140, [20, 40, 41, 90, 120]).replaceAll("sync batch", "push batch"));
			await s.bash("./sync --full", `starting sync of 200 batches\n${batches(200, []).replaceAll("sync batch", "copy batch")}\nall done in 41 s`);
			await s.bash("./sync --mixed", Array.from({ length: 480 }, (_, i) => (i % 3 === 0 ? `row ${i} shipped` : i % 3 === 1 ? `row ${i} packed for ${i * 3}` : i % 120 === 119 ? `row ${i} ${["lost", "late", "torn", "wet"][Math.floor(i / 120)]}` : `row ${i} ok`)).join("\n"));
		},
	},
	"seen-twice": {
		files: { "src/small.ts": typescript("small-store", 4, [5, 9]) },
		async run(s) {
			s.user(TASK);
			const log = exactLog("status twice", 3_400);
			await s.bash("./status", log);
			await s.bash("./status --verbose", `${log}\nextra: lease expired\n${log.split("\n").slice(-5).join("\n")}`);
			await s.bash("./other", exactLog("other", 2_000));
			await s.bash("./status", log);
			const small = typescript("small-store", 4, [5, 9]);
			await s.read("src/small.ts");
			await s.read("src/small.ts");
			await s.read("src/small.ts", { content: small.replace("let total = 0;", "let total = 1;").replace(/return total;/g, "return total + 1;") });
		},
	},
	"seen-siblings": {
		async run(s) {
			s.user(TASK);
			const log = exactLog("siblings", 3_300);
			await s.batch([s.bashCall("./status a", log, { said: "Both hosts at once." }), s.bashCall("./status b", log), s.toolCall("lookup", { host: "c" }, log)]);
			await s.bash("./status d", log);
			s.prune();
			await s.bash("./status e", log);
			await s.bash("./status f", log, { sync: false });
		},
	},
	"seen-short": {
		async run(s) {
			s.user(`${TASK}\n\n${logLines("pasted", 9).join("\n")}`);
			await s.tool("lookup", { key: "pasted" }, [...logLines("pasted", 9), "state: open", ...logLines("fresh", 3)].join("\n"));
			await s.tool("lookup", { key: "fresh" }, logLines("fresh", 3).join("\n"));
			await s.bash(`cat > notes.txt <<'EOF'\n${logLines("heredoc", 14).join("\n")}\nEOF\ncat notes.txt`, logLines("heredoc", 14).join("\n"));
			await s.tool("edit", { input: `[src/a.ts#1A2B]\n${logLines("patch", 12).map(l => `+${l}`).join("\n")}` }, `[src/a.ts#9C8D]\n${logLines("patch", 12).join("\n")}\nupdated`);
			await s.tool("write", { path: "src/b.ts", content: logLines("written", 12).join("\n") }, `Wrote src/b.ts\n${logLines("written", 12).join("\n")}`);
		},
	},
	"seen-braces": {
		async run(s) {
			s.user(TASK);
			const block = (seed: string) => [...logLines(seed, 5), "}", ...logLines(`${seed} b`, 5), "if (x) {", ...logLines(`${seed} c`, 5)];
			await s.bash("./dump one", block("braces").join("\n"));
			await s.bash("./dump two", [...block("braces").map(l => (l === "}" ? "};" : l)), "new closing line"].join("\n"));
			await s.bash("./dump none", "nothing new");
			const old = block("braces");
			await s.bash("./dump three", [old[1], old[0], ...old.slice(2, 5), "status: changed", ...old.slice(6, 11), ...old.slice(12)].join("\n"));
		},
	},
	reask: {
		async run(s) {
			s.user(TASK);
			const lines = logLines("reask", 130);
			await s.bash("./events", lines.join("\n"));
			await s.bash("./events | head -70 | tail -40", lines.slice(30, 70).join("\n"));
			await s.bash("./events --all", lines.join("\n"));
			await s.tool("grep", { pattern: "cache" }, lines.filter(l => l.includes("cache")).join("\n"));
		},
	},
	"last-collapsed": {
		async run(s) {
			s.user(TASK);
			const log = exactLog("retry", 3_700);
			await s.bash("./probe", log);
			await s.bash("./probe", log);
			await s.bash("./probe", log);
			await s.bash("./probe", log);
			await s.tool("edit", { path: "src/a.ts", new_string: "const a = 1;" }, "[src/a.ts#77AA]\nconst a = 1;");
			await s.bash("./probe", log);
			await s.bash("./probe", log);
		},
	},
	"page-back": {
		async run(s) {
			s.user(TASK);
			const lines = logLines("paged", 110);
			await s.bash("./events", lines.join("\n"));
			await s.readText("local://1.log:20-60", lines.slice(19, 60).map((l, i) => `${20 + i}|${l}`).join("\n"));
			await s.bash("rg cache local://1.log", lines.filter(l => l.includes("cache")).join("\n"));
			await s.tool("grep", { pattern: "lease", path: "local://1.log" }, lines.join("\n"));
			await s.tool("lookup", { note: "see local://1.log" }, exactLog("not a page back", 4_400));
		},
	},
	"raw-limits": {
		files: {
			"a.txt": exactLog("raw a", 12_000),
			"b.txt": exactLog("raw b", 12_001),
			"src/c.py": python("raw", 15),
		},
		async run(s) {
			s.user(TASK);
			await s.read("a.txt:raw");
			await s.read("b.txt:raw");
			await s.read("src/c.py");
			await s.read("src/c.py:raw:40-90");
			await s.read("src/c.py:200-:raw");
		},
	},
	"raw-wide": {
		files: { "wide.txt": `${"w".repeat(13_000)}\n${logLines("wide", 40).join("\n")}\n${"v".repeat(12_500)}\nend\n` },
		async run(s) {
			s.user(TASK);
			await s.read("wide.txt:raw");
			await s.read("wide.txt:1:raw");
			await s.read("wide.txt:raw:2-", { before: "[note]\n", after: "\n\n[end of file]" });
			await s.readText("https://example.com/feed:raw", exactLog("feed", 12_600));
		},
	},
	"read-notices": {
		files: { "src/ledger.py": ledgerPy, "empty.txt": "", "log.txt": `${logLines("notices", 90).join("\n")}\n` },
		async run(s) {
			s.user(TASK);
			await s.read("log.txt", { before: "[log.txt#00FF]\n", after: "\n\n[12 more lines in file. Use log.txt:91- to continue]" });
			await s.read("log.txt:5-", { text: "5|elsewhere\n…\n9|other" });
			await s.read("empty.txt");
			await s.readText("https://example.com/page", `# Page\n\n${prose(new Rng("page"), 900).replace(/(.{70}\S*) /g, "$1\n")}`);
		},
	},
	"instruction-docs": {
		files: { "AGENTS.md": agentsMd },
		async run(s) {
			s.user(TASK);
			await s.read("AGENTS.md");
			await s.read("AGENTS.md");
			await s.readText("skill://release", markdown("release", 12));
			await s.readText("local://plan.md", markdown("plan", 5));
			await s.readText("local://plan.md", markdown("plan", 5));
		},
	},
	reports: {
		async run(s) {
			s.user(TASK);
			await s.tool("task", { agent: "scout", prompt: "Map the leases" }, exactLog("report", 11_900));
			await s.tool("task", { agent: "scout", prompt: "Map the quotas" }, `# Findings\n\n${markdown("findings", 34)}`);
			await s.bash("omp -p 'summarise the ledger'", exactLog("print mode", 8_000));
			await s.tool("wait", {}, exactLog("wait", 6_000));
		},
	},
	threads: {
		async run(s) {
			s.user(TASK);
			await s.readText("pr://42?comments=1", exactLog("thread", 7_000));
			await s.readText("pr://42/diff/3", exactLog("pr diff", 7_000));
			await s.tool("edit", { path: "a.ts", edits: [{ diff: "+x\n-y" }] }, exactLog("edit result", 5_000));
			await s.tool("ast_edit", { path: "src" }, exactLog("ast edit", 12_400));
		},
	},
	"exit-codes": {
		async run(s) {
			s.user(TASK);
			await s.bash("./deploy", exactLog("deploy", 6_000), { exitCode: 0 });
			await s.bash("./deploy --prod", exactLog("deploy prod", 6_000), { exitCode: 137 });
			await s.bash("./deploy --dry", exactLog("deploy dry", 1_000), { exitCode: 2 });
			await s.eval("deploy()", exactLog("deploy eval", 9_000), { exitCode: 1 });
			await s.bash("./tail", `${logLines("noise", 80).join("\n")}\n[exit code 3]\n\n`, { exitCode: 3 });
		},
	},
	blank: {
		async run(s) {
			s.user(TASK);
			await s.bash("true", "");
			await s.bash("echo", "\n");
			await s.bash("yes '   ' | head -900", "   \n".repeat(1_400));
			await s.tool("lookup", {}, "");
			await s.tool("lookup", {}, " \n\t\n".repeat(900));
			await s.eval("", `\n\n${logLines("spread", 60).join("\n\n\n")}\n\n`);
			await s.bash("printf '\\n%.0s' {1..5000}", "\n".repeat(5_000), { intent: "   " });
		},
	},
	crlf: {
		files: { "src/win.ts": storeTs.replaceAll("\n", "\r\n"), "docs/win.md": markdown("win", 12, 2).replaceAll("\n", "\r\n") },
		async run(s) {
			s.user(TASK);
			await s.bash("type log.txt", exactLog("crlf", 5_000).replaceAll("\n", "\r\n"));
			await s.read("src/win.ts");
			await s.bash("cat docs/win.md", markdown("win", 12, 2).replaceAll("\n", "\r\n"));
		},
	},
	"han-limits": {
		async run(s) {
			s.user("找出租约过期后账本总额漂移的原因。");
			for (const length of [3_899, 3_901]) {
				const r = new Rng(`han ${length}`);
				await s.bash(`./报告 ${length}`, exactly(length, () => hanLine(r), "。"), { intent: "检查租约: 哪些快照过期" });
			}
			const r = new Rng("han grep");
			await s.tool("grep", { pattern: "租约" }, exactly(2_601, () => `${r.int(1, 99)}:${hanLine(r)}`, "租"));
			await s.eval("print(rows)", exactly(7_801, () => hanLine(r), "户"));
			await s.bash("cat 长行.txt", `${han(r, 1_500)}\n${han(r, 400)}\n${han(r, 401)}\n${logLines("han tail", 5).join("\n")}`);
		},
	},
	"emoji-limits": {
		files: { "emoji.txt": emojiText(12_900) },
		async run(s) {
			s.user("Why does 🚀 fail? 𠮷 matters.");
			for (const length of [3_898, 3_900, 3_902]) {
				const r = new Rng(`emoji ${length}`);
				const lines = exactly(length - 40, () => emojiLine(r));
				await s.bash(`./emoji ${length}`, `${lines}${"🚀".repeat((length - lines.length) / 2)}`);
			}
			// Pairs over the cut at 280 units and the cap at 400: whole at one offset, split at the next.
			const row = (lead: string, count: number) => `${lead}${"🧪".repeat(count)}`;
			await s.bash("./wide-emoji", [row("", 199), row("", 200), row("a", 200), row("", 201), row("a", 700), row("ab", 700), row("abc", 700), ...logLines("emoji tail", 4)].join("\n"));
			await s.read("emoji.txt:raw");
		},
	},
	"emoji-output-limits": {
		async run(s) {
			s.user(TASK);
			for (const length of [2_598, 2_600, 2_602]) {
				const r = new Rng(`emoji grep ${length}`);
				await s.tool("grep", { pattern: `🚀 ${length}` }, `${exactly(length - 20, () => `${r.int(1, 99)}:${emojiLine(r)}`)}${"🚀".repeat(10)}`);
			}
			for (const length of [7_800, 7_802]) {
				const r = new Rng(`emoji eval ${length}`);
				await s.eval(`print(rows, ${length})`, `${exactly(length - 20, () => emojiLine(r))}${"𠮷".repeat(10)}`);
			}
		},
	},
	"emoji-report-limits": {
		async run(s) {
			s.user(TASK);
			// The size counts a newline after the last line too.
			for (const length of [11_998, 12_000]) {
				await s.tool("task", { agent: "scout", prompt: `Count to ${length}` }, `${emojiText(length - 20)}${"🚀".repeat(10)}`);
			}
		},
	},
	"emoji-raw-limits": {
		async run(s) {
			s.user(TASK);
			for (const length of [12_000, 12_002]) {
				await s.readText(`local://emoji-${length}.log:raw`, `${emojiText(length - 420)}\n${"𠮷🚀".repeat(104)}🚀.`);
			}
		},
	},
	"emoji-long-line": {
		async run(s) {
			s.user(TASK);
			// One line over 16,384 units: a cut falls inside a pair at one offset and between pairs at the next.
			await s.bash("./one-line even", "🧪".repeat(8_300));
			await s.bash("./one-line odd", `a${"🧪".repeat(8_300)}`);
			await s.bash("./one-line tail", `ab${"🐛".repeat(8_300)}\ndone in 4 s`);
		},
	},
	"unicode-shapes": {
		files: { "文档/说明.md": hanGuide(), "src/表.py": ledgerPy.replaceAll("ledger", "账本").replaceAll("lease", "🚀租约") },
		async run(s) {
			s.user("看看 文档/说明.md 里的租约");
			await s.read("文档/说明.md");
			await s.read("src/表.py", { intent: "读取表: 租约 limit" });
			await s.bash("./sync 中文", Array.from({ length: 360 }, (_, i) => (i === 80 ? "第 80 批：校验失败 🔥" : `第 ${i} 批：写入 ${i * 3} 行 ✅`)).join("\n"));
		},
	},
	gates: {
		async run(s) {
			s.user(TASK);
			// The cut saves too little: dropped.
			await s.bash("./barely", logLines("barely", 45).map((line, i) => `${line.slice(9, 24)} ${".".repeat(70)} ${i}`).join("\n"));
			// Capped: the preview is already as short as the cut.
			const spilled = exactLog("spilled", 14_000);
			await s.bash("./spill", spilled, { plain: `${spilled.slice(0, 1_500)}\n[Output truncated]`, artifact: "local://77.log" });
			// Held out: the agent keeps the plain text, the outcome is the would-be cut.
			await s.bash("./held", exactLog("held", 6_000), { holdout: true });
			await s.bash("./held", exactLog("held", 6_000));
			// A preview cut to its column cap: a short cut is applied though longer than it.
			const wide = Array.from({ length: 24 }, (_, i) => `${i} ${prose(new Rng(`wide ${i}`), 160)}`).join("\n");
			await s.bash("./wide", wide, { plain: wide.split("\n").map(l => l.slice(0, 60)).join("\n"), widthCut: true, artifact: "local://78.log" });
			await s.bash("./short", "ok", { plain: "ok\n[done]", holdout: true });
		},
	},
	artifacts: {
		hot: /quota/,
		async run(s) {
			s.user(TASK);
			const own = exactLog("own artifact", 15_000);
			await s.bash("./spill", `${own}\n`, { plain: `${own.slice(-6_000)}\n\n[Showing the last 6000 characters. Read local://31.log for full output]`, artifact: "local://31.log" });
			await s.bash("./table", aligned("spilled table", 260), { plain: aligned("spilled table", 260).slice(0, 9_000), artifact: "local://32.log" });
			await s.tool("fetch", { url: "https://example.com" }, exactLog("fetch", 9_000), { plain: exactLog("fetch", 9_000).slice(0, 5_000) });
		},
	},
	"two-inputs": {
		files: { "src/ledger.py": ledgerPy, "src/tiny.py": python("tiny", 3), "log.txt": exactLog("two inputs", 5_000) },
		async run(s) {
			s.user(TASK);
			await s.readList(["src/ledger.py", "src/tiny.py:1-20"], { intent: "Reading both: the limit" });
			await s.readList(["log.txt", "log.txt"]);
			await s.readList(["src/ledger.py:50-90", "src/ledger.py:raw:100-120"]);
			await s.readList(["log.txt", "src/tiny.py"], { holdout: true });
		},
	},
	"score-free": {
		files: { "src/lease.rs": leaseRs, "docs/operations.md": guideMd },
		async run(s) {
			s.user(`${TASK} See ${defined(leaseRs)[2]}.`);
			await s.read("src/lease.rs", { scoreFree: true });
			await s.read("docs/operations.md", { scoreFree: true });
			await s.bash("./events", exactLog("score free", 6_500), { scoreFree: true, intent: "Checking events: rotate pending" });
			await s.tool("grep", { pattern: "x" }, groupedMatches("score free grep", codeMatch, 4_000, 9), { scoreFree: true });
		},
	},
	unanswered: {
		files: { "docs/operations.md": guideMd },
		async run(s) {
			s.user(TASK);
			await s.bash("./events", exactLog("unanswered", 5_500), { unanswered: true });
			await s.read("docs/operations.md", { unanswered: true });
			await s.bash("git log --stat", gitLog("unanswered", 26, "stat"), { unanswered: true });
			await s.bash("./events --more", exactLog("answered", 5_500));
		},
	},
	"aligned-columns": {
		async run(s) {
			s.user(TASK);
			await s.bash("./leases", columns("plain", 190).join("\n"));
			await s.bash("./leases --padded", columns("padded", 190, "    ").join("\n"));
			// One value runs into the next column: the padding is collapsed instead.
			await s.bash("./leases --wide", columns("overflow", 190).map((l, i) => (i === 30 ? l.replace(/ {12}/, "-overflowing  ") : l)).join("\n"));
			await s.bash("./leases --han", columns("han columns", 190).map((l, i) => (i === 30 ? l.replace("eu-", "欧-") : l)).join("\n"));
			// An empty cell, and lines around the table.
			await s.bash("./leases --gaps", `${["id    ", "state", "rev", "region"].join(" ".repeat(11))}\n${columns("gaps", 190).map((l, i) => (i % 9 === 4 ? l.replace(/open|held|gone/, "    ") : l)).join("\n")}\n\n190 rows`);
			// Prose-like endings: not a table.
			await s.bash("./leases --sql", columns("sql", 90).map(l => `${l};`).join("\n"));
		},
	},
	reprs: {
		async run(s) {
			s.user(TASK);
			const rows = records("repr rows", 24);
			const long = logLines("repr noise", 42).join("\n");
			const dicts = rows.map(r => `{'id': ${r.id}, 'name': '${r.name}', 'note': 'a\\nb\\t${r.price} it\\'s', 'loss': nan, 'active': True}`);
			await s.eval("print(rows)", `result = [${dicts.join(", ")}]\n${long}`);
			await s.eval("print(pairs)", `[${rows.map(r => `(${r.id}, '${r.name}', None)`).join(", ")},]\n${long}`);
			// Reprs that are no plain literal, or no literal at all, stay as printed.
			const broken = [`{'when': datetime(2026, 1, 2), 'x': '${"y".repeat(300)}'}`, `{'a': 1 'b': '${"z".repeat(300)}'}`, `{'open: ${"w".repeat(310)}`];
			await s.eval("print(odd)", `${broken.join("\n")}\n${long}`);
			await s.bash("./export | head -60", prettyJson("nan rows", 30).split("\n").slice(0, 60).join("\n").replaceAll('"active": true', '"active": NaN'));
		},
	},
	"data-read-window": {
		files: { "data/big.json": prettyJson("big data", 190) },
		async run(s) {
			s.user(TASK);
			await s.read("data/big.json", { intent: "Reading big: rows of chen" });
		},
	},
	"read-flat": {
		files: { "src/flat.py": flatPy() },
		hot: /settle_expired|TABLE_3/,
		async run(s) {
			s.user(TASK);
			await s.read("src/flat.py", { intent: "Reading flat: where expired leases settle" });
			await s.read("src/flat.py:40-70");
			await s.read("src/flat.py:200-");
			await s.read("src/flat.py");
		},
	},
	"read-steady": {
		files: { "src/phases.py": steadyPy(36, 8), "src/giant.py": steadyPy(34, 2, 110) },
		hot: /def (?:phase_1\d_|settle_everything)/,
		async run(s) {
			s.user(TASK);
			await s.read("src/phases.py", { intent: "Reading phases: the second ten" });
			await s.read("src/giant.py");
		},
	},
	"recovery-plain": {
		files: { "src/ledger.py": ledgerPy, "src/c.go": go("gamma", 16) },
		async run(s) {
			s.user(TASK);
			await s.read("src/ledger.py");
			// Folded lines come back, but the agent is shown a preview that holds only some of them.
			const lines = range(ledgerPy, 60, 200).split("\n");
			await s.bash("sed -n '60,200p' src/ledger.py", lines.join("\n"), { plain: [...lines.slice(0, 40), "[…]", ...lines.slice(90)].join("\n") });
			await s.read("src/ledger.py:90-160");
			await s.read("src/gone.ts", { content: typescript("gone", 6) });
			// The file's text first appears inside a line, then as lines of its own.
			const c = go("gamma", 16);
			await s.bash("printf '$ '; cat src/c.go src/c.go", `$ ${c}${c}`);
			await s.readText("media/clip.mp4:0", exactLog("frames", 2_900));
		},
	},
	"uniform-news": {
		async run(s) {
			s.user(TASK);
			const news = (i: number) => `${prose(new Rng(`news ${i}`), 26)}`;
			await s.bash("./tick", Array.from({ length: 640 }, (_, i) => (i % 22 === 7 ? news(i) : `poll ${i} answered by queue worker`)).join("\n"));
		},
	},
	"uniform-wide": {
		async run(s) {
			s.user(TASK);
			// A shape cut at 200 units, inside a pair at one offset and between pairs at the next.
			for (const lead of ["", "a"]) {
				await s.bash(`./probe ${lead}`, Array.from({ length: 56 }, (_, i) => (i === 40 ? `lost ${"🐛".repeat(60)}` : `${lead}probe ${i} of replica lease quorum ${"🧪".repeat(90)}`)).join("\n"));
			}
		},
	},
	"hot-cluster": {
		hot: /replica lease expired/,
		async run(s) {
			s.user(TASK);
			const line = (i: number) => `${logLines(`cluster ${i}`, 1)[0]} ${prose(new Rng(`cluster ${i}`), 26)}`.slice(0, 240);
			// The peaks sit side by side, so the grown window can hold them all.
			await s.bash("./replay", Array.from({ length: 160 }, (_, i) => (i >= 70 && i < 79 ? `${i} replica lease expired ${line(i)}`.slice(0, 240) : line(i))).join("\n"));
			await s.bash("git diff --binary HEAD~2", `diff --git a/a.bin b/a.bin\nindex 1a2b3c4..5d6e7f8 100644\nGIT binary patch\nliteral 120\nzabcde12345\nnot base85 at all\n\n${exactLog("not a patch", 12_500)}`);
		},
	},
	passages: {
		hot: /lease .*expired|worker\[7\]/,
		async run(s) {
			s.user(TASK);
			// Wide peaks in a long preview: the window may grow to cover them.
			const lines = logLines("passages", 420);
			for (const at of [60, 61, 150, 233, 340]) lines[at] = `${lines[at]} lease ${at} expired ${prose(new Rng(`peak ${at}`), 40)}`;
			await s.bash("./trace", lines.join("\n"), { said: "Now the trace." });
			// Many cheap peaks: passages are traded in, not added.
			const many = logLines("exchange", 200).map((l, i) => (i % 9 === 4 ? `${l} lease ${i} expired` : l));
			await s.bash("./trace --short", many.join("\n"));
			await s.bash("./trace --rules", many.flatMap((l, i) => (i % 6 ? [l.replace("expired", "gone")] : [l, "---", "", "```", "{", `lease ${i} expired`, "}"])).join("\n"));
		},
	},
	"long-context": {
		async run(s) {
			s.user(`${prose(new Rng("long task"), 450)} 🚀`);
			for (let i = 0; i < 4; i++) await s.bash(`echo step-${i} ${i === 2 ? "y".repeat(2_100) : ""}`, `step-${i}`);
			await s.bash("./events", exactLog("long context", 5_000), { said: prose(new Rng("long said"), 420), intent: `Checking events: ${prose(new Rng("long intent"), 380)}` });
		},
	},
};
