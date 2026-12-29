import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import * as path from "node:path";
import vm from "node:vm";

const events = [];
const fakeChild = (_binary, args, options) => {
  events.push([args, JSON.parse(options.input)]);
  return { status: 0, stderr: "", stdout: '{"v":1,"block":false,"model_text":"advisory","user_text":"notice"}' };
};
const subprocess = new vm.SyntheticModule(["spawnSync"], function bindChild() {
  this.setExport("spawnSync", fakeChild);
});
const paths = new vm.SyntheticModule(["resolve"], function bindPath() {
  this.setExport("resolve", path.resolve);
});
const imports = new Map([["node:child_process", subprocess], ["node:path", paths]]);
const context = { cwd: process.cwd(), sessionManager: { getSessionId: () => "test" } };

async function loadTemplate(file) {
  const source = readFileSync("src/plugins/" + file, "utf8");
  const code = stripTypeScriptTypes(source);
  const module = new vm.SourceTextModule(code);
  await module.link((specifier) => imports.get(specifier));
  await module.evaluate();
  return module.namespace;
}

const pi = await loadTemplate("pi/extension.ts");
const piEvents = new Map();
const ui = [];
pi.default({ on: (name, handler) => piEvents.set(name, handler) });

await piEvents.get("session_start")({ reason: "reload" }, context);

assert.deepEqual(events, []);

await piEvents.get("session_start")({ reason: "resume" }, context);

assert.deepEqual(events[0], [["hook", "pi"], { v: 1, cwd: process.cwd(), session_id: "test", event: "start", source: "resume" }]);

const output = await piEvents.get("tool_result")(
  { toolName: "read", input: { path: "SKILL.md", offset: 0 }, content: [] },
  { ...context, hasUI: true, ui: { notify: (text) => ui.push(text) } },
);

assert.deepEqual(output.content, [{ type: "text", text: "advisory" }]);
assert.deepEqual(ui, ["notice"]);

const opencode = await loadTemplate("opencode/plugin.ts");
const v1 = await opencode.SkillIssuePlugin({ directory: process.cwd() });
const result = { output: "native" };

await v1["tool.execute.after"]({ tool: "write", sessionID: "test", args: { filePath: "a.txt" } }, result);

assert.equal(result.output, "native\n\nadvisory");

const openclaw = await loadTemplate("openclaw/plugin.js");
const middleware = [];
openclaw.default.register({
  logger: { warn: (notice) => ui.push(notice) },
  on() { return undefined; },
  registerAgentToolResultMiddleware: (handler, options) => middleware.push([handler, options]),
});

const [observe, options] = middleware[0];
const wrapped = await observe(
  { toolName: "read", args: { path: "a.txt" }, result: { content: [] } },
  { sessionKey: "test", workspaceDir: process.cwd() },
);

assert.deepEqual(options.runtimes, ["openclaw"]);
assert.deepEqual(wrapped.result.content, [{ type: "text", text: "advisory" }]);
assert.deepEqual(ui, ["notice", "notice"]);
