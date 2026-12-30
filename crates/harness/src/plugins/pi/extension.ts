import { spawnSync } from "node:child_process";
import { resolve } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@mariozechner/pi-coding-agent";

type Fields = Record<string, unknown>;
type Advisory = { model_text?: string; user_text?: string };

function textField(value: object, key: string): string | undefined {
  const field: unknown = key in value ? Reflect.get(value, key) : undefined;
  return typeof field === "string" ? field : undefined;
}

function readReply(out: string): Advisory | undefined {
  const reply: unknown = JSON.parse(out);
  if (typeof reply !== "object" || reply === null || !("v" in reply) || reply.v !== 1 ||
      !("block" in reply) || reply.block !== false) {
    console.warn("skill-issue Pi hook returned an invalid advisory frame");
    return;
  }
  return {
    model_text: textField(reply, "model_text"),
    user_text: textField(reply, "user_text"),
  };
}

function callHook(ctx: ExtensionContext, event: Fields): Advisory | undefined {
  const model = ctx.model;
  const payload = {
    v: 1, cwd: ctx.cwd, session_id: ctx.sessionManager.getSessionId(),
    model: model ? model.provider + "/" + model.id : undefined,
    ...event,
  };
  try {
    const result = spawnSync(process.env.SKILL_ISSUE_BIN || "skill-issue", ["hook", "pi"], {
      input: JSON.stringify(payload), encoding: "utf8", timeout: 2500, killSignal: "SIGKILL", maxBuffer: 262144,
    });
    if (result.error || result.status !== 0) {
      console.warn("skill-issue Pi hook process failed or timed out");
      return;
    }
    if (result.stderr.trim()) console.warn(result.stderr.trim());
    return readReply(result.stdout);
  } catch {
    console.warn("skill-issue Pi hook exchange failed");
    return;
  }
}

function observation(name: string, input: Fields, cwd: string): Fields | undefined {
  if (name === "bash" && typeof input.command === "string") {
    const workdir = typeof input.cwd === "string" ? resolve(cwd, input.cwd) : cwd;
    return { event: "shell", cwd: workdir, command: input.command };
  }
  if (typeof input.path !== "string") return;
  if (name === "read") {
    return { event: "read", files: [input.path], ranged_or_partial: input.offset != null || input.limit != null };
  }
  if (name === "write" || name === "edit") return { event: "edit", files: [input.path] };
}

function emitNotice(ctx: ExtensionContext, text?: string) {
  if (!text) return;
  if (ctx.hasUI) {
    ctx.ui.notify(text, "warning");
    return;
  }
  process.stderr.write("skill-issue: " + text.trimEnd() + "\n");
}

function recordLifecycle(
  policies: Map<string, string>,
  ctx: ExtensionContext,
  event: Fields,
) {
  const reply = callHook(ctx, event);
  emitNotice(ctx, reply?.user_text);
  if (!reply?.model_text) return;
  if (policies.size >= 128) policies.clear();
  policies.set(ctx.sessionManager.getSessionId(), reply.model_text);
}

export default function skillIssue(pi: ExtensionAPI) {
  const policies = new Map<string, string>();
  pi.on("session_start", async (event, ctx) => {
    if (event.reason === "reload") return;
    recordLifecycle(policies, ctx, { event: "start", source: event.reason });
  });
  pi.on("session_compact", async (_event, ctx) => {
    recordLifecycle(policies, ctx, { event: "compact" });
  });
  pi.on("before_agent_start", async (event, ctx) => {
    const policy = policies.get(ctx.sessionManager.getSessionId());
    if (!policy || event.systemPrompt.includes(policy)) return;
    const systemPrompt = event.systemPrompt
      ? event.systemPrompt + "\n\n" + policy
      : policy;
    return { systemPrompt };
  });
  pi.on("agent_end", async (_event, ctx) => { callHook(ctx, { event: "stop" }); });
  pi.on("tool_result", async (event, ctx) => {
    const input = observation(event.toolName, event.input, ctx.cwd);
    if (!input) return;
    const reply = callHook(ctx, { ...input, is_error: event.isError, tool_id: event.toolCallId });
    emitNotice(ctx, reply?.user_text);
    if (reply?.model_text) {
      return { content: [...event.content, { type: "text", text: reply.model_text }] };
    }
  });
}
