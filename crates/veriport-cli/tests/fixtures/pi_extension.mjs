// Checks pi/loops.ts, pi/models.ts and pi/invocation.ts without pi. Run by tests/pi_extension.rs: node pi_extension.mjs <pi directory>
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import path from "node:path";

const load = (name) => import(pathToFileURL(path.join(process.argv[2], name)).href);
const { LoopCheck, STOPPED } = await load("loops.ts");
const { modelEntry, parseModels } = await load("models.ts");
const { piInvocation } = await load("invocation.ts");

const run = (check, command) => check.next("bash", { command }).kind;

// Two commands taking turns: refused after eight calls, stopped when it goes on regardless.
let check = new LoopCheck();
const seen = Array.from({ length: 14 }, (_, i) => run(check, i % 2 ? "b" : "a"));
assert.deepEqual(seen, [...Array(7).fill("ok"), ...Array(6).fill("warn"), "stop"]);
check = new LoopCheck();
for (let i = 0; i < 13; i++) run(check, "a");
assert.ok(check.next("bash", { command: "a" }).reason.startsWith(STOPPED));

// Three commands taking turns.
check = new LoopCheck();
assert.equal(Array.from({ length: 12 }, (_, i) => run(check, "abc"[i % 3])).at(-1), "warn");

// Edit, build, test is work, however often it goes round.
check = new LoopCheck();
for (let i = 0; i < 100; i++) {
	assert.equal(check.next("edit", { path: "src/main.rs", edits: [i] }).kind, "ok");
	assert.equal(run(check, "cargo build"), "ok");
	assert.equal(run(check, "cargo test"), "ok");
}

// After something different the refused command may run again.
check = new LoopCheck();
for (let i = 0; i < 7; i++) run(check, "cargo test");
assert.equal(run(check, "cargo test"), "warn");
assert.equal(check.next("write", { path: "src/a.rs", content: "" }).kind, "ok");
assert.equal(run(check, "cargo test"), "ok");

// One different call between loops does not hide them for ever.
check = new LoopCheck();
let calls = 0;
let kind = "ok";
while (kind !== "stop" && calls < 100) kind = run(check, ++calls % 9 ? "a" : `other ${calls}`);
assert.equal(kind, "stop");

// How veriport says a model runs reaches pi.
const [kimi, plain, none, off] = parseModels(
	'[{"id":"k","reasoning":true,"levels":["low","high","max"],"thinking":"high","context":1048576,"output":64000},"p",{"id":"n","reasoning":true,"levels":["high","none"],"thinking":"off"},{"id":"o","reasoning":false,"levels":["high"],"thinking":"off"}]',
).map(modelEntry);
assert.equal(kimi.reasoning, true);
assert.deepEqual(kimi.thinkingLevelMap, { minimal: null, low: "low", medium: null, high: "high", xhigh: null, max: "max", off: null });
assert.deepEqual(kimi.compat, { forceAdaptiveThinking: true });
assert.deepEqual([kimi.contextWindow, kimi.maxTokens], [1048576, 64000]);
assert.deepEqual([plain.reasoning, plain.contextWindow, plain.maxTokens, plain.thinkingLevelMap], [false, 200000, 16384, undefined]);
assert.equal("off" in none.thinkingLevelMap, false);
assert.deepEqual([off.reasoning, off.thinkingLevelMap], [false, undefined]);
// Thinking without named levels: pi's token budgets apply.
assert.equal(modelEntry({ id: "b", reasoning: true, levels: [], thinking: "medium" }).thinkingLevelMap, undefined);
assert.deepEqual(parseModels("not json"), []);

// A role agent is started with the same pi. The entry embedded in a standalone pi exists only inside it and is never passed on.
const again = (script, program) => piInvocation(["-p", "x"], script, program, () => true);
for (const [script, program] of [
	["/$bunfs/root/pi", "/opt/pi/pi"],
	["B:/~BUN/root/pi.exe", "C:\\Users\\a\\.local\\bin\\pi.exe"],
	["B:\\~BUN\\root\\pi.exe", "C:\\Users\\a\\.local\\bin\\pi.exe"],
]) {
	assert.deepEqual(again(script, program), { command: program, args: ["-p", "x"] });
}
assert.deepEqual(again("/lib/pi/cli.js", "/usr/bin/node"), { command: "/usr/bin/node", args: ["/lib/pi/cli.js", "-p", "x"] });
assert.deepEqual(again("", "C:\\nodejs\\node.exe"), { command: "pi", args: ["-p", "x"] });
console.log("ok");
