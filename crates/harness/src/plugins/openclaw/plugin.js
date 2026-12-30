import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

const shell = ["bash", "exec", "terminal", "shell", "exec_command"];
const otherTools = ["read", "read_file", "write", "edit"];

function callHook(cwd, payload, warn) {
  try {
    const reply = spawnSync(process.env.SKILL_ISSUE_BIN || "skill-issue", ["hook", "openclaw"], {
      input: JSON.stringify({ v: 1, cwd, ...payload }),
      encoding: "utf8",
      timeout: 2500,
      killSignal: "SIGKILL",
      maxBuffer: 262144,
    });
    if (reply.error || reply.status !== 0) {
      warn("skill-issue OpenClaw hook failed or timed out");
      return;
    }
    if (reply.stderr.trim()) warn(reply.stderr.trim());
    const frame = JSON.parse(reply.stdout);
    if (frame?.v !== 1 || frame.block !== false) {
      warn("skill-issue OpenClaw hook returned an invalid advisory frame");
      return;
    }
    return frame;
  } catch {
    warn("skill-issue OpenClaw hook exchange failed");
    return;
  }
}

function toolPayload(name, args, cwd) {
  if (shell.includes(name)) return shellPayload(args, cwd);
  const path = args.path ?? args.file_path;
  if (typeof path !== "string") return;
  const reading = name === "read" || name === "read_file";
  const hasRange = ["offset", "limit", "start_line", "end_line"].some((key) => args[key] != null);
  return { event: reading ? "read" : "edit", files: [path], ranged_or_partial: reading && hasRange };
}

function shellPayload(args, cwd) {
  const command = args.command ?? args.cmd;
  if (typeof command !== "string") return;
  const dir = typeof args.workdir === "string" ? resolve(cwd, args.workdir) : cwd;
  return { event: "shell", cwd: dir, command };
}

function identity(ctx) {
  const session = ctx?.sessionKey ?? ctx?.sessionId;
  const parent = ctx?.parentSessionKey ?? ctx?.parentSessionId;
  return { session_id: parent ?? session, child_id: parent ? session : undefined, is_subagent: ctx?.isSubagent };
}

function policyKey(info) {
  const id = identity(info);
  if (!id.session_id) return;
  return id.child_id ? id.session_id + "\0" + id.child_id : id.session_id;
}

function appendAdvisory(result, reply, warn) {
  if (typeof reply?.user_text === "string") warn(reply.user_text);
  if (typeof reply?.model_text === "string" && Array.isArray(result?.content)) {
    return { result: { ...result, content: [...result.content, { type: "text", text: reply.model_text }] } };
  }
}

function evictOldest(collection) {
  if (collection.size < 128) return;
  const oldest = collection.keys().next().value;
  if (oldest !== undefined) collection.delete(oldest);
}

function recordPolicy(policies, key, text) {
  if (!key || !text) return;
  policies.delete(key);
  evictOldest(policies);
  policies.set(key, text);
}

function markEnded(ended, key) {
  if (!key) return;
  ended.delete(key);
  evictOldest(ended);
  ended.add(key);
}

function applyLifecycleReply(event, key, reply, policies, warn) {
  if (typeof reply?.user_text === "string") warn(reply.user_text);
  const policyEvent = event === "start" || event === "compact";
  if (policyEvent && typeof reply?.model_text === "string") {
    recordPolicy(policies, key, reply.model_text);
  }
}

function resolvePromptPolicy(policies, ended, ctx, warn) {
  const key = policyKey(ctx);
  if (!key || ended.has(key)) return;
  const cached = policies.get(key);
  if (cached) {
    recordPolicy(policies, key, cached);
    return { appendSystemContext: cached };
  }
  const cwd = ctx?.workspaceDir ?? ctx?.cwd ?? process.cwd();
  const reply = callHook(cwd, { event: "start", source: "resume", ...identity(ctx) }, warn);
  applyLifecycleReply("start", key, reply, policies, warn);
  const recovered = policies.get(key);
  if (recovered) return { appendSystemContext: recovered };
}

function resetLifecycleCache(event, key, policies, ended) {
  if (!key) return;
  if (event === "start" || event === "compact") ended.delete(key);
  if (event === "compact") policies.delete(key);
}

export default {
  id: "skill-issue",
  name: "skill-issue",
  register(api) {
    const warn = (text) => api.logger.warn(text);
    const policies = new Map();
    const ended = new Set();
    const lifecycle = (event) => (info, ctx) => {
      const merged = { ...info, ...ctx };
      const cwd = ctx?.workspaceDir ?? info?.cwd ?? process.cwd();
      const key = policyKey(merged);
      resetLifecycleCache(event, key, policies, ended);
      const reply = callHook(cwd, { event, ...identity(merged) }, warn);
      applyLifecycleReply(event, key, reply, policies, warn);
    };
    api.on("session_start", lifecycle("start"));
    api.on("after_compaction", lifecycle("compact"));
    api.on("before_prompt_build", (_event, ctx) => resolvePromptPolicy(policies, ended, ctx, warn));
    api.on("session_end", (info, ctx) => {
      const key = policyKey({ ...info, ...ctx });
      if (!key) return;
      policies.delete(key);
      markEnded(ended, key);
    });
    api.on("before_agent_finalize", lifecycle("stop"));
    api.registerAgentToolResultMiddleware(async (event, ctx) => {
      const cwd = event.cwd ?? ctx?.workspaceDir ?? process.cwd();
      const tool = toolPayload(event.toolName, event.args ?? {}, cwd);
      if (!tool) return;
      const reply = callHook(cwd, { ...tool, ...identity(ctx), is_error: event.isError, tool_id: event.toolCallId }, warn);
      return appendAdvisory(event.result, reply, warn);
    }, { runtimes: ["openclaw"], matcher: [...shell, ...otherTools] });
  },
};
