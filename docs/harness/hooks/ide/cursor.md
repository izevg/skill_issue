# Cursor Hook Contract

- **v0.1.0 Verification Tier:** `Contract + Fixture + Setup`
- **Hookah Reference:** `crates/harness/src/hooks/cursor/{payload,response}.rs`, `docs/setup/hooks/ide/cursor.md`
- **Official Upstream Ref:** `https://cursor.com/docs/agent/hooks` (read by Hookah on 2026-11-17)

Covers both the Cursor IDE agent and `cursor-agent` CLI (`agent`). Note that the companion dashboard extension is documented separately in [VS Code / Cursor Plugin](../../plugins/vscode-cursor.md).

## Config Paths & Registration

| Scope | Path | Format |
| --- | --- | --- |
| Project | `.cursor/hooks.json` | JSON with required `"version": 1` (trusted workspaces only) |
| User | `~/.cursor/hooks.json` | JSON with required `"version": 1` |

Entries are flat arrays (no nested matcher-group wrapper) and `timeout` is in seconds:

```json
{
  "version": 1,
  "hooks": {
    "sessionStart": [{ "command": "skill-issue hook cursor", "timeout": 30 }],
    "afterFileEdit": [{ "command": "skill-issue hook cursor", "timeout": 30 }],
    "afterShellExecution": [{ "command": "skill-issue hook cursor", "timeout": 30 }],
    "postToolUse": [{ "command": "skill-issue hook cursor", "matcher": "^Shell$", "timeout": 30 }],
    "stop": [{ "command": "skill-issue hook cursor", "timeout": 120 }]
  }
}
```

On Windows, Cursor desktop runs hook commands through PowerShell (paths with spaces require `& 'C:\...\skill-issue.exe'`; untested in Hookah). Cloud agents run neither `sessionStart` nor user-level hooks.

## Verified Stdin JSON Fields (from Hookah `cursor/payload.rs`)

| Field | Type | Notes |
| --- | --- | --- |
| `hook_event_name` | `string` | `sessionStart`, `afterFileEdit`, `afterShellExecution`, `postToolUse`, `stop` |
| `conversation_id` | `string` | Preferred session ID (`cursor-agent` may omit it) |
| `session_id` | `string` | Fallback session ID (equals `conversation_id` on `sessionStart`) |
| `workspace_roots` | `string[]` | Absolute workspace roots (stop checks first root only) |
| `model` | `string` | Partial: `cursor-agent` may omit it |
| `transcript_path` | `string \| null` | Optional transcript path |
| `file_path` | `string` | Edited file path on `afterFileEdit` |
| `cwd` | `string` | Optional shell working directory |
| `command` | `string` | Shell command on `afterShellExecution` |
| `tool_name` / `tool_input` | `string` / `{ command }` | Used on `postToolUse` with `tool_name == "Shell"` |
| `status` | `string` | On `stop`: `"aborted"` and `"error"` are ignored |
| `loop_count` | `number` | On `stop`: follow-up counter (`> 0` suppresses second follow-up) |

## Verified Stdout JSON & Exit Codes (from Hookah `cursor/response.rs`)

All Hookah responses exit **`0`**. Exit code `2` only blocks pre-action hooks upstream.

| Scenario | Exit | Stdout JSON | Stderr |
| --- | --- | --- | --- |
| Silent pass / `Ignore` | `0` | *(empty)* | *(empty)* |
| `sessionStart` anti-bypass policy injection | `0` | `{"additional_context":"..."}` | *(optional one-time update notice)* |
| `afterFileEdit` (any outcome) | `0` | *(empty)* — **cannot reach model** | User-only Hooks output |
| `afterShellExecution` advisory | `0` | `{"additional_context":"..."}` (**unverified** for model delivery until live-tested on target Cursor build) | *(empty)* |
| `postToolUse` (`Shell`) advisory | `0` | `{"additional_context":"..."}` (verified in Hookah) | *(empty)* |
| First `stop` fail (`loop_count == 0`) | `0` | `{"followup_message":"..."}` (submitted as next user turn) | *(empty)* |
| Repeat `stop` fail (`loop_count > 0`) | `0` | *(empty)* | Summary warning |
| `Degraded` / warnings | `0` | *(empty)* | Warning text |

Note: `sessionStart` accepts `additional_context` upstream (documented as reaching the model), so Hookah keeps `sessionStart` silent on stdout to avoid polluting model context with baseline errors. For `skill-issue`, `sessionStart` `additional_context` is a candidate bootstrap hint channel once verified live.

## `skill-issue` Dynamic Skill Mapping & Verified Gaps

| Capability | Status | Evidence & Notes |
| --- | --- | --- |
| `afterFileEdit` model injection | **`unsupported`** | No documented output channel reaches the model (stderr is user-only) |
| `postToolUse` (`Shell`) `additional_context` | `verified` in Hookah | Non-blocking model context injection |
| `afterShellExecution` `additional_context` | **`unverified`** | Emitted by Hookah's shared `shell_response`, but model delivery of `afterShellExecution.additional_context` must be demonstrated live on the target Cursor build |
| `sessionStart` `additional_context` | `documented` upstream, **unused in Hookah** | Requires live verification before using for bootstrap hints |
| `UserPromptSubmit` / `PreCompact` | **`unverified in Hookah`** | Not parsed by Hookah |
| Native `SKILL.md` read observation | **`unknown`** | Non-shell `postToolUse` `tool_input` schema is undocumented upstream in Hookah's audit; must confirm full/untruncated reads before persisting `delivered` |
| `cursor-agent` parity | **`partial / unverified`** | Forum reports note omitted `conversation_id` and varying `stop` support across CLI builds; Windows `stop` `followup_message` has reported issues |
| MCP session binding | **`unknown`** | No verified session token forwarding into long-lived stdio MCP processes; unbound pulls report `unbound_load` |
