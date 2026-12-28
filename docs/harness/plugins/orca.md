# Orca Companion Plugin

- **v0.1.0 Verification Tier:** `Live E2E + Contract` (Tier-1 priority)
- **Hookah Reference:** `crates/harness/src/plugins/orca/{mod.rs,plugin/orca-plugin.json}`, `docs/setup/plugins/orca.md`

Orca (`>= 1.4.248`) is a desktop orchestrator that launches coding agents (Antigravity CLI, Codex CLI, Claude Code, Qoder, Kimi Code, opencode, ZCode, and others) inside managed git worktrees. It has no agent hook protocol of its own, so `skill-issue` uses the same two-layer model as Hookah:

1. **Inline skill activation comes from the hosted agent's hooks.** Run `skill-issue setup <harness>` for each agent Orca runs inside a worktree.
2. **The Orca plugin adds cross-worktree observability and quick controls.** It ships embedded in the `skill-issue` binary (`skill-issue plugin orca --out <dir>`), never mutates source code, and invokes the `skill-issue` CLI binary.

## Manifest & Least-Privilege Capabilities

Based directly on Hookah's verified `manifestVersion: 2` (`orca-plugin.json`), validated with `orca plugin validate`:

```json
{
  "manifestVersion": 2,
  "id": "skill-issue",
  "name": "skill-issue",
  "version": "0.1.0",
  "description": "Shows active session skills, routing reasons, scores, token savings, and hook health for the focused project.",
  "engines": { "orca": ">=1.4.248" },
  "execution": "trusted-worker",
  "pluginApi": 1,
  "main": "src/worker.ts",
  "capabilities": [
    { "kind": "workspace:read" },
    { "kind": "agent:read" },
    { "kind": "notifications:show" },
    { "kind": "settings:own" }
  ],
  "contributes": {
    "panels": [
      { "id": "skill-issue", "title": "skill-issue", "entry": "src/panel.tsx", "ui": "components" }
    ],
    "commands": [
      { "id": "skill-issue.doctor", "title": "skill-issue: run doctor for this worktree", "when": "workspace" },
      { "id": "skill-issue.setup", "title": "skill-issue: set up hooks for this worktree", "when": "workspace" },
      { "id": "skill-issue.status", "title": "skill-issue: show local worktree status", "when": "workspace" }
    ],
    "events": [
      { "on": "agent.status.changed" },
      { "on": "workspace.changed" },
      { "on": "workspace.created" },
      { "on": "workspace.removed" }
    ],
    "hooks": [{ "event": "agent.launch.before" }],
    "statusBarItems": [
      { "id": "status", "text": "skill-issue", "command": "skill-issue.status" }
    ]
  }
}
```

It does **not** request terminal input access, agent launching, workspace mutation, or terminal output reading.

### Coexistence with Hookah

- Distinct plugin ID (`"skill-issue"` alongside `"hookah"`) and export directory (`~/.skill-issue-orca-plugin` alongside `~/.hookah-orca-plugin`).
- Default `setup` setting is **`suggest`** (shows a one-time notification; never edits tracked repo files unasked).
- `agent.launch.before` is strictly local-only, never blocks or delays launch beyond Orca's 2-second fail-open limit, and never runs SSH or modifies remote/WSL repositories automatically.

## Sidebar & Control UI Scope

The sidebar panel (`src/panel.tsx`, `ui: "components"`) follows the focused Orca workspace and reads `skill-issue` CLI JSON output.

### Multi-Agent Session Selection

Because multiple coding agents (or subagents) can run concurrently inside one Orca worktree, the panel MUST display an explicit **active session selector** keyed by `(harness_id, host_session_id, child_id_opt)` (populated from reported session state, never guessed from `cwd`):

- When exactly one session is active in the focused worktree, it is pre-selected and its full identity badge (`harness` + short session ID + optional child ID) is shown in the header.
- When multiple sessions share a worktree, the selector lists each session distinctly with last-event timestamp and standing so the operator explicitly selects one before acting.
- **Session-mutating controls (`load`, `pin`, `mute`) are enabled only when a concrete session ID is selected** and pass that exact `(harness_id, host_session_id, child_id_opt)` to the CLI.

| View / Control | Data & Action |
| --- | --- |
| **Session & Status Bar** | Focused worktree's selected session skills, delivery standing (`recommended`, `delivered`, `stale`, `unknown`), **per-skill routing reasons**, and quick status tooltip across local worktrees (mirroring Hookah's 12-worktree tooltip summary) |
| **Scores & Token Savings** | Relevance/coherence scores **paired with per-skill routing reasons**, abstentions, and end-to-end token savings breakdown (static catalog vs recommendations + loads + scorer overhead) |
| **Health & Library** | `~/.agents` index health, missing/broken symlinks, live scorer reachability and pin readiness (`SYSTEMONE_MODEL_URL` / `SYSTEMONE_MODEL_PIN`), and coexistence status with Hookah/ORCA/Horon hooks |
| **Quick Actions** | `load`, `pin`, or `mute` a skill **for the selected session ID**, run `skill-issue doctor`, and trigger `skill-issue setup <harness> --scope project` |
| **Worktrees & Settings** | Cross-worktree status view and plugin settings (binary path, `suggest`/`auto`/`off` setup mode, timeout, optional WSL distro mapping, optional remote SSH host mapping) |

## Remote SSH & WSL Worktrees

Inheriting Hookah's transport safeguards:

- **Connected SSH hosts (`ssh:*`) and paired Orca environments:** Resolve via `orca host list --json` (cached 30 s, 8 s timeout) or explicit `hostId=sshTarget` overrides. Execute non-interactive `ssh -o BatchMode=yes -o ConnectTimeout=10` with POSIX-single-quoted paths and OpenSSH connection multiplexing on POSIX (`ControlMaster=auto`, `ControlPersist=60`, private `0700` `ControlPath`). Verify reported `root` matches the remote worktree path before rendering.
- **Paired WSL server (Windows):** Off by default. When configured (`wslDistro` setting), invokes `orca worktree list --json` inside the distro via `wsl.exe --exec` without shell interpolation, matches strictly by exact workspace ID, and verifies returned `root`.
- **Failure isolation:** Offline remote hosts are cached briefly so local status-bar refreshes never stall.

## Setup & Verification

```sh
skill-issue plugin orca --out ~/.skill-issue-orca-plugin
orca plugin install ~/.skill-issue-orca-plugin
```

Review the capability list and approve the printed fingerprint command. For local development:

```sh
orca plugin dev load ~/.skill-issue-orca-plugin
```

After upgrading `skill-issue`, regenerate the folder and re-run `orca plugin install` so plugin and binary versions match.

## Limitations

- The plugin does not inject skill recommendations directly into hosted agent prompts; each hosted agent relies on its own `skill-issue` hooks or MCP tools.
- Remote SSH requires passwordless key-based authentication (`BatchMode=yes`) and `skill-issue` installed on the remote host.
- Standalone ZCode CLI launched by Orca reads user-scope hooks (`~/.zcode/cli/config.json`), not project hooks; the plugin notifies the user instead of modifying user config.
- Exact `skill-issue` CLI JSON subcommand schemas are owned by the core architecture spec; keep plugin worker calls aligned with shipped CLI flags.
