import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import * as path from "node:path";
import { test } from "node:test";
import vm from "node:vm";

function defaultReply() {
  return { v: 1, block: false, model_text: "advisory", user_text: "notice" };
}

async function loadTemplate(file, responder = defaultReply) {
  const events = [];
  const fakeChild = (_binary, args, options) => {
    const payload = JSON.parse(options.input);
    events.push([args, payload]);
    return { status: 0, stderr: "", stdout: JSON.stringify(responder(payload)) };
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

async function piFixture(hasUI = true) {
  const { template, events } = await loadTemplate("pi/extension.ts");
  const handlers = new Map();
  const notices = [];
  const context = {
    cwd: process.cwd(),
    sessionManager: { getSessionId: () => "test" },
    hasUI,
    ui: { notify: (text) => notices.push(text) },
  };
  template.default({ on: (name, handler) => handlers.set(name, handler) });
  return { handlers, context, events, notices };
}

async function captureStreams(action) {
  const stdout = [];
  const stderr = [];
  const warnings = [];
  const origOut = process.stdout.write;
  const origErr = process.stderr.write;
  const origWarn = console.warn;
  process.stdout.write = (chunk) => { stdout.push(String(chunk)); return true; };
  process.stderr.write = (chunk) => { stderr.push(String(chunk)); return true; };
  console.warn = (...args) => { warnings.push(args.join(" ")); };
  try {
    const result = await action();
    return { result, stdout, stderr, warnings };
  } finally {
    process.stdout.write = origOut;
    process.stderr.write = origErr;
    console.warn = origWarn;
  }
}

function validateOpenCodeServerExport(mod) {
  const exported = mod.default;
  const isRecord = typeof exported === "object" && exported !== null && !Array.isArray(exported);
  assert.equal(isRecord, true);
  assert.equal(exported.id, "skill-issue");
  assert.equal(typeof exported.server, "function");
  return exported;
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

test("Pi forwards session start and compact policy into before_agent_start", async () => {
  // Arrange
  const { handlers, context, notices } = await piFixture(true);

  // Act
  const captured = await captureStreams(async () => {
    await handlers.get("session_start")({ reason: "startup" }, context);
    const first = await handlers.get("before_agent_start")({ systemPrompt: "base" }, context);
    const dedup = await handlers.get("before_agent_start")(first, context);
    await handlers.get("session_compact")({}, context);
    const afterCompact = await handlers.get("before_agent_start")({ systemPrompt: "" }, context);
    return { first, dedup, afterCompact };
  });

  // Assert
  assert.deepEqual(captured.result.first, { systemPrompt: "base\n\nadvisory" });
  assert.equal(captured.result.dedup, undefined);
  assert.deepEqual(captured.result.afterCompact, { systemPrompt: "advisory" });
  assert.deepEqual(notices, ["notice", "notice"]);
  assert.deepEqual(captured.stdout, []);
  assert.deepEqual(captured.stderr, []);
});

test("Pi routes user_text to stderr without stdout contamination when hasUI is false", async () => {
  // Arrange
  const { handlers, context, notices } = await piFixture(false);

  // Act
  const captured = await captureStreams(async () => {
    await handlers.get("session_start")({ reason: "startup" }, context);
    return handlers.get("before_agent_start")({ systemPrompt: "base" }, context);
  });

  // Assert
  assert.deepEqual(captured.result, { systemPrompt: "base\n\nadvisory" });
  assert.deepEqual(notices, []);
  assert.deepEqual(captured.stderr, ["skill-issue: notice\n"]);
  assert.deepEqual(captured.stdout, []);
});

test("OpenCode default export passes 1.19.6 server loader validation and appends tool output", async () => {
  // Arrange
  const { template } = await loadTemplate("opencode/plugin.ts");
  const exported = validateOpenCodeServerExport(template);
  const plugin = await exported.server({ directory: process.cwd() });
  const input = { tool: "write", sessionID: "test", args: { filePath: "a.txt" } };
  const result = { output: "native" };

  // Act
  await plugin["tool.execute.after"](input, result);

  // Assert
  assert.equal(result.output, "native\n\nadvisory");
});

test("OpenCode resolves cold resume and post-compact policy before inference without any tool call", async () => {
  // Arrange
  const replies = {
    start: { v: 1, block: false, model_text: "resume-policy", user_text: "resume-notice" },
    compact: { v: 1, block: false, model_text: "compact-policy", user_text: "compact-notice" },
  };
  const { template, events } = await loadTemplate("opencode/plugin.ts", (payload) => replies[payload.event]);
  const exported = validateOpenCodeServerExport(template);
  const plugin = await exported.server({ directory: process.cwd() });
  const coldSystem = { system: ["base"] };
  const compactSystem = { system: ["base"] };

  // Act
  const captured = await captureStreams(async () => {
    await plugin["experimental.chat.system.transform"]({ sessionID: "cold-1" }, coldSystem);
    await plugin.event({ event: { type: "session.compacted", properties: { info: { id: "cold-1" } } } });
    await plugin["experimental.chat.system.transform"]({ sessionID: "cold-1" }, compactSystem);
  });

  // Assert
  assert.deepEqual(coldSystem.system, ["base", "resume-policy"]);
  assert.deepEqual(compactSystem.system, ["base", "compact-policy"]);
  assert.deepEqual(events.map(([, payload]) => [payload.event, payload.source, payload.session_id]), [
    ["start", "resume", "cold-1"],
    ["compact", undefined, "cold-1"],
  ]);
  assert.deepEqual(captured.warnings, [
    "skill-issue opencode: resume-notice",
    "skill-issue opencode: compact-notice",
  ]);
  assert.deepEqual(captured.stdout, []);
});

test("OpenClaw forwards session start policy into before_prompt_build and clears on end", async () => {
  // Arrange
  const { template } = await loadTemplate("openclaw/plugin.js");
  const hooks = new Map();
  const notices = [];
  template.default.register({
    logger: { warn: (notice) => notices.push(notice) },
    on: (name, handler) => hooks.set(name, handler),
    registerAgentToolResultMiddleware() { return undefined; },
  });
  const ctx = { sessionKey: "claw-1", workspaceDir: process.cwd() };

  // Act
  hooks.get("session_start")({}, ctx);
  const injected = hooks.get("before_prompt_build")({}, ctx);
  hooks.get("session_end")({}, ctx);
  const cleared = hooks.get("before_prompt_build")({}, ctx);

  // Assert
  assert.deepEqual(injected, { appendSystemContext: "advisory" });
  assert.equal(cleared, undefined);
  assert.deepEqual(notices, ["notice"]);
});

test("OpenClaw subscribes to after_compaction and refreshes before_prompt_build with compact reply", async () => {
  // Arrange
  const replies = {
    start: { v: 1, block: false, model_text: "start-policy" },
    compact: { v: 1, block: false, model_text: "compact-policy", user_text: "compact-notice" },
  };
  const { template, events } = await loadTemplate("openclaw/plugin.js", (payload) => replies[payload.event]);
  const hooks = new Map();
  const notices = [];
  template.default.register({
    logger: { warn: (notice) => notices.push(notice) },
    on: (name, handler) => hooks.set(name, handler),
    registerAgentToolResultMiddleware() { return undefined; },
  });
  const ctx = { sessionKey: "claw-cold", workspaceDir: process.cwd() };

  // Act
  hooks.get("after_compaction")({}, ctx);
  const refreshed = hooks.get("before_prompt_build")({}, ctx);

  // Assert
  assert.equal(hooks.has("after_compaction"), true);
  assert.equal(hooks.has("session_compact"), false);
  assert.deepEqual(events.map(([, payload]) => [payload.event, payload.session_id]), [
    ["compact", "claw-cold"],
  ]);
  assert.deepEqual(refreshed, { appendSystemContext: "compact-policy" });
  assert.deepEqual(notices, ["compact-notice"]);
});

test("OpenClaw evicts oldest policy past 128, recovers evicted active session, and respects session_end", async () => {
  // Arrange
  const { template, events } = await loadTemplate("openclaw/plugin.js", (payload) => ({
    v: 1,
    block: false,
    model_text: "policy:" + payload.session_id + ":" + (payload.source ?? payload.event),
  }));
  const hooks = new Map();
  template.default.register({
    logger: { warn() { return undefined; } },
    on: (name, handler) => hooks.set(name, handler),
    registerAgentToolResultMiddleware() { return undefined; },
  });
  const startHook = hooks.get("session_start");
  const promptHook = hooks.get("before_prompt_build");
  const endHook = hooks.get("session_end");
  const ctxFor = (id) => ({ sessionKey: id, workspaceDir: process.cwd() });

  // Act
  Array.from({ length: 129 }, (_, idx) => startHook({}, ctxFor("s-" + (idx + 1))));
  const newestCached = promptHook({}, ctxFor("s-129"));
  const evictedRecovered = promptHook({}, ctxFor("s-1"));
  const recoveredCached = promptHook({}, ctxFor("s-1"));
  endHook({}, ctxFor("s-1"));
  const afterEnd = promptHook({}, ctxFor("s-1"));

  // Assert
  assert.deepEqual(newestCached, { appendSystemContext: "policy:s-129:start" });
  assert.deepEqual(evictedRecovered, { appendSystemContext: "policy:s-1:resume" });
  assert.deepEqual(recoveredCached, { appendSystemContext: "policy:s-1:resume" });
  assert.equal(afterEnd, undefined);
  assert.equal(events.length, 130);
  assert.deepEqual(events[129][1], {
    v: 1,
    cwd: process.cwd(),
    event: "start",
    source: "resume",
    session_id: "s-1",
  });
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
