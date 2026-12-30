# Antigravity CLI (`agy`) Hook Contract

- **v0.1.0 Verification Tier:** `Live E2E + Contract` (Tier-1 priority)
- **Hookah Reference:** `crates/harness/src/hooks/antigravity/{mod,payload}.rs`, `crates/setup/src/target.rs:87-95`, `crates/setup/src/merge/agent_hooks/antigravity.rs`, `crates/cli/src/hooks/antigravity.rs:22`, `docs/setup/hooks/cli/antigravity/index.md`
- **Official Upstream Ref:** `https://antigravity.google/docs/hooks`

## Config Paths & Complete Named Hook Group

| Scope | Path | Format |
| --- | --- | --- |
| Project | `.agents/hooks.json` | JSON grouped by owner key (`"hookah"`, `"skill-issue"`) |
| User | `~/.gemini/config/hooks.json` | JSON shared across Antigravity surfaces |

Choose one scope per workspace to avoid duplicate hook invocations. Restart `agy` after setup and run `/hooks` to inspect active registrations.

Antigravity uses **two distinct registration shapes** inside a named hook group (grounded in Hookah's `crates/setup/src/merge/agent_hooks/antigravity.rs:139-154` and `crates/setup/src/target.rs:87-95`):

- `SessionStart`, `PreInvocation`, and `Stop` use **direct command handler objects**.
- `PostToolUse` (and `PreToolUse` if registered) uses a **`{ "matcher": ..., "hooks": [...] }` wrapper**.

Coexistence: `skill-issue` writes exclusively under its own top-level `"skill-issue"` group key in `hooks.json` and leaves `"hookah"` and any other user/Horon groups untouched.

### Complete Hookah-Verified Named Group Shape

```json
{
  "skill-issue": {
    "SessionStart": [
      {
        "type": "command",
        "command": "skill-issue hook antigravity",
        "timeout": 30
      }
    ],
    "PostToolUse": [
      {
        "matcher": "^(write_file|edit_file|write_to_file|replace_file_content|multi_replace_file_content|run_command)$",
        "hooks": [
          {
            "type": "command",
            "command": "skill-issue hook antigravity",
            "timeout": 30
          }
        ]
      }
    ],
    "PreInvocation": [
      {
        "type": "command",
        "command": "skill-issue hook antigravity",
        "timeout": 10
      }
    ],
    "Stop": [
      {
        "type": "command",
        "command": "skill-issue hook antigravity",
        "timeout": 120
      }
    ]
  }
}
```

### Verified Timeout Budget

Grounded in Hookah's `crates/setup/src/target.rs:87-95`, `crates/setup/src/merge/agent_hooks/antigravity.rs:146-152`, and `crates/cli/src/hooks/antigravity.rs:22`:

| Event | Hookah Registered Timeout | Internal Budget |
| --- | --- | --- |
| `SessionStart` | `30 s` | — |
| `PostToolUse` | `30 s` | — |
| `PreInvocation` | `10 s` | **`3.5 s`** (`ANTIGRAVITY_SCAN_BUDGET = 3_500 ms`) |
| `Stop` | `120 s` | — |

For `skill-issue`, keep `PreInvocation` foreground scoring strictly inside the configured latency budget (well within the `10 s` timeout) and fail open to `{}` before the host timeout fires.

## Verified Stdin JSON Fields (from Hookah `antigravity/payload.rs`)

Antigravity payloads use `camelCase` keys (Hookah also accepts `snake_case` aliases for `hook_event_name`, `tool_call`, and `continuation_active`).

### Top-Level Fields

| Field | Type | Notes |
| --- | --- | --- |
| `hookEventName` | `string` | Dispatched values: `SessionStart`, `PreInvocation`, `PostToolUse`, `Stop`. Explicitly **ignored**: `PostInvocation`, `PreToolUse` |
| `conversationId` | `string` | Required stable session identifier (see eligibility gates below) |
| `workspacePaths` | `string[]` | Absolute workspace roots in order (relative/duplicate entries dropped) |
| `cwd` | `string` | Fallback workspace root when `workspacePaths` has no absolute paths |
| `modelName` / `model` | `string` | `modelName` preferred, `model` fallback |
| `transcriptPath` | `string` | Optional transcript path (resolved against primary root) |
| `lastUserInput` | `string` | User prompt text associated with the current turn |
| `toolCall` | `{ name, args }` | Tool invocation metadata on `PostToolUse` (see `toolCall.args` below) |
| `stepIdx` | `number` | Legacy fallback discriminator for `PostToolUse` |
| `invocationNum` | `number` | Legacy fallback discriminator for `PreInvocation` |
| `executionNum` | `number` | Legacy fallback discriminator for `Stop` |
| `fullyIdle` | `boolean` | Must be `true` for eligible `Stop` |
| `terminationReason` | `string` | Eligible `Stop` values: `"model_stop"` or `"NO_TOOL_CALL"` |
| `continuationActive` | `boolean` | Post-eligibility loop guard on `Stop` (`false` eligible for continuation; `true` stops looping) |
| `error` | `string` | Non-empty `error` causes `PostToolUse` → `Ignore` and `Stop` → ineligible |

### `toolCall.args` Fields (`antigravity/payload.rs:90-108`)

Hookah deserializes `toolCall.args` with `#[serde(rename_all = "PascalCase")]` plus explicit aliases:

| Canonical Field | Accepted Aliases | Used For |
| --- | --- | --- |
| `TargetFile` | `targetFile`, `target_file` | Primary file path for `write_to_file`, `replace_file_content`, `multi_replace_file_content` |
| `Path` | `path` | Fallback file path for `write_file`, `edit_file` |
| `CommandLine` | `commandLine`, `command_line` | Shell command string for `run_command` |
| `Cwd` | `cwd`, `WorkingDirectory`, `workingDirectory`, `working_directory` | Shell working directory override for `run_command` |
| `IsArtifact` | `isArtifact`, `is_artifact` | Boolean (`default: false`); `true` triggers `artifact_edit` in `classify_edit` |
| `ArtifactMetadata` | `artifactMetadata`, `artifact_metadata` | `Option<serde_json::Value>`; any non-null JSON value triggers `artifact_edit` in `classify_edit` |

Recognized `toolCall.name` values in Hookah: `write_file`, `edit_file`, `write_to_file`, `replace_file_content`, `multi_replace_file_content`, and `run_command`. `view_file` is explicitly ignored in Hookah's tests.

### Dispatch & Eligibility Gates (`antigravity/payload.rs:175-329`)

- **`SessionStart`, `PreInvocation`, and `PostToolUse` (`with_context` gate):** Require **both** a non-empty `conversationId` **and** at least one absolute workspace root (`workspacePaths` or fallback `cwd`). Missing either yields `Event::Ignore` (`missing_session` / `missing_roots`).
- **`PostToolUse` dispatch (`classify_tool`):** Drop a non-empty `error` (`tool_error`) or absent `toolCall` (`missing_tool_call`) before dispatch. `run_command` goes directly to `classify_shell`, which requires a nonblank `CommandLine` and resolves the working directory. The other tools go to `classify_edit`.
- **Edit eligibility (`classify_edit`):** This branch alone checks `IsArtifact == true` or non-null `ArtifactMetadata` and returns `artifact_edit` when either matches. It then checks the edit tool allowlist and resolves `TargetFile` or `Path`. The normalized file must be under a workspace root. Use the deepest matching root, or return `Event::Ignore` with `outside_workspace` if none matches.
- **`Stop` (`classify_stop` gate):** Always parsed as `Event::Stop { eligible, continuation_active }`, with `eligible: false` when:
  1. `conversationId` is empty/missing (`drop_reason: "missing_session"`),
  2. `fullyIdle != true` (`"not_fully_idle"`),
  3. `terminationReason` is not `"model_stop"` or `"NO_TOOL_CALL"` (`"ineligible_termination_reason"`), or
  4. `error` is non-empty (`"stop_error"`).
- **`continuationActive` controls post-eligibility response:** Once `Stop` is `eligible: true`, `continuationActive == false` allows one continuation (`{"decision":"continue","reason":"..."}`), while `continuationActive == true` stops looping and returns `{"decision":"allow"}` with remaining warnings on stderr. Older payloads without `continuationActive` fall back to a prompt-scoped continuation claim.

### Sample Payloads (Hookah Test Fixtures)

`SessionStart`:

```json
{
  "conversationId": "s",
  "workspacePaths": ["/w"],
  "hookEventName": "SessionStart",
  "modelName": "gemini-4-neon-low"
}
```

`PreInvocation`:

```json
{
  "conversationId": "s",
  "workspacePaths": ["/w"],
  "hookEventName": "PreInvocation",
  "invocationNum": 0,
  "lastUserInput": "review this change"
}
```

`PostToolUse` (edit):

```json
{
  "conversationId": "s",
  "workspacePaths": ["/w"],
  "hookEventName": "PostToolUse",
  "toolCall": { "name": "edit_file", "args": { "Path": "/w/src/lib.rs" } }
}
```

`Stop`:

```json
{
  "conversationId": "s",
  "workspacePaths": ["/w"],
  "hookEventName": "Stop",
  "executionNum": 0,
  "fullyIdle": true,
  "terminationReason": "NO_TOOL_CALL",
  "continuationActive": false
}
```

## Verified Stdout JSON & Exit Codes (from Hookah `antigravity/mod.rs`)

All responses exit **`0`**. Antigravity uses strict **`protojson`** shapes on stdout; runtime warnings go to stderr only.

| Scenario | Exit | Stdout JSON | Stderr |
| --- | --- | --- | --- |
| Silent ack (`PostToolUse`, `PreInvocation` with nothing queued) | `0` | `{}` | *(optional warnings)* |
| `SessionStart` anti-bypass policy injection | `0` | `{"injectSteps":[{"systemMessage":{"systemMessage":"<policy>"}}],"terminationBehavior":""}` | *(optional one-time update notice)* |
| `PreInvocation` context injection | `0` | `{"injectSteps":[{"systemMessage":{"systemMessage":"<text>"}}],"terminationBehavior":""}` | *(optional warnings)* |
| `Stop` allow / pass / ineligible / repeat | `0` | `{"decision":"allow"}` | *(optional warnings)* |
| `Stop` continue (first eligible failure only — Hookah reference) | `0` | `{"decision":"continue","reason":"<text>"}` | *(optional warnings)* |

## Diagnostic Tracing

Hookah supports non-intrusive tracing via `HOOKAH_HOOK_TRACE` (either a `.jsonl` path or `stderr`/`1`). `skill-issue` mirrors this with a fail-open trace option (never polluting protocol stdout) logging `ts_ns`, `hookEventName`, `event`, `session`, `roots`, `decision`, and `reason`.

## `skill-issue` Dynamic Skill Mapping & Verified Gaps

| Capability | Status | Evidence & Notes |
| --- | --- | --- |
| `PreInvocation` push injection | `verified` in Hookah | Strongest push channel across all 11 harnesses: `lastUserInput` carries the prompt and `injectSteps` delivers compact recommendations right before model inference, once per batch (`10 s` timeout, `3.5 s` scan budget) |
| `SessionStart` initialization | `verified` in Hookah | Provides `conversationId`, `workspacePaths`, and `modelName` (`30 s` timeout) |
| Native `SKILL.md` read observation | **`unknown`** | Hookah explicitly ignores `view_file` in `antigravity/payload.rs` tests. Native read tool name(s), args, error semantics, and full/untruncated content guarantees must be verified live before marking native reads `delivered` |
| `PreCompact` / compaction event | **`unverified in Hookah`** | Not present in `antigravity/payload.rs` |
| `Stop` loop guard | `verified` in Hookah | `continuationActive` (post-eligibility) with prompt-scoped fallback (`120 s` timeout) |
| MCP registration & session binding | **`unknown` binding** | Direct session token forwarding from `agy` into a persistent `skill-issue mcp` stdio process is unverified in Hookah. Never infer `session_id` from `cwd`; unbound pulls report `unbound_load` |
