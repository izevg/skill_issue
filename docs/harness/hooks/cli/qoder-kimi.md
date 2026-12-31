# Qoder CLI & Kimi Code Hook Contracts

Both harnesses are in `skill-issue` v0.1.0 tier **`Contract + Fixture + Setup`**. Where current upstream documentation exposes newer fields beyond Hookah's audited fixtures, those additions are clearly labeled **`upstream-documented`** and remain **untested live** until verified on the target CLI build.

---

## Qoder CLI

- **Hookah Reference:** `crates/harness/src/hooks/qoder/{payload,response}.rs`, `docs/setup/hooks/cli/qoder.md`
- **Official Upstream Ref:** `https://docs.qoder.com/cli/hooks`, `https://docs.qoder.com/cli/hooks-reference` (Hookah baseline read on 2026-11-17; updated upstream fields noted below)

### Config Paths & Registration

| Scope | Path | Format |
| --- | --- | --- |
| Project | `.qoder/settings.json` (`.qoder/settings.local.json` also supported upstream) | JSON `{"hooks": {"<Event>": [...]}}` |
| User | `~/.qoder/settings.json` | JSON `{"hooks": {"<Event>": [...]}}` |

Hookah's matcher-free `SessionStart` fixture (retained as baseline; upstream docs now also list `SessionStart` matchers `startup`, `resume`, `clear`, `new`, `compact`):

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "$HOME/.local/bin/skill-issue hook qoder", "timeout": 30 }] }
    ],
    "PostToolUse": [
      {
        "matcher": "Write|Edit|Bash",
        "hooks": [{ "type": "command", "command": "$HOME/.local/bin/skill-issue hook qoder", "timeout": 30 }]
      }
    ],
    "Stop": [
      { "hooks": [{ "type": "command", "command": "$HOME/.local/bin/skill-issue hook qoder", "timeout": 120 }] }
    ]
  }
}
```

Windows shell selection is undocumented upstream; Hookah uses drive-qualified forward-slash paths quoted only when containing whitespace. `$HOME` expansion in hook commands was not verified upstream (prefer absolute paths when uncertain).

### Stdin JSON Fields (`qoder/payload.rs` + Upstream Notes)

| Field | Type | Notes |
| --- | --- | --- |
| `hook_event_name` | `string` | `SessionStart`, `PostToolUse`, `Stop` |
| `session_id` | `string` | Session identifier |
| `cwd` | `string` | Absolute working directory (`Stop` requires absolute `cwd`) |
| `model` | `string` | Payload-ready in Hookah and documented upstream; omitted during Hookah's earlier audit — **untested live on target version** |
| `transcript_path` | `string` | Optional transcript path |
| `tool_name` | `string` | Hookah handles `Write`, `Edit`, `Bash`, `Shell` |
| `tool_input` | `object` | `file_path` (documented for `Write`; assumed for `Edit`), `command` (`Bash`/`Shell`) |
| `stop_hook_active` | `boolean` | Loop guard on `Stop` |

### Stdout JSON & Exit Codes (`qoder/response.rs` + Upstream Notes)

| Scenario | Exit | Stdout JSON | Stderr |
| --- | --- | --- | --- |
| Silent pass / `Ignore` | `0` | *(empty)* | *(empty)* |
| `SessionStart` / `source="compact"` anti-bypass policy injection | `0` | `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"..."}}` | *(optional one-time update notice)* |
| `PostToolUse` advisory context injection (Hookah baseline) | `0` | `{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"..."}}` | *(empty)* |
| First `Stop` fail (Hookah blocking) | `2` | *(empty)* | Report injected into conversation |
| Repeat `Stop` fail (`stop_hook_active == true`) | `0` | *(empty)* | Summary warning |
| `Degraded` / warnings | `0` | *(empty)* | Warning text |
| User-facing UI message (**`upstream-documented`**, unused in Hookah) | `0` | `{"systemMessage":"..."}` | *(empty)* |

### `skill-issue` Capabilities & Gaps (Qoder)

- **Push channel (`PostToolUse`):** Advisory in Hookah via `hookSpecificOutput.additionalContext` (exit `0`). Upstream docs also describe post-action rejection feedback, which Hookah does not rely on and which is **untested live**.
- **`SessionStart` matchers:** Hookah's fixture omits `matcher`; current upstream docs list `startup`, `resume`, `clear`, `new`, and `compact` (**untested live** on target version).
- **`systemMessage` & `model`:** Documented upstream; Hookah does not emit `systemMessage` and historically observed omitted `model` — treat target-version behavior as **untested live**.
- **`UserPromptSubmit` / `PreCompact`:** **`unverified in Hookah`**.
- **Native `SKILL.md` read observation:** **`unknown`** (Hookah ignores `Read`; Qoder tools docs omit full/partial read parameters).
- **`SubagentStop`:** Not handled in Hookah.
- **MCP session binding:** **`unknown`** (unbound pulls report `unbound_load`).

---

## Kimi Code

- **Hookah Reference:** `crates/harness/src/hooks/kimi/{payload,response}.rs`, `docs/setup/hooks/cli/kimi.md`
- **Official Upstream Ref:** `https://www.kimi.com/code/docs/en/kimi-code-cli/customization/hooks.html` (beta upstream; Hookah baseline read on 2026-11-17; updated upstream fields noted below)

### Config Paths & Registration

| Scope | Path | Format |
| --- | --- | --- |
| Project | *(none — refused by setup)* | N/A |
| User | `~/.kimi-code/config.toml` | TOML `[[hooks]]` |

Hookah fixture (`Stop` deliberately kept **unregistered** in Hookah's fixture):

```toml
[[hooks]]
event = "SessionStart"
matcher = "startup|resume"
command = "$HOME/.local/bin/skill-issue hook kimi"
timeout = 30

[[hooks]]
event = "PostToolUse"
matcher = "Write|Edit|Shell"
command = "$HOME/.local/bin/skill-issue hook kimi"
timeout = 30
```

> **Strict schema constraint:** Each `[[hooks]]` table accepts **only** `event`, `matcher`, `command`, and `timeout` (`1`–`600` seconds). Any extra field causes Kimi Code config loading to fail.

### Stdin JSON Fields (`kimi/payload.rs` + Upstream Notes)

| Field | Type | Notes |
| --- | --- | --- |
| `hook_event_name` | `string` | `SessionStart`, `PostToolUse` (`Stop` is **unregistered/ignored in Hookah**) |
| `session_id` | `string` | Session identifier shared by the main agent and its subagents |
| `agent_id` | `string` on agent-scoped events | `"main"` for the main agent or the emitting subagent's own ID. **`upstream-documented`, pending live verification** |
| `cwd` | `string` | Absolute working directory |
| `model` | `string` | Payload-ready in Hookah and **`upstream-documented` on `SessionStart`**; omitted during Hookah's earlier audit — **untested live** |
| `transcript_path` | `string` | Optional transcript path |
| `tool_name` | `string` | Hookah handles `Write`, `Edit`, legacy `WriteFile`, `StrReplaceFile`, plus `Shell`, `Bash` |
| `tool_input` | `object` | `path` (not `file_path`) for built-in file tools; `command` for shell |
| `stop_hook_active` | `boolean` | **`upstream-documented`** loop guard on `Stop` continuation turns (not parsed in Hookah; `Stop` remains unregistered in Hookah's fixture) |

**Actor mapping (`upstream-documented`, pending live verification).** Agent-scoped events such as `PreToolUse`, `PostToolUse`, `TurnStarted`, and `Stop` share the same `session_id` and carry `agent_id`. Map `agent_id: "main"` to `(kimi, session_id, null)` and a subagent's own `agent_id` to `(kimi, session_id, agent_id)` as `child_id_opt`. `SessionStart`, `SessionEnd`, `SessionHeartbeat`, `SubagentStart`, and `SubagentStop` are session-level events and omit `agent_id`. Treat an absent actor field as no actor binding from that field. Each agent counts `turn_id` and `step` independently, so neither identifies the actor. [Kimi Code hook payload reference](https://www.kimi.com/code/docs/en/kimi-code-cli/customization/hooks.html#event-data-format)

### Stdout & Exit Codes (`kimi/response.rs`)

| Scenario | Exit | Stdout | Stderr |
| --- | --- | --- | --- |
| Silent pass / `Ignore` / `Stop` (unregistered in Hookah) | `0` | *(empty)* | *(empty)* |
| `SessionStart` anti-bypass policy injection | `0` | `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"..."}}` | *(optional one-time update notice)* |
| `PostToolUse` feedback / advisory (Hookah baseline) | `0` | Plain text (non-blocking; **`upstream-documented`** as possibly appended to model context — **disabled for `skill-issue` push pending live verification**) | *(empty)* |
| `Degraded` / warnings | `0` | *(empty)* | Warning text |

### `skill-issue` Capabilities & Gaps (Kimi Code)

- **`Stop` & `stop_hook_active`:** Upstream Kimi docs now document `stop_hook_active` on `Stop` continuation turns. However, Hookah's fixture keeps `Stop` **unregistered and ignored** because its earlier audit found no loop guard; target-version behavior is **`upstream-documented` and untested live**.
- **Plain-text stdout push disabled by default:** Because Kimi's `PostToolUse` emits plain text (not JSON) and upstream docs only say stdout "may be appended to context," `skill-issue` keeps Kimi plain-text push **disabled pending live delivery verification** (see [protocol.md](../../protocol.md#stdout--stderr-purity-contract-per-host-event-framing)).
- **`SessionStart.model`:** **`upstream-documented`**; untested live in Hookah.
- **`PostToolUse` payload fields:** Hookah parses `tool_input.path` for file tools and `tool_input.command` for shell tools. The upstream `agent_id` mapping above still needs target-version fixtures.
- **`SessionStart` `additionalContext` (`startup|resume`):** Supported per Kimi Code's hook specification on `SessionStart` (`startup|resume`); Kimi ignores `PreCompact` results (renderer-level `Compact` tests cover the adapter frame, not host-emitted compaction).
- **Native `SKILL.md` read observation:** **`unknown`** (Hookah ignores `Read`).
- **MCP session binding:** **`unknown`** (unbound pulls report `unbound_load`).
