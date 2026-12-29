import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

type Fields = Record<string, unknown>;
type Identity = { session_id?: string; child_id?: string };
type Reply = { model_text?: string; user_text?: string };
type Tool = { tool: string; sessionID?: string; callID?: string; args?: Fields };
type V2Result = { content?: unknown; output?: string };
type V2Tool = Tool & { status: string; input?: Fields; result?: V2Result };
type V2Event = { type: string; data: { sessionID?: string; parentID?: string } };
type V2AfterHandler = (event: V2Tool) => void;
type V2Registration = { dispose?(): void; };
type V2Context = {
  location?: { directory?: string };
  tool: { hook(name: string, handler: V2AfterHandler): Promise<V2Registration> };
  event: { subscribe(options: { signal: AbortSignal; types: string[] }): AsyncIterable<V2Event> };
};
type V1Event = { type: string; properties?: { info?: { id: string; parentID?: string }; sessionID?: string } };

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
    return { event: "shell", command: args.command, cwd: typeof args.workdir === "string" ? resolve(cwd, args.workdir) : cwd };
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
  function identity(session?: string): Identity {
    const parent = session ? parents.get(session) : undefined;
    return parent ? { session_id: parent, child_id: session } : { session_id: session };
  }
  function lifecycle(type: string, session?: string, parent?: string) {
    if (!session) return;
    if (parent) parents.set(session, parent);
    if (type === "session.deleted") {
      parents.delete(session);
      return;
    }
    const events: Record<string, string> = { "session.created": "start", "session.compacted": "compact" };
    const event = events[type] ?? "stop";
    invoke(cwd, { event, ...identity(session) });
  }
  function observed(tool: Tool, args: Fields): string | undefined {
    const input = toolInput(tool.tool, args, cwd);
    if (!input) return;
    const reply = invoke(cwd, { ...input, ...identity(tool.sessionID), tool_id: tool.callID });
    if (reply?.user_text) warn(reply.user_text);
    return reply?.model_text;
  }
  return { lifecycle, observed };
}

function append(result: V2Result, text: string): V2Result {
  if (typeof result.content === "string") return { ...result, content: result.content + "\n\n" + text };
  if (Array.isArray(result.content)) return { ...result, content: [...result.content, { type: "text", text }] };
  if (typeof result.output === "string") return { ...result, output: result.output + "\n\n" + text };
  return { ...result, content: text };
}

const lifecycleEvents = new Set(["session.created", "session.deleted", "session.compacted", "session.idle", "session.execution.succeeded"]);

export const SkillIssuePlugin = async ({ directory }: { directory: string }) => {
  const core = actions(directory);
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
    event: async ({ event }: { event: V1Event }) => {
      if (!lifecycleEvents.has(event.type)) return;
      const info = event.properties?.info;
      core.lifecycle(event.type, info?.id ?? event.properties?.sessionID, info?.parentID);
    },
  };
};

async function consume(ctx: V2Context, core: ReturnType<typeof actions>, signal: AbortSignal) {
  try {
    for await (const event of ctx.event.subscribe({ signal, types: [...lifecycleEvents] })) {
      if (signal.aborted) return;
      core.lifecycle(event.type, event.data.sessionID, event.data.parentID);
    }
  } catch {
    if (!signal.aborted) warn("event subscription failed");
  }
}

export default {
  id: "skill-issue",
  async setup(ctx: V2Context) {
    const core = actions(ctx.location?.directory ?? process.cwd());
    const toolAfter = await ctx.tool.hook("execute.after", (event) => {
      if (event.status !== "completed" || !event.result) return;
      const text = core.observed(event, event.input ?? {});
      if (text) event.result = append(event.result, text);
    });
    const controller = new AbortController();
    const events = consume(ctx, core, controller.signal);
    return async () => {
      controller.abort();
      try {
        toolAfter?.dispose?.();
      } finally {
        await events;
      }
    };
  },
};
