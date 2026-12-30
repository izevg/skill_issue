# Code-Plugin Harnesses (opencode, Pi, Hermes, OpenClaw)

All four harnesses below expose in-process JavaScript/TypeScript or Python plugin APIs rather than command hooks. All four are in `skill-issue` v0.1.0 tier **`Contract + Fixture + Setup`**.

They share the **Plugin v1 JSON wire contract** (documented in [protocol.md](../protocol.md#shared-plugin-v1-wire-contract)) exchanging `{"v": 1, ...}` on stdin and `{"v": 1, "block": bool, "model_text"?: "...", "user_text"?: "..."}` on stdout (exit `0`). Every plugin reads `SKILL_ISSUE_BIN` (mirroring Hookah's `HOOKAH_BIN`) and **fails open** on missing binary, timeout, non-zero exit, or contract-version mismatch.

For `skill-issue`, code plugins have a structural advantage over command hooks: an in-process plugin can track `session_id` cleanly, observe tool results directly (including native file-read tools once verified), and inject compact recommendations without blocking tool execution. However:

- **Native `SKILL.md` read observation** remains **`unknown`** for all four plugins until each explicitly hooks read tools and verifies error, truncation, and full (non-ranged/non-partial) content semantics live.
- **Host-to-stdio MCP session binding** is explicitly **`unknown`** for each of `opencode`, `pi`, `hermes`, and `openclaw` individually. A CLI or MCP call MUST carry an explicit matched `(harness_id, host_session_id, child_id_opt)` before updating session delivery state; otherwise a successful pull is reported separately as `unbound_load` and never persists `delivered`.
- **Advisory Stop only:** Hookah's `block: true` + `model_text` Stop continuation paths are **reference-only** in `skill-issue`; all four plugins use non-blocking advisory (`block: false`) output (see [Advisory Stop vs Hookah `block` Gate](../protocol.md#advisory-stop-output-vs-hookah-block-gate)).

---

## opencode

- **Hookah Reference:** `crates/harness/src/plugins/opencode/{payload,response}.rs`, `plugin.ts`, `docs/setup/plugins/opencode.md`
- **Install Paths:** `.opencode/plugins/skill-issue.ts` (project) or `~/.config/opencode/plugins/skill-issue.ts` (user; honors `$XDG_CONFIG_HOME`). Coexists alongside `hookah.ts`.
- **Dual API Export:** Written against `@opencode-ai/plugin` 1.19.6. Exports a default server plugin object (`export default { id: "skill-issue", server: SkillIssuePlugin }`) matching OpenCode 1.19.6's server loader validation alongside the named `SkillIssuePlugin` export. Compiled by Bun at load time (no build step).

### Verified Event Subscriptions

| Phase | opencode v2 API | opencode v1 API |
| --- | --- | --- |
| Session start | `ctx.event.subscribe` (`session.created`, top-level only) | `event` hook (`session.created`, skips `parentID`) |
| Session end | `session.deleted` | `session.deleted` |
| Model tracking | `session.model.selected` (`provider/id`) | `chat.params`, `message.updated` |
| Tool observation | `ctx.tool.hook("execute.after")` (`status === "completed"`) | `tool.execute.before` / `tool.execute.after` |
| Turn end / stop | `session.execution.succeeded` | `session.idle` |

### Verified Context Injection

- **Session-start / cold-resume / compact policy:** `session.created` (`start`) and `session.compacted` (`compact`) store `reply.model_text` (and warn on `reply.user_text`). `experimental.chat.system.transform` injects cached policy into `output.system` before inference and resolves missing policy on cold resume (`event: "start", source: "resume"`) before any tool executes. `session.deleted` clears per-session policy state.
- **Tool result append:** Appends advisory `model_text` to `output.output` in `tool.execute.after`.
- **Continuation message:** `ctx.session.prompt({ sessionID, text })` (v2) or `client.session.promptAsync(...)` (v1), guarded by a per-session `continuing` set (`already_continuing: true` suppresses repeat injection).
- **User-only warnings:** `client.tui.showToast` (TUI only) + `client.app.log` (v1) / `console.warn` (v2).

### Limitations & `skill-issue` Gaps

- `opencode run` disposes the session immediately on idle, so one-shot runs exit before an injected prompt can trigger another turn (use TUI or `opencode serve`).
- **Host-to-stdio MCP session binding (`opencode`):** **`unknown`**. Require an explicit matched session ID before persisting `delivered`; unbound pulls report `unbound_load`.
- Hookah checks only edit/shell tools (`write`, `edit`, `multiedit`, `apply_patch`, `patch`, `bash`, `terminal`, `exec`, `shell`, `exec_command`). Native `SKILL.md` read observation is **`unknown`** until full, untruncated read-tool payloads are wired and verified live.
- Hookah notes `session.created`, `apply_patch`, `multiedit`, and toast were not checked live during its initial 1.19.6 verification.

---

## Pi

- **Hookah Reference:** `crates/harness/src/plugins/pi/{payload,response}.rs`, `extension.ts`, `docs/setup/plugins/pi.md`
- **Install Paths:** `.pi/extensions/skill-issue.ts` (project) or `~/.pi/agent/extensions/skill-issue.ts` (user; honors `$PI_CODING_AGENT_DIR`). Auto-discovered by Pi via `jiti`. Coexists alongside `hookah.ts`.
- **Verified Version:** `@mariozechner/pi-coding-agent` 0.73.1 (expected minimum 0.65.0).

### Verified Event Subscriptions & Injection

| Phase | Pi Event | Verified Mechanism |
| --- | --- | --- |
| Session start / compact | `session_start` (reasons `startup`, `new`, `resume`, `fork`; **skips `reload`**), `session_compact` | `ctx.sessionManager.getSessionId()`, active `ctx.model` (`provider/id`); stores `reply.model_text` for `before_agent_start` system-prompt injection |
| Pre-turn system prompt | `before_agent_start` | Appends stored session policy to `event.systemPrompt` (deduplicated) |
| Tool observation | `tool_result` (skips `event.isError`) | Returns `{ content: [...event.content, { type: "text", text }] }` |
| Turn end / stop | `agent_end` (skips `stopReason` `"aborted"` / `"error"`) | Waits until `ctx.isIdle()` (up to 10 s), then calls `pi.sendMessage({ customType, content, display: true }, { triggerTurn: true })`. Guarded by `continuing` flag |
| User-only warnings | — | `ctx.ui.notify(text, "warning")`, or stderr when `!ctx.hasUI` |

### Limitations & `skill-issue` Gaps

- **Print / JSON modes (`pi -p`):** Pi exits before an injected turn can start; `agent_end` output goes to stderr only (and may be cut off if slow).
- **Host-to-stdio MCP session binding (`pi`):** **`unknown`**. Require an explicit matched session ID before persisting `delivered`; unbound pulls report `unbound_load`.
- Extension state resets on `/new`, `/resume`, `/fork`, and `/reload`.
- Hookah only inspects `write`, `edit`, and shell tools (`bash`, `terminal`, `exec`, `shell`, `exec_command`); native `SKILL.md` read observation is **`unknown`** until full, untruncated read-tool results are observed and verified live.

---

## Hermes Agent

- **Hookah Reference:** `crates/harness/src/plugins/hermes/{payload,response}.rs`, `plugin.py`, `docs/setup/assistants/hermes.md`
- **Install Paths:** User scope only (`--scope project` refused): `~/.hermes/plugins/skill-issue/{plugin.yaml,__init__.py}` (honors `$HERMES_HOME`; Windows `%LOCALAPPDATA%\hermes`) + append `- skill-issue` to `plugins.enabled` in `config.yaml` (conservative line editor; refuses inline YAML `plugins: {}` or flow lists `enabled: [a, b]`). Coexists alongside `hookah`.
- **Verified Version:** Hermes Agent 2026.9.24 (Python plugin chosen over shell hooks because shell `post_tool_call` ignores return values).

### Verified Event Subscriptions & Injection

| Phase | Hermes Hook | Verified Mechanism |
| --- | --- | --- |
| Session start | `on_session_start` (new sessions only) | Calls `start`, returns `{"context": model_text}`, and caches per-session policy for `pre_llm_call` |
| Session end | `on_session_end` | Cleans per-session policy caches after each turn |
| Pre-LLM context | `pre_llm_call` | Returns `{"context": model_text}` from cached session policy, or recovers on a verified cache miss (`event: "start", source: "resume"`) on cold resume and post-turn calls |
| Compaction (optional) | `post_compaction` | Checks host `VALID_HOOKS` (when exposed or importable from `hermes_cli.plugins`) before registering `post_compaction` so pinned Hermes 2026.9.24 avoids unknown-hook warnings, while registering `post_compaction` on newer hosts to refresh policy via `compact` |
| Tool observation | `transform_tool_result` | **File-tool results must remain valid JSON.** Hookah parses JSON and injects a `"hookah"` field (for `skill-issue`, use a dedicated `"skill_issue"` field); non-JSON results fall back to appending text |
| Turn end / stop | `pre_verify` (`attempt` counter) | Returns `{"action": "continue", "message": "..."}`; `already_continuing = bool(attempt)` prevents loops (Hermes also caps `agent.max_verify_nudges`, default 3) |
| User-only warnings | — | Python `logging` WARNING line in `~/.hermes/logs/agent.log` (no toast UI) |

### Limitations & `skill-issue` Gaps

- **Timeout ceiling:** Hermes abandons plugin callbacks exceeding `plugins.hook_callback_timeout` (`30 s` default, max `600 s`).
- **Host-to-stdio MCP session binding (`hermes`):** **`unknown`**. Require an explicit matched session ID before persisting `delivered`; unbound pulls report `unbound_load`.
- **Working directory:** Gateway processes may stand outside the project; resolve via `tools.file_tools_paths._resolve_base_dir(task_id)`, falling back to `TERMINAL_CWD` and `os.getcwd()`.
- **JSON integrity:** Corrupting a file tool's JSON return value breaks Hermes's edit tracking.
- Hookah only inspects `write_file`, `patch`, and shell tools; native `SKILL.md` read observation is **`unknown`** until full, untruncated read tools are hooked and verified live.

---

## OpenClaw

- **Hookah Reference:** `crates/harness/src/plugins/openclaw/{mod.rs,openclaw.plugin.json,plugin.js}`, `docs/setup/assistants/openclaw.md`
- **Install Paths:** User scope only (`--scope project` refused): `~/.openclaw/extensions/skill-issue/{index.js,openclaw.plugin.json}` (honors `$OPENCLAW_STATE_DIR` / `$OPENCLAW_HOME/.openclaw`). Shares the opencode v1 wire parser/response in Hookah. Coexists alongside `hookah`.
- **Verified Version:** OpenClaw 2026.11.5.

### Required Manifest & Explicit Enablement

OpenClaw rejects untrusted middleware unless declared in `openclaw.plugin.json` (`contracts.agentToolResultMiddleware: ["openclaw"]`, `activation.onStartup: true`) **and** explicitly enabled via OpenClaw CLI (setup does not edit OpenClaw's JSON5 config):

```sh
openclaw plugins enable skill-issue
openclaw config set plugins.entries.skill-issue.hooks.allowConversationAccess true
```

Restart the OpenClaw Gateway (or run `openclaw plugins reload skill-issue`). Without `enable`, middleware stays silent; without `allowConversationAccess`, `before_agent_finalize` never runs.

### Verified Event Subscriptions & Injection

| Phase | OpenClaw Hook / API | Verified Mechanism |
| --- | --- | --- |
| Session start / compact | `session_start`, `after_compaction` (Gateway only; omitted in `openclaw agent --local`) | Uses `sessionKey` / `sessionId` and workspace; caches `reply.model_text` for `before_prompt_build` and clears on `session_end` |
| Prompt build | `before_prompt_build` | Returns `{ appendSystemContext: model_text }` from an LRU-bounded per-session cache (128 entries, oldest-entry eviction) and recovers active-session cache misses via `event: "start", source: "resume"` while honoring explicit `session_end` cleanup |
| Model & cwd tracking | `before_model_resolve`, `llm_input`, `session_end` | State stored on `globalThis[Symbol.for(...)]` because host may load plugin per runtime phase |
| Tool observation | `api.registerAgentToolResultMiddleware` (`runtimes: ["openclaw"]`, skips `event.isError`) | Appends `{ type: "text", text }` block to `event.result.content` (the in-memory result the model reads; `tool_result_persist` only alters the stored transcript) |
| Turn end / stop | `before_agent_finalize` | Queues next-turn injection via `api.session.workflow.enqueueNextTurnInjection` (24 h TTL) and returns `{ action: "revise", reason }`. Guarded by `continuing` set |
| User-only warnings | — | `api.logger.warn(...)` |

### Limitations & `skill-issue` Gaps

- **No same-turn stop continuation on embedded runner:** Once a turn has side effects (file edits), OpenClaw's embedded runner ignores `revise` and refuses active-run steering; findings are queued for the next turn (and `openclaw agent --local` rejects queued next-turn entries because there is no stored session).
- **Host-to-stdio MCP session binding (`openclaw`):** **`unknown`**. Require an explicit matched session ID before persisting `delivered`; unbound pulls report `unbound_load`.
- **Delegated agents:** OpenClaw can spawn Claude Code, Codex, or ACP agents whose tools bypass OpenClaw middleware; configure `skill-issue` directly on those hosted agents.
- Hookah only registers `write`, `edit`, `apply_patch`, and shell tools; native `SKILL.md` read observation is **`unknown`** until full, untruncated read-tool middleware is verified live.
