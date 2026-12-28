# Let Your Agent Install `skill-issue`

This procedure is written for an AI coding agent installing and configuring `skill-issue` inside its own harness, mirroring Hookah's `docs/setup/agents.md` workflow. Follow steps in order. Do **not** hand-edit harness config files when `skill-issue setup` is available. Stop and report if any step fails.

> **Do not restart the host harness yourself** — restarting would terminate your active session. Tell the user to restart and inspect `/hooks` (or the equivalent trust/reload UI).

## 1. Detect OS and Harness

- Operating system:
  - macOS / Linux: `uname -s` (`Darwin` or `Linux`).
  - Windows (PowerShell): `$env:OS` (`Windows_NT`).
- Identify your harness ID (one of `antigravity`, `codex`, `claude`, `cursor`, `qoder`, `zcode`, `kimi`, `opencode`, `hermes`, `pi`, `openclaw`). If unsure, proceed to [step 4](#4-detect-installed-harnesses) to detect installed harnesses.

## 2. Verify Binary & Mandatory Scorer Environment

Check whether `skill-issue` is installed and executable:

```sh
skill-issue --version
```

If not found, install it using the project's official release installer or `cargo install` command and confirm `skill-issue --version` succeeds. If the install directory is not on `PATH`, use the absolute path of the binary for all commands below. Setup writes absolute binary paths into command hooks so hooks do not depend on the host app's `PATH`.

### Mandatory Semantic Scorer Check (`SYSTEMONE_MODEL_URL` & `SYSTEMONE_MODEL_PIN`)

Both `SYSTEMONE_MODEL_URL` and `SYSTEMONE_MODEL_PIN` are **mandatory before live `skill-issue setup` writes config**. Do **not** silently proceed with either variable unset or invalid (do **not** print secret tokens or credentials):

```sh
test -n "${SYSTEMONE_MODEL_URL:-}" && echo "SYSTEMONE_MODEL_URL=set" || { echo "SYSTEMONE_MODEL_URL=unset"; exit 1; }
test -n "${SYSTEMONE_MODEL_PIN:-}" && echo "SYSTEMONE_MODEL_PIN=set" || { echo "SYSTEMONE_MODEL_PIN=unset"; exit 1; }
```

- **Setup gate:** If either variable is unset or fails validation, `skill-issue setup` (live write mode) refuses to write hook registrations and stops with an actionable error. (`--dry-run` may preview configuration merges.)
- **`doctor` gate:** `skill-issue doctor` fails scorer readiness on absent, malformed, or unreachable `SYSTEMONE_MODEL_URL` / invalid `SYSTEMONE_MODEL_PIN`.
- **Verify the harness launch environment too:** A variable set only in the current shell may not be visible to a GUI IDE, desktop orchestrator (Orca, T3 Code), gateway daemon (Hermes, OpenClaw), or spawned hook subprocess. Confirm both variables are present inside the **harness launch environment** as well as the current shell.
- **No secret embedding:** Never hardcode or embed `SYSTEMONE_MODEL_URL`, `SYSTEMONE_MODEL_PIN`, or API keys into global hook command strings (such as `env KEY=... skill-issue hook ...`).
- **Runtime fail-open invariant:** Even though setup and `doctor` enforce scorer readiness, **live hook invocations remain fail-open**: if config is missing, the scorer fails, or the foreground budget times out, hooks abstain silently without blocking the host agent.

## 3. Audit Canonical Skill Library (`~/.agents`)

`skill-issue` reads one authoritative skill library (including `~/.agents`) without duplicating originals or modifying `SKILL.md` files. Before configuring hooks, verify the library is readable and check for broken or looped symlinks, duplicate IDs, or frontmatter parse errors:

```sh
ls -ld ~/.agents
skill-issue index status
```

If `index status` reports stale entries, broken symlinks, or parsing errors, inspect the reported paths with the user before proceeding. Do **not** delete or move leaf skills automatically — migrating skills out of native discovery is always an explicit, reversible, user-approved action.

## 4. Detect Installed Harnesses

Run from the project root:

```sh
skill-issue setup --detect
```

This prints one line per harness showing whether it is installed and whether `skill-issue` is already configured at project or user scope. Configure only the harness(es) requested by the user that are reported as installed.

## 5. Configure Harness (and Optional Companion Plugin)

Preview first if the user wants to inspect the exact diff:

```sh
skill-issue setup <harness> --dry-run
```

Apply configuration from the project root (requires step 2 scorer readiness to pass):

```sh
skill-issue setup <harness>
```

Use `--scope user` to configure every project for the current user (required for `kimi`, `hermes`, and `openclaw`, which have no project-level config in Hookah's model). For toolchains managed with `mise`, pass `--command "mise exec -- skill-issue"`.

### Guaranteed Setup Invariants

- **Idempotent:** Re-running setup produces zero changes when already up to date.
- **Coexistence:** Existing hooks for Hookah, ORCA, Horon, and custom scripts are preserved untouched, and the centralized user configuration (`~/.config/skill-issue/config.toml`) is never placed inside project repositories.
- **Backup:** First modification creates `<file>.skill-issue.bak` once.
- **Parse refusal:** Invalid JSON/TOML/YAML causes exit code `1` with zero edits. Never auto-repair a broken user config file yourself.
- **OpenClaw extra step:** OpenClaw plugins require explicit enablement in OpenClaw's own JSON5 config (see [Runtime Plugins](plugins/runtime-plugins.md#openclaw)). Print the `next:` line from setup output for the user to approve.
- **Companion UIs (optional, Tier-1 Live Priority):**
  - Orca: `skill-issue plugin orca --out ~/.skill-issue-orca-plugin` then `orca plugin install ~/.skill-issue-orca-plugin` (see [Orca](plugins/orca.md)).
  - T3 Code: `skill-issue ui --install-t3` (see [T3 Code](plugins/t3code.md)).
  - VS Code / Cursor: `skill-issue ui --install-vscode` or `skill-issue ui --install-cursor` (see [VS Code / Cursor](plugins/vscode-cursor.md)).

## 6. Run `skill-issue doctor` & Verify

Run diagnostics and confirm the configuration:

```sh
skill-issue setup --detect
skill-issue doctor
```

Verify that:

1. The target harness shows `configured` at the intended scope.
2. `skill-issue doctor` passes binary path checks, `~/.agents` library scan/repair health (symlinks, duplicates, frontmatter), scorer readiness (`SYSTEMONE_MODEL_URL` reachability & `SYSTEMONE_MODEL_PIN` validity), and coexistence checks with Hookah/ORCA/Horon hooks.
3. No secret values or raw credentials appear in hook config files.

## 7. Handoff to the User

Print the `next:` line from `skill-issue setup` and advise the user:

- Restart `<harness>` so it reloads hook registrations at startup.
- Approve/trust newly added workspace hooks where required:
  - **Antigravity CLI (`agy`):** inspect with `/hooks`.
  - **Codex CLI:** run `/hooks` and trust the new entries.
  - **Claude Code:** run `/hooks` to review and approve.
  - **ZCode:** open **Settings → Hooks** and trust the workspace (or run `zcode hooks trust review --workspace "$PWD" --json` in CLI).
  - **Cursor:** check the Hooks tab in Cursor Settings (trusted workspaces only).
  - **Pi:** run `/reload` (or restart).
  - **OpenClaw:** run `openclaw plugins enable skill-issue` and restart the Gateway.

## 8. Project-Specific Configuration (Central `config.toml`)

Never embed project-specific environment variables, paths, or wrapper commands (`env VAR=...`, `sh -c`) inside a global hook command (`--scope user`), and never place a `skill-issue` dotfile inside a user project repository. Store documented additive skill roots and tightening-only per-project policy overrides inside the centralized user config (`$XDG_CONFIG_HOME/skill-issue/config.toml`, default `~/.config/skill-issue/config.toml` on Unix/macOS; `%APPDATA%\skill-issue\config.toml`, fallback `%LOCALAPPDATA%\skill-issue\config.toml`, on Windows) under `[projects."<canonical_repo_path>"]`. `skill-issue setup` and `skill-issue uninstall` preserve the central `config.toml` alongside Hookah, ORCA, and Horon configuration files.

## Uninstalling

When the user asks to remove `skill-issue`, follow [Uninstall & Rollback](uninstall.md). Never hand-edit settings files while the `skill-issue` binary still works.
