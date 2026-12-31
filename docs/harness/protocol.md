# Harness Adapter Protocol

`skill-issue` separates core skill routing, context tracking, and delivery-state invariants from client-specific hook wire formats. Every command-hook and plugin adapter implements one normalized hexagonal boundary contract modeled on Hookah's `crates/harness/src/protocol.rs`, extended for dynamic skill lifecycle events (session start, prompt/pre-invocation, native tool observation, compaction/resume, and stop).

## Normalized Adapter Trait

Hookah's verified Rust trait is:

```rust
pub trait Harness {
    fn parse_event(&self, stdin: &str) -> Result<Parsed, PayloadError>;
    fn render(&self, invocation: &Invocation, outcome: &Outcome) -> Response;
}
```

In `skill-issue`, the same pure-translation boundary applies: adapters do **not** read the skill library, run JEV scoring, or mutate session delivery state. They only decode raw host stdin JSON into a canonical event and encode a rendered `Outcome` back into the host's wire format (`exit_code`, `stdout`, `stderr`).

### Target `skill-issue` Trait Shape

```rust
pub trait HarnessAdapter {
    /// Parses raw stdin JSON into a canonical event and host metadata.
    fn parse_event(&self, stdin: &str) -> Result<ParsedEvent, PayloadError>;

    /// Renders a policy outcome into the harness's exit code, stdout, and stderr.
    /// On abstention, duplicate suppression, or fail-open, follows the per-host
    /// silent acknowledgement rules below (empty stdout where permitted, `{}\n`
    /// on Antigravity, or `{"v":1,"block":false}\n` on Plugin v1 hosts).
    fn render(&self, event: &SkillEvent, outcome: &SkillOutcome) -> Response;
}
```

## Canonical Event Schema

The table maps `skill-issue`'s canonical events to what Hookah already verifies in `crates/harness/src/protocol.rs` (`Invocation`) and `crates/harness/src/hooks/antigravity/payload.rs` (`Event`).

| Canonical Event | Purpose in `skill-issue` | Hookah Equivalent | Key Normalized Fields |
| --- | --- | --- | --- |
| `SessionStart` | Initialize project/session context tracking and baseline generation | `Invocation::Start(StartRequest)` / `antigravity::Event::Start` | `harness_id`, `host_session_id`, `child_id_opt`, `cwd` (absolute), `roots[]`, `source` (`startup` / `resume` / `clear` / `new` / `compact` / `fork` when provided) |
| `PromptSubmit` | Re-evaluate continuous context and inject compact recommendations before model inference | `antigravity::Event::BeforeModel` (`PreInvocation`); Codex `UserPromptSubmit` is upstream-documented and ignored in Hookah | `harness_id`, `host_session_id`, `child_id_opt`, `cwd` / `roots[]`, `prompt` (user input), `turn_id` / `invocation_num` |
| `ToolObserved` | Record observed native `SKILL.md` reads (only when verified full and untruncated) or trigger queued context delivery | Hookah only models `Edit`, `EditBatch`, `ShellCommand` (ignores read tools) | `harness_id`, `host_session_id`, `child_id_opt`, `tool_name`, `paths[]`, `is_error`, `truncated` (`bool \| null`; `unknown` if omitted), `ranged_or_partial` (`bool \| null`) |
| `Compact` | Mark previously delivered skill context as potentially `stale` and re-evaluate on next turn | Not implemented in Hookah (Codex docs list `SessionStart` `source="compact"` and `"fork"`; Qoder lists `"compact"`; Pi resets on `new`/`resume`/`fork`) | `harness_id`, `host_session_id`, `child_id_opt`, `cwd`, `reason` (`compact` / `resume` / `fork`) |
| `Stop` | Optional session summary/cleanup or reset of prompt-scoped dedup flags | `Invocation::Stop { request, already_continuing }` | `harness_id`, `host_session_id`, `child_id_opt`, `cwd`, `already_continuing`, `eligible` (Antigravity idle/termination check) |
| `Ignore` | Unrelated, malformed-but-benign, artifact, or unsupported event | `Invocation::Ignore` / `antigravity::Event::Ignore` | `drop_reason` (optional diagnostic string for tracing) |

### Host Metadata (`SessionHint`) & Subagent Isolation

Mirrors Hookah's `ModelHint`, extended with explicit child-subagent identity so concurrent subagents spawned inside a single parent session never collide or suppress each other's delivery state:

- `harness_id`: canonical harness identifier (e.g., `codex`, `antigravity`, `claude`, `cursor`, `qoder`, `zcode`, `kimi`, `opencode`, `hermes`, `pi`, `openclaw`).
- `host_session_id`: non-empty host session/conversation identifier (`session_id`, `conversationId`, `conversation_id`, or `sessionKey`). Never derived from `cwd` or global defaults.
- `child_id_opt`: verified child subagent identifier when the event belongs to a subagent (e.g., Claude Code `agent_id`). A boolean `is_subagent` flag alone is **insufficient** when one parent session spawns multiple concurrent children.
- **Composite state & deduplication key:** `(harness_id, host_session_id, child_id_opt)`. If an event indicates subagent execution (`is_subagent == true`) without a verified `child_id_opt`, keep delivery state **`unknown`** for that child rather than writing into the parent session or colliding with sibling subagents.
- `cwd`: absolute working directory path; relative paths without an absolute `cwd` produce `PayloadError` (converted to fail-open exit 0 + warning).
- `roots`: deduplicated absolute workspace roots in payload order (multi-root harnesses: Antigravity `workspacePaths`, Cursor `workspace_roots`).
- `model`: trimmed optional model identifier (`modelName` / `model` / `to_model`).
- `transcript`: optional transcript path resolved against an absolute `cwd` (never treated as a stable public contract).

### Path Canonicalization

Mirroring Hookah's `canonical_dir` and `canonical_file`:

- Resolve symlinks on the longest existing directory prefix (`dunce::canonicalize`) and preserve lexical suffix segments for paths that do not yet exist.
- Keep symlinked leaf files intact when resolving file paths so project-relative identity matches canonical skill roots without breaking references.

## Response Structure & Stdout Framing

```rust
pub struct Response {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}
```

### Stdout / Stderr Purity Contract (Per Host Event Framing)

- **Raw process diagnostics use stderr:** Process logs, runtime warnings, malformed-input errors, progress, ANSI escapes, and trace pointers go only to stderr. Structured traces can also go to the file configured by `SKILL_ISSUE_HOOK_TRACE` (mirroring Hookah's `HOOKAH_HOOK_TRACE`). Adapters and wrappers keep raw diagnostics out of model context and user-message fields.
- **Stdout framing is defined per host event:**
  - **Structured JSON hosts (Codex CLI, Antigravity CLI, Claude Code, Cursor, Qoder, ZCode, and Plugin v1 hosts):** Stdout carries **only** valid protocol JSON matching that host's event schema (or is empty when permitted). A user-only message is allowed only in a field that schema defines for it (for example, `user_text` in Plugin v1 or `systemMessage` on a Codex event that supports it). The adapter MUST omit those fields on the fail-open paths below.
  - **Plain-text stdout host (Kimi Code `PostToolUse`):** In Hookah's `crates/harness/src/hooks/kimi/response.rs:23`, Kimi `PostToolUse` emits plain text on stdout (not JSON) because Kimi's upstream docs state exit-0 stdout "may be appended to model context." That plain-text path is **isolated strictly to Kimi `PostToolUse`**; diagnostics still go to stderr only. Because live model delivery is unverified, **`skill-issue` keeps Kimi plain-text push disabled by default pending live delivery verification.**
- **Silent abstention:** When no skill clears the activation threshold, when an event is duplicate/already delivered, or when the event is `Ignore`:
  - Harnesses that accept empty stdout (Codex, Claude Code, Cursor, Qoder, ZCode, Kimi Code): emit `exit_code: 0`, empty `stdout`, empty `stderr`.
  - Harnesses that expect explicit JSON acknowledgement (Antigravity CLI): emit `exit_code: 0`, `stdout: "{}\n"` (or `{"decision":"allow"}\n` for `Stop`).
  - Plugin v1 JSON harnesses (opencode, Hermes Agent, Pi, OpenClaw): emit `exit_code: 0`, `stdout: {"v":1,"block":false}\n`.

### Compact Push Recommendation & Session-Start Policy Rules

Core push recommendation and session-start policy invariants:

- Hooks **recommend**; they do **not** inline full `SKILL.md` bodies or execute skill scripts.
- Each recommendation contains only: stable skill ID, short applicability rationale, version/dependency note (when relevant), and how to load via the configured tool (`skill-issue` MCP or CLI).
- On `SessionStart` (including `startup`, `resume`, `clear`, `compact`, `fork`) and `Compact` (`SessionStart` with `source="compact"` on Codex/Qoder, `compact` on Plugin v1 hosts; Claude `PreCompact` advances generation with an empty ack and injects policy on the subsequent `SessionStart` with `source="compact"`), every harness adapter emits the canonical English anti-bypass policy (`SESSION_START_SKILL_POLICY`) informing the model that `skill-issue` (lexical-semantic continuous skill activation powered by `noul`) is active and prohibiting direct scanning or reading of skill directories or `SKILL.md` files:
  - Codex, Claude, Qoder, ZCode, Kimi: `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"..."}}` (Claude preserves a concurrent one-time `update_notice` in `"systemMessage"` on the same JSON frame; other command hooks emit it to `stderr`).
  - Cursor: `{"additional_context":"..."}` (concurrent `update_notice` on `stderr`).
  - Antigravity: `{"injectSteps":[{"systemMessage":{"systemMessage":"..."}}],"terminationBehavior":""}` (concurrent `update_notice` on `stderr`).
  - Plugin v1 hosts (`opencode`, `hermes`, `pi`, `openclaw`): `{"v":1,"block":false,"model_text":"...","user_text":"..."}`, forwarded by each bundled plugin into the host's model system context (`experimental.chat.system.transform` with cold-resume recovery in opencode, `pre_llm_call` with cache-miss recovery and optional `post_compaction` in Hermes, `before_agent_start` plus headless `stderr` notice fallback in Pi, `before_prompt_build` + `after_compaction` in OpenClaw).
- Never claim a skill is `delivered` merely because a recommendation or policy was emitted to stdout.

## Fail-Open Timeout & Error Contract

Every hook invocation is on the host agent's interactive path. For each failure below, emit a diagnostic on stderr (and optionally a configured structured trace) and pass through silently. If the binary can respond, it exits `0` with empty stdout or the exact host acknowledgement defined above. That response contains no user-only message (`user_text`, `systemMessage`, or equivalent), model context, or blocking instruction. If the subprocess cannot produce a valid response, the plugin wrapper logs the failure and returns unchanged tool output or no advisory (`undefined`/`None`, as applicable).

| Failure Condition | Required Behavior | Exit Code |
| --- | --- | --- |
| Malformed stdin JSON or missing or invalid required field | Log the payload error and return the host's silent acknowledgement | `0` |
| Unsupported plugin request contract version (`v != 1`) | Log the version mismatch with `skill-issue setup <harness>` as the recovery command and return the Plugin v1 silent acknowledgement | `0` |
| Missing, unreadable, or corrupted index | Log the index failure and abstain | `0` |
| Scorer degradation, backend unreachable, missing or invalid scorer configuration (`SYSTEMONE_MODEL_URL` / `SYSTEMONE_MODEL_PIN`), HTTP error, or invalid scorer response | Log the scorer failure and abstain | `0` |
| Foreground latency budget exceeded or scorer timeout | Cancel the scorer call before the host timeout, log the timeout, and return the host's silent acknowledgement | `0` |
| Plugin child process cannot start (including `ENOENT`), exceeds the wrapper deadline, exits nonzero, or returns malformed or unsupported response JSON | Wrapper logs the failure to stderr and passes through silently | *(no success response; no child exit status if spawn failed)* |

### Reference Hook Timeouts (from Hookah)

Grounded in Hookah's `crates/setup/src/target.rs:76-103`, `crates/setup/src/merge/agent_hooks/antigravity.rs:151`, and `crates/cli/src/hooks/antigravity.rs:22`:

| Surface | `SessionStart` | `PostToolUse` | `PreInvocation` | `Stop` |
| --- | --- | --- | --- | --- |
| Codex CLI / Claude Code / Qoder / Cursor | `30 s` | `30 s` | *(n/a)* | `120 s` |
| Kimi Code | `30 s` | `30 s` | *(n/a)* | *(omitted in Hookah)* |
| ZCode (`timeoutMs`) | `30000 ms` | `30000 ms` | *(n/a)* | `120000 ms` |
| Antigravity CLI | `30 s` | `30 s` | **`10 s`** (`3.5 s` internal scan budget) | `120 s` |
| Code plugins (opencode, Pi, Hermes, OpenClaw) | `10 s` | `30 s` | *(n/a)* | `120 s` |

> For `skill-issue`, foreground push hooks (especially `PreInvocation` / `PromptSubmit`) should enforce a configurable foreground latency budget strictly smaller than the host timeout (for example, keeping `PreInvocation` well inside Antigravity's `10 s` timeout, matching Hookah's `3.5 s` scan budget). Exact default millisecond budgets are benchmark-driven and intentionally not hardcoded here.

## Shared Plugin v1 Wire Contract

Code-plugin harnesses (`opencode`, `pi`, `hermes`, `openclaw`) exchange one versioned JSON document each way with `skill-issue hook <harness>` (mirroring Hookah's `crates/harness/src/plugins/opencode/payload.rs:31` and `response.rs`).

### Plugin → Binary (stdin JSON)

```json
{
  "v": 1,
  "event": "start",
  "cwd": "/abs/project",
  "files": [],
  "command": null,
  "session_id": "ses_123",
  "model": "provider/model-id",
  "already_continuing": false
}
```

| Field | Type | Required / Default | Semantics |
| --- | --- | --- | --- |
| `v` | `u32` | Required (`1`) | Contract version. Any value other than `1` is rejected with a reinstall error on stderr so stale plugins fail open |
| `event` | `"start" \| "edit" \| "shell" \| "stop"` | Required | Lowercase lifecycle event enum. `start` requires non-empty `session_id` and absolute `cwd` (else ignored); `edit` resolves `files[]` against `cwd` (empty `files` ignored); `shell` carries `command` (blank ignored); `stop` requires absolute `cwd` (else `PayloadError`) |
| `cwd` | `string \| null` | Absolute required for `start`, `stop`, and relative `files[]` | Working directory of the tool/session. Relative paths without an absolute `cwd` fail parsing with `PayloadError` (exit 0 + warning) |
| `files` | `string[]` | Default `[]` (`#[serde(default)]`) | File paths for `event: "edit"`; 1 path becomes `Edit`, >1 becomes `EditBatch`, 0 becomes `Ignore` |
| `command` | `string \| null` | Optional | Shell command line for `event: "shell"` (advisory only; never blocks) |
| `session_id` | `string \| null` | Optional | Host session identifier (`""` treated as absent). Required for `start` and required before `skill-issue` persists `delivered` state |
| `model` | `string \| null` | Optional | Active model ID (`provider/id` when known); trimmed, blank strings dropped |
| `already_continuing` | `bool` | Default `false` (`#[serde(default)]`) | Loop guard for `event: "stop"`: `true` when this stop attempt follows a continuation message already injected by the plugin |

### Binary → Plugin (stdout JSON, exit 0)

```json
{
  "v": 1,
  "block": false,
  "model_text": "...",
  "user_text": "..."
}
```

- `v`: contract version integer (`1`).
- `block`: boolean (`false` for advisory recommendations; see **Advisory Stop vs Hookah `block` Gate** below).
- `model_text`: optional compact text delivered to the model. Omitted when abstaining.
- `user_text`: optional structured user-only message for a successful advisory. The wrapper may present it through a user-only host channel. Omit it on abstention and all fail-open paths, and never send it to the model.

### Advisory `Stop` Output vs Hookah `block` Gate

Hookah's code-checking plugins use `block: true` + `model_text` on a first failing `Stop` (`already_continuing: false`) to force one continuation pass (`ctx.session.prompt` / `promptAsync` in opencode, `pi.sendMessage(..., { triggerTurn: true })` in Pi, `{"action":"continue","message":...}` in Hermes, `enqueueNextTurnInjection` / `revise` in OpenClaw).

For **`skill-issue`**, those `block: true` continuation paths are **Hookah reference-only**. Skill recommendation push MUST use the non-blocking advisory contract (`block: false`) so `skill-issue` never forces continuation loops:

| Fixture Case | Input (`already_continuing`) | Hookah Code-Check Reply (reference only) | `skill-issue` Target Reply |
| --- | --- | --- | --- |
| Stop check failure (first attempt) | `{"v":1,"event":"stop","cwd":"/w/app","session_id":"s1","already_continuing":false}` | `{"v":1,"block":true,"model_text":"hookah: 1 problem. Fix before finishing.\n..."}` | `{"v":1,"block":false}` (silent pass-through on failure) |
| Stop repeat attempt | `{"v":1,"event":"stop","cwd":"/w/app","session_id":"s1","already_continuing":true}` | `{"v":1,"block":false,"user_text":"hookah: 1 problem still failing; not blocking again.\n..."}` | `{"v":1,"block":false}` (silent pass-through) |
| Successful shell / tool advisory | `{"v":1,"event":"shell","cwd":"/w/app","command":"...","session_id":"s1"}` | `{"v":1,"model_text":"..."}` (no `block: true`) | `{"v":1,"block":false,"model_text":"..."}` (may include `user_text` for a user-only advisory) |

Supported `skill-issue` advisory (`block: false`) channels per plugin host:
- **opencode:** append `model_text` to tool output on `execute.after` / `tool.execute.after`. Send `user_text` to a user-only toast or host log.
- **Pi:** append text block to `event.content` on `tool_result`. Send `user_text` to `ctx.ui.notify` when a UI is available.
- **Hermes Agent:** insert dedicated `"skill_issue"` JSON field (preserving JSON validity) in `transform_tool_result`; send `user_text` to `agent.log`.
- **OpenClaw:** append `{type:"text",text}` block to `event.result.content` in tool-result middleware; send `user_text` to `api.logger.warn`.

## Idempotent Config Patching & Rollback Contract

Modeled strictly on Hookah's `setup` / `uninstall` guarantees:

1. **Zero clobbering:** Setup merges only entries owned by `skill-issue` (matching `skill-issue hook <harness>`, regardless of binary path prefix, quoting, or `mise exec --` wrapper). All other hooks (Hookah, ORCA, Horon, user hooks), keys, and comments remain untouched.
2. **Idempotency:** Running `skill-issue setup <harness>` twice produces zero diff on the second run.
3. **One-time backup:** Before the first modification of an existing config file, setup copies the original once to `<file>.skill-issue.bak`. Subsequent setup runs do not overwrite this backup.
4. **Parse-error refusal:** If an existing JSON, TOML, or YAML config file fails to parse (or uses an inline flow style that a conservative YAML line editor cannot safely append to, as in Hermes `plugins: {}` or `enabled: [a, b]`), setup exits with code `1`, prints the exact reason, and leaves the file untouched.
5. **Atomic writes:** Config updates and state writes use temp-file-and-rename semantics where supported so concurrent short-lived hook and MCP processes cannot observe partial files.
6. **JSON formatting:** Patched JSON configs are serialized with 2-space indentation; TOML preserves existing comments and formatting; YAML uses append-only conservative line editing.
7. **Scoped rollback:** `skill-issue uninstall <harness>` removes only `skill-issue`-owned entries, deletes empty groups/events/files it originally created, refuses to delete modified plugin files without `--force`, and leaves `<file>.skill-issue.bak` backups in place.
8. **Environment isolation:** Never inject project-specific environment variables (`env KEY=...`, `sh -c`) into a global hook command. Put per-project additive roots and tightening-only policy overrides under `[projects."<canonical_repo_path>"]` in the centralized user config (`~/.config/skill-issue/config.toml`; see [agents.md](agents.md#8-project-specific-configuration-central-configtoml)).

## MCP Session Binding Contract

A `skill-issue mcp` stdio server process can outlive individual hook subprocesses. Binding MCP calls (`lookup`, `load`, `read_resource`, `status`) to the same session delivery state as hooks requires strict rules:

- **Never** derive `host_session_id` from `cwd` or reuse a single global session ID across conversations.
- Bind only through a verified host-supplied session identifier/token or an explicit matched session parameter `(harness_id, host_session_id, child_id_opt)`.
- Apply the single FSM delivery contract from
  [session-state-machine.md](../specs/core/session-state-machine.md#strict-verified-delivery-rule) and
  [mcp-and-cli.md](../specs/interfaces/mcp-and-cli.md#session-binding-rules-harness-namespaced--tamper-resistant)
  to `skill-issue mcp` and `skill-issue skills load`:
  - Complete, full-file `SKILL.md` payload with a verified host-session binding: stage `load_requested` before writing response bytes. Never transition to `delivered` from tool/CLI output alone; only an independently verified host context-insertion receipt confirms `delivered` (`0 <= receipt_ts <= min(now, deadline)`).
  - Unacknowledged `load_requested` past its deadline (`now > deadline`): expire deterministically to `unknown` on recovery, status checks, or subsequent load staging.
  - Complete payload without a verified host-session binding: return the content with `session_binding: "unbound"` (`unbound_load`) and never persist session delivery state.
  - Failed, incomplete, windowed, or truncated payload: return a `load_failed` error or windowed response and never mark `SKILL.md` `delivered`, regardless of binding.
- Parallel sessions and concurrent subagents must isolate their delivery states independently via `(harness_id, host_session_id, child_id_opt)`.
