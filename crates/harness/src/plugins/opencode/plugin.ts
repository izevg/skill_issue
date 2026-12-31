import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

type Fields = Record<string, unknown>;
type Identity = { session_id?: string; child_id?: string };
type Reply = { model_text?: string; user_text?: string };
type Tool = { tool: string; sessionID?: string; callID?: string; args?: Fields };
type ServerInput = { directory?: string };
type V1Event = {
  type: string;
  properties?: { info?: { id: string; parentID?: string }; sessionID?: string };
};

function warn(message: string) {
  console.warn("skill-issue opencode:", message);
}

function textOf(fields: object, key: string): string | undefined {
  const text: unknown = key in fields ? Reflect.get(fields, key) : undefined;
  return typeof text === "string" ? text : undefined;
}

function replyOf(stdout: string): Reply | undefined {
  const value: unknown = JSON.parse(stdout);
  if (typeof value !== "object" || value === null || !("v" in value) || value.v !== 1 ||
      !("block" in value) || value.block !== false) {
    warn("unexpected hook reply");
    return;
  }
  return {
    model_text: textOf(value, "model_text"),
    user_text: textOf(value, "user_text"),
  };
}

function invoke(cwd: string, payload: Fields): Reply | undefined {
  try {
    const child = spawnSync(process.env.SKILL_ISSUE_BIN || "skill-issue", ["hook", "opencode"], {
      input: JSON.stringify({ v: 1, cwd, ...payload }),
      encoding: "utf8",
      timeout: 2500,
      killSignal: "SIGKILL",
      maxBuffer: 256 * 1024,
    });
    if (child.error || child.status !== 0) {
      warn("hook process failed or exceeded its deadline");
      return;
    }
    if (child.stderr.trim()) warn(child.stderr.trim());
    return replyOf(child.stdout);
  } catch {
    warn("unable to exchange hook frames");
    return;
  }
}

function toolInput(name: string, args: Fields, cwd: string): Fields | undefined {
  if (["bash", "shell", "exec_command"].includes(name) && typeof args.command === "string") {
    return {
      event: "shell",
      command: args.command,
      cwd: typeof args.workdir === "string" ? resolve(cwd, args.workdir) : cwd,
    };
  }
  const path = args.filePath ?? args.path;
  if (typeof path !== "string") return;
  if (name === "read") {
    return { event: "read", files: [path], ranged_or_partial: args.offset != null || args.limit != null };
  }
  if (["write", "edit", "multiedit"].includes(name)) return { event: "edit", files: [path] };
}

function actions(cwd: string) {
  const parents = new Map<string, string>();
  const policies = new Map<string, string>();
  function identity(session?: string): Identity {
    const parent = session ? parents.get(session) : undefined;
    return parent ? { session_id: parent, child_id: session } : { session_id: session };
  }
  function rememberPolicy(session: string, text: string) {
    if (policies.size >= 128) policies.clear();
    policies.set(session, text);
  }
  function clearSession(session: string) {
    parents.delete(session);
    policies.delete(session);
  }
  function applyReply(event: string, session: string, reply?: Reply) {
    if (reply?.user_text) warn(reply.user_text);
    if (reply?.model_text && (event === "start" || event === "compact")) {
      rememberPolicy(session, reply.model_text);
    }
  }
  function lifecycle(type: string, session?: string, parent?: string) {
    if (!session) return;
    if (parent) parents.set(session, parent);
    if (type === "session.deleted") {
      clearSession(session);
      return;
    }
    const events: Record<string, string> = { "session.created": "start", "session.compacted": "compact" };
    const event = events[type] ?? "stop";
    if (event === "compact") policies.delete(session);
    applyReply(event, session, invoke(cwd, { event, ...identity(session) }));
  }
  function policyFor(session?: string): string | undefined {
    if (!session) return;
    const cached = policies.get(session);
    if (cached) return cached;
    applyReply("start", session, invoke(cwd, { event: "start", source: "resume", ...identity(session) }));
    return policies.get(session);
  }
  function observed(tool: Tool, args: Fields): string | undefined {
    const input = toolInput(tool.tool, args, cwd);
    if (!input) return;
    const reply = invoke(cwd, { ...input, ...identity(tool.sessionID), tool_id: tool.callID });
    if (reply?.user_text) warn(reply.user_text);
    return reply?.model_text;
  }
  return { lifecycle, observed, policyFor };
}

const lifecycleEvents = new Set([
  "session.created",
  "session.deleted",
  "session.compacted",
  "session.idle",
  "session.execution.succeeded",
]);

export const SkillIssuePlugin = async (input: ServerInput = {}) => {
  const core = actions(input.directory || process.cwd());
  const inputs = new Map<string, Fields>();
  return {
    "tool.execute.before": async (tool: Tool, output: { args: Fields }) => {
      if (!tool.callID) return;
      if (inputs.size >= 128) inputs.clear();
      inputs.set(tool.callID, output.args);
    },
    "tool.execute.after": async (tool: Tool, output: { output: string }) => {
      const id = tool.callID ?? "";
      const args = tool.args ?? inputs.get(id) ?? {};
      inputs.delete(id);
      const text = core.observed(tool, args);
      if (text && typeof output.output === "string") output.output += "\n\n" + text;
    },
    "experimental.chat.system.transform": async (
      hookInput: { sessionID?: string },
      output: { system: string[] },
    ) => {
      const text = core.policyFor(hookInput.sessionID);
      if (text && Array.isArray(output.system) && !output.system.includes(text)) {
        output.system.push(text);
      }
    },
    event: async ({ event }: { event: V1Event }) => {
      if (!lifecycleEvents.has(event.type)) return;
      const info = event.properties?.info;
      core.lifecycle(event.type, info?.id ?? event.properties?.sessionID, info?.parentID);
    },
  };
};

export default {
  id: "skill-issue",
  server: SkillIssuePlugin,
};
