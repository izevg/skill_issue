# Codex CLI Hook Contract

- **v0.1.0 Verification Tier:** `Live E2E + Contract` (Tier-1 priority)
- **Hookah Reference:** `crates/harness/src/hooks/codex/{payload,response}.rs`, `docs/setup/hooks/cli/codex.md`
- **Official Upstream Ref:** `https://developers.openai.com/codex/hooks` (read by Hookah on 2026-11-17; redirects to `learn.chatgpt.com/docs/hooks`)

## Config Paths & Registration

| Scope | Path | Format |
| --- | --- | --- |
| Project (primary) | `.codex/config.toml` | TOML `[[hooks.<Event>]]` (preserves comments/formatting) |
| User (primary) | `~/.codex/config.toml` | TOML `[[hooks.<Event>]]` |
| Project (alternative JSON) | `.codex/hooks.json` (trusted project only) | JSON `{"hooks": {"<Event>": [...]}}` |
| User (alternative JSON) | `$CODEX_HOME/hooks.json` (defaults to `~/.codex/hooks.json` on macOS/Linux or `%USERPROFILE%\.codex\hooks.json` on Windows) | JSON `{"hooks": {"<Event>": [...]}}` |

Codex runs hook commands through the shell on POSIX and `%COMSPEC% /C "<command>"` (`cmd.exe`) on Windows (Hookah writes forward-slash `hookah.exe` paths, quoted when containing spaces; `commandWindows` exists upstream as an optional override).

After setup, restart Codex and run `/hooks` to review and trust new hooks.

### Target `skill-issue` Registration vs Hookah Fixture

Hookah registers `SessionStart`, `PostToolUse`, and `Stop`. For `skill-issue`, the **target** registration adds `UserPromptSubmit` (upstream-documented; **requires live E2E verification before claiming push delivery**):

```toml
[[hooks.SessionStart]]
matcher = "startup|resume|clear|compact|fork"

[[hooks.SessionStart.hooks]]
type = "command"
command = "$HOME/.local/bin/skill-issue hook codex"
timeout = 30

[[hooks.UserPromptSubmit]]

[[hooks.UserPromptSubmit.hooks]]
type = "command"
command = "$HOME/.local/bin/skill-issue hook codex"
timeout = 10

[[hooks.PostToolUse]]
matcher = "^(apply_patch|Bash|shell|exec_command)$"

[[hooks.PostToolUse.hooks]]
type = "command"
command = "$HOME/.local/bin/skill-issue hook codex"
timeout = 30

[[hooks.Stop]]

[[hooks.Stop.hooks]]
type = "command"
command = "$HOME/.local/bin/skill-issue hook codex"
timeout = 120
```

> **Hookah baseline fixture:** Hookah's own `config.toml` registers `SessionStart` with `matcher = "startup|resume"` (not `compact`/`fork`), omits `UserPromptSubmit`, and uses `timeout = 30` for `SessionStart`/`PostToolUse` and `timeout = 120` for `Stop`. On coexistence: `skill-issue` appends only its own `[[hooks.<Event>]]` tables targeting `skill-issue hook codex` and never alters Hookah or Horon entries.

## Verified Stdin JSON Fields (from Hookah `codex/payload.rs` + Upstream `UserPromptSubmit`)

Fields parsed by Hookah across `SessionStart`, `PostToolUse`, and `Stop`:

| Field | Type | Notes |
| --- | --- | --- |
| `hook_event_name` | `string` | `SessionStart`, `PostToolUse`, `Stop` (plus upstream `UserPromptSubmit`) |
| `session_id` | `string` | Present on every documented payload |
| `cwd` | `string` | Absolute working directory (`Stop` requires absolute `cwd`) |
| `model` | `string` | Active model identifier |
| `transcript_path` | `string \| null` | Optional transcript path (resolved against absolute `cwd`) |
| `tool_name` | `string` | Hookah handles `apply_patch`, `Bash`, `shell`, `exec_command` |
| `tool_input` | `object` | `command` (or `patch` fallback for `apply_patch`), `cmd` (`exec_command`), `workdir` |
| `stop_hook_active` | `boolean` | Loop guard on `Stop` |

### Target `UserPromptSubmit` Wire Contract (Upstream-Documented; Not Parsed in Hookah)

Codex ignores `matcher` for `UserPromptSubmit`. An enabled, trusted hook runs on every user prompt submission. [Codex hooks reference](https://learn.chatgpt.com/docs/hooks#userpromptsubmit)

| Stdin Field | Type | Meaning |
| --- | --- | --- |
| `session_id` | `string` | Codex session identifier |
| `transcript_path` | `string \| null` | Transcript path when available |
| `cwd` | `string` | Session working directory |
| `hook_event_name` | `string` | `UserPromptSubmit` |
| `model` | `string` | Active model identifier |
| `permission_mode` | `string` | Current permission mode (`default`, `acceptEdits`, `plan`, `dontAsk`, or `bypassPermissions`) |
| `turn_id` | `string` | Active turn identifier for this event |
| `prompt` | `string` | Submitted user prompt for this event |

This is a complete `UserPromptSubmit` request on stdin.

```json
{
  "session_id": "ses_1",
  "transcript_path": null,
  "cwd": "/w/app",
  "hook_event_name": "UserPromptSubmit",
  "model": "gpt-5",
  "permission_mode": "default",
  "turn_id": "turn_1",
  "prompt": "Review the session routing changes."
}
```

For non-blocking context injection, the hook exits `0` with this stdout JSON.

```json
{
  "hookSpecificOutput": {
    "hookEventName": "UserPromptSubmit",
    "additionalContext": "Compact skill-issue recommendations for this turn."
  }
}
```

- Upstream docs also note plain-text exit-0 stdout is treated as extra developer instructions and exit code `2` blocks the prompt. **`skill-issue` MUST emit JSON (or empty stdout on abstention), never exit `2`**, and **MUST complete live E2E verification on the target Codex CLI version before claiming `UserPromptSubmit` push delivery.**

### Target `SessionStart` `source` Handling (Compaction & Forks)

Upstream Codex docs list `source` matcher values `startup`, `resume`, `clear`, `compact`, and `fork`:

| `source` | `skill-issue` Target Handling |
| --- | --- |
| `startup` / `resume` | Initialize or re-attach session context for `(codex, session_id, null)` |
| `clear` | Reset active session context and previously recommended/delivered state |
| `compact` | Mark prior `delivered` skill entries `stale` so relevant skills can be re-evaluated after compaction |
| `fork` | Start a distinct context generation keyed to the forked `session_id` without mutating the parent session |

### Sample Payloads (Hookah Test Fixtures)

`SessionStart`:

```json
{
  "session_id": "ses_1",
  "cwd": "/w/app",
  "hook_event_name": "SessionStart",
  "source": "startup"
}
```

`PostToolUse` (`apply_patch`):

```json
{
  "session_id": "s",
  "turn_id": "t",
  "transcript_path": null,
  "cwd": "/w/app",
  "hook_event_name": "PostToolUse",
  "model": "gpt-5",
  "permission_mode": "default",
  "tool_name": "apply_patch",
  "tool_use_id": "call_1",
  "tool_input": { "command": "*** Begin Patch\n*** Update File: src/main.rs\n*** End Patch" },
  "tool_response": "Success"
}
```

`Stop`:

```json
{
  "session_id": "s",
  "turn_id": "t",
  "cwd": "/w/app",
  "hook_event_name": "Stop",
  "model": "gpt-5",
  "stop_hook_active": true,
  "last_assistant_message": null
}
```

## Verified Stdout JSON & Exit Codes (from Hookah `codex/response.rs`)

All Codex Hookah responses use **exit code `0`** and JSON on stdout (or empty stdout for silent pass/ignore). Codex requires valid JSON on stdout for `Stop` whenever anything is printed.

| Scenario | Exit | Stdout JSON | Stderr |
| --- | --- | --- | --- |
| Silent pass / `Ignore` | `0` | *(empty)* | *(empty)* |
| `SessionStart` / `source="compact"` anti-bypass policy injection | `0` | `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"..."}}` | *(optional one-time update notice)* |
| Non-blocking context (`PostToolUse` advisory or rewrite) | `0` | `{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"..."}}` | *(empty)* |
| Non-blocking prompt push (`UserPromptSubmit` — **target, requires live E2E**) | `0` | `{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"..."}}` | *(empty)* |
| Blocking feedback (`PostToolUse` fail or `Stop` fail with `stop_hook_active == false` — Hookah reference) | `0` | `{"decision":"block","reason":"..."}` | *(empty)* |
| Repeat `Stop` fail (`stop_hook_active == true`) | `0` | `{"systemMessage":"..."}` | *(empty)* |
| `Degraded` verdict / runtime warning | `0` | `{"systemMessage":"..."}` (`SessionStart` uses stderr) | *(empty / warning)* |

`skill-issue` handles scorer degradation and other runtime hook failures with exit `0`, empty stdout, and a stderr diagnostic as specified in the [fail-open contract](../../protocol.md#fail-open-timeout--error-contract).

## `skill-issue` Dynamic Skill Mapping & Verified Gaps

| Capability | Status | Evidence & Notes |
| --- | --- | --- |
| `SessionStart` (`startup\|resume\|clear\|compact\|fork`) | `verified` matchers in upstream docs (`startup\|resume` tested in Hookah) | Target handles `compact` (`stale`) and `fork` (new session generation); requires live E2E confirmation |
| `UserPromptSubmit` (`additionalContext` push) | **`upstream-documented; requires live E2E`** | `codex/payload.rs` ignores `UserPromptSubmit` (`Invocation::Ignore`). Wire contract (`prompt`, `turn_id`, exit-0 `hookSpecificOutput.additionalContext`) is upstream-documented and must pass live E2E before claiming delivery |
| `PostToolUse` `additionalContext` | `verified` in Hookah | Safe non-blocking injection channel (`hookSpecificOutput.additionalContext`); `skill-issue` must **not** emit `decision: "block"` for skill recommendations |
| Native `SKILL.md` read observation | **`unknown`** | Hookah explicitly ignores `Read` in `codex/payload.rs` tests. Native read tool name, `tool_input` field, and verified full/untruncated `tool_response` semantics (rejecting ranged/partial reads) must be live-verified before marking native reads `delivered` |
| `Stop` loop guard | `verified` in Hookah | `stop_hook_active` prevents repeat continuations |
| MCP registration & session binding | **`unknown` binding** | Codex supports stdio MCP servers, but exact per-conversation session token forwarding into a long-lived `skill-issue mcp` process is unverified in Hookah. Never infer `session_id` from `cwd`; unbound pulls report `unbound_load` |
| Upstream caveats | `documented` | Community reports note intermittent `apply_patch` hook firing in some versions (upstream issue #16732); `async: true` hooks are unsupported in Hookah |
