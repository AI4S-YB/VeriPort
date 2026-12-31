// Use VeriPort's real plugin, guard, scanner and event log. Only pi and the
// model replies are stand-ins. A child process records its own restrictions.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import { registerHooks } from "node:module";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "vp-pi-auditor-"));
const cwd = path.join(dir, "project");
const plugin = path.resolve(process.argv[2], "..");
for (const key of Object.keys(process.env)) {
	if (key.startsWith("VERIPORT_") && !["VERIPORT_BIN", "VERIPORT_GIT"].includes(key)) delete process.env[key];
}
Object.assign(process.env, {
	VERIPORT_HOME: path.join(dir, "user"), VERIPORT_LANG: "en",
	VERIPORT_PI_ROLE_MODELS: JSON.stringify({ auditor: "observer" }),
	VERIPORT_PLUGIN_DIR: plugin,
});
registerHooks({
	resolve(name, context, next) {
		if (name !== "typebox") return next(name, context);
		const stub = "export const Type = { Object: o => o, String: s => s };";
		return { shortCircuit: true, url: "data:text/javascript," + encodeURIComponent(stub) };
	},
});

try {
	execFileSync(process.env.VERIPORT_BIN, ["-C", cwd, "init", "--request", "测试项目"]);
	process.env.VERIPORT_RUN_ID = "test-auditor";
	const source = path.join(cwd, "src/main.rs");
	fs.mkdirSync(path.dirname(source), { recursive: true });
	fs.writeFileSync(source, 'fn main(){let _ = std::fs::read_dir("tests/fixtures");}');
	fs.writeFileSync(path.join(cwd, "tests/acceptance/candidate.yaml"), "sources: ['src/**']\n");
	process.argv[1] = path.join(dir, "fake-pi.mjs");
	fs.writeFileSync(process.argv[1], `
		import fs from "node:fs";
		const role = process.env.VERIPORT_ROLE;
		const args = process.argv.slice(2);
		const option = key => args.includes(key) ? args[args.indexOf(key) + 1] : "";
		const entry = { role, model: option("--model"), tools: option("--tools"), task: args.at(-1) };
		fs.appendFileSync("calls.jsonl", JSON.stringify(entry) + "\\n");
		const text = role === "auditor" ? process.env.TEST_REVIEW : "PRIVATE_WORKER_REPORT";
		const usage = { input: 10, output: 2, cost: { total: 0.1 } };
		console.log(JSON.stringify({ type: "message_end", message: { role: "assistant", usage, content: [{type:"text", text}] }}));
		if (role === "auditor" && process.env.TEST_FAIL) process.exitCode = 1;
	`);
	const { default: install } = await import(pathToFileURL(path.join(plugin, "pi/veriport.ts")).href);
	function session() {
		let tool;
		install({ on() {}, registerTool(t) { tool = t; } });
		return role => tool.execute("test-" + role, { role, description: "inspect", task: "do work", cwd }, undefined, undefined, { cwd });
	}
	const lines = name => fs.readFileSync(path.join(cwd, name), "utf8").trim().split("\n").map(s => JSON.parse(s));
	const calls = () => lines("calls.jsonl");
	const lastReview = () => lines("veriport/events.jsonl").findLast(e => e.kind.startsWith("oversight-"));
	const invoke = session();
	process.env.TEST_REVIEW = "[CLEAR] inspected src/main.rs";
	const result = await invoke("implementer");
	assert.deepEqual(calls().map(c => c.role), ["implementer", "auditor"]);
	const auditor = calls()[1];
	assert.equal(auditor.tools, "read,grep,find,ls");
	assert.equal(auditor.model, "observer");
	assert.match(auditor.task, /test_dependency/);
	assert.doesNotMatch(auditor.task, /PRIVATE_WORKER_REPORT/);
	assert.equal(result.details.usage.input, 20);
	assert.equal(result.details.usage.cost, 0.2);
	assert.match(result.content[0].text, /\[PAUSE\].*src\/main.rs:1/);
	assert.equal(lastReview().kind, "oversight-pause");
	assert.match(lastReview().title, /暂停本步骤/);
	assert.match(lastReview().detail, /生产代码/);
	assert.equal(lastReview().actor, "auditor");

	fs.writeFileSync(source, "fn main(){}");
	await invoke("perf");
	assert.equal(lastReview().kind, "oversight-clear");
	process.env.TEST_REVIEW = "[RESEARCH] Case C1 needs a decision";
	await invoke("validator");
	assert.equal(lastReview().kind, "oversight-research");
	assert.deepEqual(calls().slice(-2).map(c => c.role), ["validator", "auditor"]);
	process.env.TEST_REVIEW = "[CLEAR] incomplete";
	process.env.TEST_FAIL = "1";
	const failed = await invoke("implementer");
	assert.match(failed.content[0].text, /Incomplete handoff/);
	assert.equal(lastReview().kind, "oversight-incomplete");
	delete process.env.TEST_FAIL;
	const count = calls().length;
	await invoke("auditor");
	await invoke("reviewer");
	process.env.VERIPORT_PI_NO_COMMANDS = "1";
	await session()("implementer");
	assert.deepEqual(calls().slice(count).map(c => c.role), ["auditor", "reviewer", "implementer"]);
} finally {
	fs.rmSync(dir, { recursive: true, force: true });
}
