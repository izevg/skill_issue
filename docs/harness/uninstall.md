# Uninstall & Rollback

`skill-issue uninstall` is the exact inverse of `skill-issue setup`. It removes only entries and plugin files owned by `skill-issue`, preserving all Hookah, ORCA, Horon, and user hooks as well as the original skill library (`~/.agents` and any configured skill roots).

> **For agents:** Do not hand-edit settings files while the `skill-issue` binary works. Run the CLI commands below and ask the user to restart the harness. Do not restart your own session.

## One-Command Uninstall

Run from the project root while the `skill-issue` binary is still present:

```sh
skill-issue uninstall --all --dry-run      # preview removals without writing
skill-issue uninstall --all                # remove hooks/plugins across detected harnesses
skill-issue uninstall orca                 # only if the Orca plugin folder was exported
skill-issue uninstall --all --purge-cache  # optional: remove index/session cache only
```

After verifying removal with `skill-issue setup --detect`, remove the binary (e.g., `cargo uninstall skill-issue` or the release installer's uninstall flag).

### Behavioral Guarantees

- **Scoped removal:** Removes only hook entries whose command runs `skill-issue hook <harness>` (regardless of binary path, quoting, or `mise exec --` wrapper). Groups, events, and tables are deleted only when emptied by removal.
- **Zero collateral damage:** Leaves Hookah (`hookah hook <harness>`), ORCA, Horon, and custom hooks untouched. Comments and formatting are preserved where the config format supports it (JSON files use 2-space indentation; TOML keeps comments/layout).
- **Original skills untouched:** Uninstall **never** deletes, moves, or modifies `~/.agents` or any `SKILL.md` files. If you opted into hiding leaf skills from native discovery during migration, revert that migration mode explicitly before uninstalling.
- **Empty created files:** A file created from nothing by setup that becomes empty after removal is deleted, along with empty parent directories up to the harness directory.
- **Modified plugin safety:** Plugin/extension files are deleted only if they match what `skill-issue` writes. If edited locally, uninstall keeps the file, prints why, and exits `1`. Use `--force` to override.
- **Unparseable configs:** Refused with exit code `1` and left untouched.
- **Backups kept:** `<file>.skill-issue.bak` backups created on first setup are never auto-restored (you may have added other hooks since). Inspect and delete them manually when satisfied.
- **Idempotency:** Running uninstall twice succeeds with exit code `0` and makes no changes.

## Manual Removal by Harness & Plugin

Use this path if the binary was already removed or you want to verify every path by hand.

### Command-Hook Harnesses

| Harness | Project Scope | User Scope | What to Remove |
| --- | --- | --- | --- |
| Codex CLI | `.codex/config.toml` and standalone `.codex/hooks.json` in trusted projects | `~/.codex/config.toml` and standalone `$CODEX_HOME/hooks.json` (defaults to `~/.codex/hooks.json` on macOS/Linux or `%USERPROFILE%\.codex\hooks.json` on Windows) | Check both formats. Remove `[[hooks.<Event>.hooks]]` entries running `skill-issue hook codex` (and emptied `[[hooks.<Event>]]` tables) and matching entries in `hooks.json`. Check `/hooks` after restart. |
| Antigravity CLI | `.agents/hooks.json` | `~/.gemini/config/hooks.json` | Entries running `skill-issue hook antigravity` under the `"skill-issue"` group (delete `"skill-issue"` if empty). Leave `"hookah"` untouched. |
| Claude Code | `.claude/settings.json` | `~/.claude/settings.json` | Hook objects running `skill-issue hook claude` inside `hooks.<Event>`. Delete empty groups/events/`hooks`. |
| Cursor | `.cursor/hooks.json` | `~/.cursor/hooks.json` | Hook objects running `skill-issue hook cursor` inside `hooks.<event>`. Keep `"version": 1` and `"hookah"` entries. |
| Qoder | `.qoder/settings.json` | `~/.qoder/settings.json` | Hook objects running `skill-issue hook qoder` inside `hooks.<Event>`. Delete empty groups/events/`hooks`. |
| ZCode | `.zcode/config.json` or `zcode.json` | `~/.zcode/cli/config.json` | Process runners with `command` pointing to `skill-issue` (`args: ["hook", "zcode"]`) or shell runners invoking `skill-issue hook zcode` under `hooks.events`. Preserve `hooks.enabled`. |
| Kimi Code | *(none — user scope only)* | `~/.kimi-code/config.toml` | `[[hooks]]` tables whose `command` runs `skill-issue hook kimi`. |

### Code-Plugin Harnesses

| Harness | Project Scope | User Scope | Additional Step |
| --- | --- | --- | --- |
| opencode | `.opencode/plugins/skill-issue.ts` | `~/.config/opencode/plugins/skill-issue.ts` (`$XDG_CONFIG_HOME` honored) | Delete only `skill-issue.ts` (leave `hookah.ts`). |
| Pi | `.pi/extensions/skill-issue.ts` | `~/.pi/agent/extensions/skill-issue.ts` (`$PI_CODING_AGENT_DIR` honored) | Delete only `skill-issue.ts`, then run `/reload` or restart Pi. |
| Hermes Agent | *(none — user scope only)* | `~/.hermes/plugins/skill-issue/` (`$HERMES_HOME` honored) | Remove `- skill-issue` from `plugins.enabled` in `config.yaml` (or run `hermes plugins disable skill-issue`). Leave `hookah`. |
| OpenClaw | *(none — user scope only)* | `~/.openclaw/extensions/skill-issue/` (`$OPENCLAW_STATE_DIR` honored) | Run `openclaw plugins disable skill-issue` and restart the OpenClaw Gateway. Remove `plugins.entries.skill-issue` manually if desired. |

### Companion Dashboard & Orchestrator Plugins

| Integration | Removal Steps |
| --- | --- |
| Orca | Run `orca plugin uninstall skill-issue` (or `orca plugin dev unload <dir>` for dev loads), then delete the exported folder (e.g. `~/.skill-issue-orca-plugin`). Leave `hookah` plugin and `~/.hookah-orca-plugin` intact. |
| T3 Code | Remove only owned scripts from the `scripts` array in `t3.json`. A script is owned by `skill-issue` only if its `name` is exactly `Skill Issue Dashboard` and its `command` is exactly `skill-issue ui --port <installed port>`. The installed port is the fixed decimal port in the existing generated `previewUrl` (`http://127.0.0.1:<installed port>`). The only generated executable form is bare `skill-issue` on `PATH`. Absolute or relative executable paths, `.exe` suffixes, wrappers, quoting, extra arguments, and other subcommands such as `skill-issue doctor` do not match. Preserve same-name custom scripts and Hookah's `Hookah Dashboard` action. |
| VS Code / Cursor | Uninstall the `izevg.skill-issue` extension from the Extensions view and reload the window, or delete its installed folder from `~/.vscode/extensions` / `~/.cursor/extensions` (honors `VSCODE_EXTENSIONS_DIR` / `CURSOR_EXTENSIONS_DIR`). Preserve Hookah's installed directory (`hookah.hookah-dashboard-<version>`). |

## Restoring a Backup

To inspect or revert a config file to its exact pre-setup state (only if you have not modified other hooks since setup):

```sh
diff -u .codex/config.toml.skill-issue.bak .codex/config.toml
# Optional rollback if diff shows only skill-issue changes:
mv .codex/config.toml.skill-issue.bak .codex/config.toml
```

If Hookah, ORCA, or Horon hooks were added after `skill-issue` setup, remove `skill-issue` entries selectively instead of overwriting the file with the older backup.

## Verify Clean Removal

1. Run `skill-issue setup --detect` (while binary exists) and confirm every harness reports `not configured` / `no project config`.
2. Inspect config files for leftover owned `skill-issue` entries while confirming Hookah/Horon entries remain intact. Include both standalone Codex files, `.codex/hooks.json` and `$CODEX_HOME/hooks.json`. If `CODEX_HOME` is unset, use `~/.codex/hooks.json` on macOS/Linux or `%USERPROFILE%\.codex\hooks.json` on Windows. For `t3.json`, apply the same ownership predicate as in [manual removal](#companion-dashboard--orchestrator-plugins).

   ```sh
   grep -n "skill-issue" .claude/settings.json .codex/config.toml .codex/hooks.json \
     "${CODEX_HOME:-$HOME/.codex}/hooks.json" .qoder/settings.json \
     .cursor/hooks.json .agents/hooks.json .zcode/config.json zcode.json \
     ~/.claude/settings.json ~/.codex/config.toml ~/.qoder/settings.json \
     ~/.kimi-code/config.toml ~/.cursor/hooks.json ~/.gemini/config/hooks.json \
     ~/.zcode/cli/config.json ~/.hermes/config.yaml t3.json 2>/dev/null
   ```

3. Restart each harness and verify normal operation with zero `skill-issue` warnings or hooks firing.
