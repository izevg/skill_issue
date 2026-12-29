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

function appendAdvisory(result, reply, warn) {
  if (typeof reply?.user_text === "string") warn(reply.user_text);
  if (typeof reply?.model_text === "string" && Array.isArray(result?.content)) {
    return { result: { ...result, content: [...result.content, { type: "text", text: reply.model_text }] } };
  }
}

export default {
  id: "skill-issue",
  name: "skill-issue",
  register(api) {
    const warn = (text) => api.logger.warn(text);
    const lifecycle = (event) => (info, ctx) => {
      const cwd = ctx?.workspaceDir ?? info.cwd ?? process.cwd();
      callHook(cwd, { event, ...identity({ ...info, ...ctx }) }, warn);
    };
    api.on("session_start", lifecycle("start"));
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
