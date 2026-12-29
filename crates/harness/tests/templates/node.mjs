import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import * as path from "node:path";
import { test } from "node:test";
import vm from "node:vm";

async function loadTemplate(file) {
  const events = [];
  const fakeChild = (_binary, args, options) => {
    events.push([args, JSON.parse(options.input)]);
    return {
      status: 0,
      stderr: "",
      stdout: '{"v":1,"block":false,"model_text":"advisory","user_text":"notice"}',
    };
  };
  const subprocess = new vm.SyntheticModule(["spawnSync"], function bindChild() {
    this.setExport("spawnSync", fakeChild);
  });
  const paths = new vm.SyntheticModule(["resolve"], function bindPath() {
    this.setExport("resolve", path.resolve);
  });
  const imports = new Map([["node:child_process", subprocess], ["node:path", paths]]);
  const source = readFileSync("src/plugins/" + file, "utf8");
  const code = stripTypeScriptTypes(source);
  const module = new vm.SourceTextModule(code);
  await module.link((specifier) => imports.get(specifier));
  await module.evaluate();
  return { template: module.namespace, events };
}

async function piFixture() {
  const { template, events } = await loadTemplate("pi/extension.ts");
  const handlers = new Map();
  const notices = [];
  const context = {
    cwd: process.cwd(),
    sessionManager: { getSessionId: () => "test" },
    hasUI: true,
    ui: { notify: (text) => notices.push(text) },
  };
  template.default({ on: (name, handler) => handlers.set(name, handler) });
  return { handlers, context, events, notices };
}

test("Pi skips the hook on reload", async () => {
  // Arrange
  const { handlers, context, events } = await piFixture();

  // Act
  await handlers.get("session_start")({ reason: "reload" }, context);

  // Assert
  assert.deepEqual(events, []);
});

test("Pi forwards the resume reason to the start hook", async () => {
  // Arrange
  const { handlers, context, events } = await piFixture();

  // Act
  await handlers.get("session_start")({ reason: "resume" }, context);

  // Assert
  assert.deepEqual(events, [[
    ["hook", "pi"],
    { v: 1, cwd: context.cwd, session_id: "test", event: "start", source: "resume" },
  ]]);
});

test("Pi routes the advisory and user notice to separate channels", async () => {
  // Arrange
  const { handlers, context, notices } = await piFixture();
  const input = { toolName: "read", input: { path: "SKILL.md", offset: 0 }, content: [] };

  // Act
  const output = await handlers.get("tool_result")(input, context);

  // Assert
  assert.deepEqual(output.content, [{ type: "text", text: "advisory" }]);
  assert.deepEqual(notices, ["notice"]);
});

test("OpenCode appends the advisory to its existing tool output", async () => {
  // Arrange
  const { template } = await loadTemplate("opencode/plugin.ts");
  const plugin = await template.SkillIssuePlugin({ directory: process.cwd() });
  const input = { tool: "write", sessionID: "test", args: { filePath: "a.txt" } };
  const result = { output: "native" };

  // Act
  await plugin["tool.execute.after"](input, result);

  // Assert
  assert.equal(result.output, "native\n\nadvisory");
});

test("OpenClaw middleware separates model text from user notices", async () => {
  // Arrange
  const { template } = await loadTemplate("openclaw/plugin.js");
  const middleware = [];
  const notices = [];
  template.default.register({
    logger: { warn: (notice) => notices.push(notice) },
    on() { return undefined; },
    registerAgentToolResultMiddleware: (handler, options) => middleware.push([handler, options]),
  });
  const [[observe, options]] = middleware;
  const input = { toolName: "read", args: { path: "a.txt" }, result: { content: [] } };
  const context = { sessionKey: "test", workspaceDir: process.cwd() };

  // Act
  const wrapped = await observe(input, context);

  // Assert
  assert.deepEqual(options.runtimes, ["openclaw"]);
  assert.deepEqual(wrapped.result.content, [{ type: "text", text: "advisory" }]);
  assert.deepEqual(notices, ["notice"]);
});
