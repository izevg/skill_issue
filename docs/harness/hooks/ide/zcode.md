# ZCode Hook Contract

- **v0.1.0 Verification Tier:** `Contract + Fixture + Setup`
- **Hookah Reference:** `crates/harness/src/hooks/zcode/{payload,response}.rs`, `docs/setup/hooks/zcode.md`
- **Official Upstream Ref:** `https://zcode.z.ai/en/docs/hooks`, `https://github.com/zai-org/ZCode/blob/main/apps/zcode-cli/docs/usage/09-hooks.md`

## Config Paths & Registration

| Scope | Path | Format |
| --- | --- | --- |
| Project | `.zcode/config.json` (or existing `zcode.json` when `.zcode/config.json` is absent) | JSON `{"hooks": {"enabled": true, "events": {...}}}` |
| User | `~/.zcode/cli/config.json` | JSON `{"hooks": {"enabled": true, "events": {...}}}` |

Hookah defaults to the `process` runner with an absolute executable path and separate `args` array (safe for spaces in paths). Timeouts use `timeoutMs` (milliseconds):

```json
{
  "hooks": {
    "enabled": true,
    "events": {
      "PostToolUse": [
        {
          "matcher": "Write|Edit|ApplyPatch|Bash",
          "hooks": [
            {
              "type": "process",
              "command": "/absolute/path/to/skill-issue",
              "args": ["hook", "zcode"],
              "timeoutMs": 30000
            }
          ]
        }
      ]
    }
  }
}
```

### Trust & CLI Caveats

- In ZCode Desktop, open **Settings → Hooks**, select the workspace, and click **Trust**. User-scope hooks require no separate trust prompt.
- In ZCode CLI, inspect project hooks with `zcode hooks trust review --workspace "$PWD" --json` and approve by digest.
- **ZCode 4.0.0 CLI caveat:** `--prompt` mode skips workspace hooks even after trust approval. Use `--scope user` for headless runs on that build.
- Orca launches the standalone ZCode CLI, which reads user hooks (`~/.zcode/cli/config.json`).
- Existing `hooks.enabled: false` is preserved by setup (never force-enabled).

## Verified Stdin JSON Fields (from Hookah `zcode/payload.rs`)

> **Deserialization warning:** ZCode emits both `snake_case` and alternate casing spellings in payloads. Hookah explicitly reads **only** the documented `snake_case` keys to avoid duplicate-key deserialization errors.

| Field | Type | Notes |
| --- | --- | --- |
| `hook_event_name` | `string` | `SessionStart`, `PostToolUse`, `Stop` |
| `session_id` | `string` | Session identifier |
| `cwd` | `string` | Absolute working directory (`Stop` requires absolute `cwd`) |
| `model` | `string` | Payload-ready in Hookah, currently omitted by ZCode upstream |
| `transcript_path` | `string` | Optional transcript path |
| `tool_name` | `string` | Hookah handles `Write`, `Edit`, `ApplyPatch`, `Bash`, `Shell` |
| `tool_input` | `object` | `file_path` (`Write`/`Edit`), `patch_text` (`ApplyPatch`), `command` (`Bash`/`Shell`) |
| `stop_hook_active` | `boolean` | Loop guard on `Stop` |

## Verified Stdout JSON & Exit Codes (from Hookah `zcode/response.rs`)

All responses exit **`0`**.

| Scenario | Exit | Stdout JSON | Stderr |
| --- | --- | --- | --- |
| Silent pass / `Ignore` | `0` | *(empty)* | *(empty)* |
| `SessionStart` anti-bypass policy injection | `0` | `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"..."}}` | *(optional one-time update notice)* |
| `PostToolUse` context injection (non-blocking) | `0` | `{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"..."}}` | *(empty)* |
| First `Stop` fail (Hookah blocking) | `0` | `{"decision":"block","reason":"..."}` | *(empty)* |
| Repeat `Stop` fail (`stop_hook_active == true`) | `0` | *(empty)* | Summary warning |
| `Degraded` / warnings | `0` | *(empty)* | Warning text |

## `skill-issue` Dynamic Skill Mapping & Verified Gaps

| Capability | Status | Evidence & Notes |
| --- | --- | --- |
| `PostToolUse` `additionalContext` | `verified` in Hookah | Non-blocking injection channel |
| `SessionStart` (`startup\|resume`) | `verified` in Hookah | Initializes session context |
| `UserPromptSubmit` / `PreCompact` | **`unverified in Hookah`** | Not implemented or verified in Hookah |
| Native `SKILL.md` read observation | **`unknown`** | Hookah handles only `Write`, `Edit`, `ApplyPatch`, `Bash`, `Shell` |
| Model metadata | **`omitted upstream`** | Payload-ready in Hookah, omitted by ZCode |
| MCP session binding | **`unknown`** | No verified session token forwarding to long-lived stdio MCP processes |
