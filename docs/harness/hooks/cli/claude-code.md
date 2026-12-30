# Claude Code Hook Contract

- **v0.1.0 Verification Tier:** `Contract + Fixture + Setup`
- **Hookah Reference:** `crates/harness/src/hooks/claude/{payload,response}.rs`, `docs/setup/hooks/cli/claude-code.md`
- **Official Upstream Ref:** `https://code.claude.com/docs/en/hooks`

## Config Paths & Registration

| Scope | Path | Format |
| --- | --- | --- |
| Project | `.claude/settings.json` | JSON `{"hooks": {"<Event>": [...]}}` |
| User | `~/.claude/settings.json` | JSON `{"hooks": {"<Event>": [...]}}` |

On Windows, Claude Code executes hook commands via Git Bash (falling back to PowerShell if Git Bash is absent), so Hookah writes forward-slash `hookah.exe` paths to prevent backslash escaping issues. Prefer `$HOME` over `~` in shell commands.

After setup, restart Claude Code or run `/hooks` to review and approve registrations.

### Hookah-Verified JSON Registration Shape

```json
{
  "hooks": {
    "SessionStart": [
      {
        "matcher": "startup|resume",
        "hooks": [{ "type": "command", "command": "skill-issue hook claude", "timeout": 30 }]
      }
    ],
    "PostModelSwitch": [
      {
        "hooks": [{ "type": "command", "command": "skill-issue hook claude", "timeout": 30 }]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit|NotebookEdit|Bash",
        "hooks": [{ "type": "command", "command": "skill-issue hook claude", "timeout": 30 }]
      }
    ],
    "Stop": [
      {
        "hooks": [{ "type": "command", "command": "skill-issue hook claude", "timeout": 120 }]
      }
    ],
    "SubagentStop": [
      {
        "hooks": [{ "type": "command", "command": "skill-issue hook claude", "timeout": 120 }]
      }
    ]
  }
}
```

## Verified Stdin JSON Fields (from Hookah `claude/payload.rs`)

| Field | Type | Notes |
| --- | --- | --- |
| `hook_event_name` | `string` | `SessionStart`, `PostModelSwitch`, `PostToolUse`, `Stop`, `SubagentStop` |
| `session_id` | `string` | Session identifier |
| `cwd` | `string` | Absolute working directory (`Stop`/`SubagentStop` require absolute `cwd`) |
| `model` / `to_model` | `string` | `to_model` preferred on `PostModelSwitch` |
| `transcript_path` | `string` | Parent session transcript path |
| `agent_id` | `string` | Present for subagents; path-safety checks (`/` , `\`, `..`) apply when **synthesizing** a missing transcript path (`claude/payload.rs:108`) |
| `agent_transcript_path` | `string` | Subagent transcript (never falls back to parent transcript) |
| `tool_name` | `string` | Hookah handles `Edit`, `Write`, `MultiEdit`, `NotebookEdit`, `Bash` |
| `tool_input` | `object` | `file_path` (`Edit`/`Write`/`MultiEdit`), `notebook_path` (`NotebookEdit`), `command` (`Bash`) |
| `stop_hook_active` | `boolean` | Loop guard on `Stop` / `SubagentStop` |

When `agent_transcript_path` is omitted for a subagent event with a valid `agent_id` and parent `transcript_path`, Hookah validates `agent_id` against `/`, `\`, and `..` before synthesizing `<project>/<session>/subagents/agent-<agent_id>.jsonl` (preserving a single `agent-` prefix). That check applies specifically to synthesized transcript paths (`claude/payload.rs:108`).

## Verified Stdout JSON & Exit Codes (from Hookah `claude/response.rs`)

| Scenario | Exit | Stdout JSON | Stderr |
| --- | --- | --- | --- |
| Silent pass / `Ignore` | `0` | *(empty)* | *(empty)* |
| `SessionStart` anti-bypass policy injection (including `source="compact"`) | `0` | `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"..."}}` (plus `"systemMessage":"..."` when a one-time update notice is claimed) | *(empty)* |
| `PreCompact` lifecycle acknowledgement | `0` | *(empty — advances generation; policy is injected on the post-compact `SessionStart`)* | *(empty)* |
| `SessionStart` baseline/degradation warning | `0` | *(empty)* | Baseline/degradation warning (`start_response`) |
| `SessionStart` update notice (`Notice::Update`, notice-only) | `0` | `{"systemMessage":"..."}` (user only; never model context) | *(optional baseline warning)* |
| `PostToolUse` non-blocking context | `0` | `{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"..."}}` | *(empty)* |
| `PostToolUse` fail / first `Stop` fail (Hookah blocking) | `2` | *(empty)* | Report text (shown to model) |
| Repeat `Stop` fail (`stop_hook_active == true`) | `0` | `{"systemMessage":"..."}` | *(empty)* |
| `PostToolUse` / `Stop` degraded or missing-tool notice | `0` | `{"systemMessage":"..."}` (user only; never model context) | *(empty)* |

Claude Code caps hook output (`additionalContext`, `systemMessage`) at **10,000 characters** (per Hookah's `docs/setup/hooks/cli/claude-code.md`).

## `skill-issue` Dynamic Skill Mapping & Verified Gaps

| Capability | Status | Evidence & Notes |
| --- | --- | --- |
| `SessionStart` (`startup\|resume`) | `verified` in Hookah | Initializes session context; `systemMessage` stays user-only |
| `PostModelSwitch` | `verified` in Hookah | Updates session model hint (`to_model`) without triggering recommendation spam |
| `UserPromptSubmit` | **`unverified in Hookah`** | `claude/payload.rs` explicitly ignores `UserPromptSubmit` in unit tests; verify stdin/stdout schema against current Claude Code docs before enabling |
| `PreCompact` | **`unverified in Hookah`** | Not implemented or verified in Hookah |
| `PostToolUse` `additionalContext` | `verified` in Hookah | Safe non-blocking injection channel (`skill-issue` uses exit `0`, never exit `2`) |
| Native `SKILL.md` read observation | **`unknown`** | Hookah explicitly ignores `Read` in `claude/payload.rs` tests. Error/truncation flags on `Read` responses require live verification |
| Subagent isolation | `verified` in Hookah | `SubagentStop`, `agent_id`, and `agent_transcript_path` distinguish subagents from parent sessions |
| MCP session binding | **`unknown`** | No verified host session token forwarded to long-lived stdio MCP processes in Hookah |
