# T3 Code Companion Integration

- **v0.1.0 Verification Tier:** `Live E2E + Contract` (Tier-1 priority)
- **Hookah Reference:** `docs/setup/plugins/t3code.md`
- **Official Upstream Ref:** `https://github.com/pingdotgg/t3code/blob/main/docs/user/t3-json.md`

T3 Code hosts a project action runner and embedded Browser panel driven by `t3.json`. Mirroring Hookah's `hookah ui --install-t3`, `skill-issue` exposes a local loopback web dashboard inside T3 Code without requiring a persistent daemon.

> **Two-layer model:** T3 Code's Browser panel displays observability and controls; hosted agents inside T3 Code still receive push recommendations via their own `skill-issue` hooks (`skill-issue setup <harness>`).

## Setup & `t3.json` Action Schema

Run from the project root:

```sh
skill-issue ui --install-t3
```

The installer adds its project action to `t3.json`'s `scripts` array and updates only an owned action. Use `--port N` to choose a fixed port, or `--print-t3-json` to print the snippet for manual insertion.

A script is owned by `skill-issue` only if its `name` is exactly `Skill Issue Dashboard` and its `command` is exactly `skill-issue ui --port <installed port>`. The installed port is the fixed decimal port in the existing generated `previewUrl` (`http://127.0.0.1:<installed port>`). The only generated executable form is bare `skill-issue` on `PATH`. Absolute or relative executable paths, `.exe` suffixes, wrappers, quoting, extra arguments, and other subcommands such as `skill-issue doctor` do not match.

The installer checks ownership against the existing port before applying a new `--port` value. It preserves same-name custom scripts, Hookah's `Hookah Dashboard` action, and other project settings.

Verified `t3.json` shape (adapted from Hookah's `docs/setup/plugins/t3code.md` — use a distinct default port so Hookah's `43117` and `skill-issue` can run side by side):

```json
{
  "scripts": [
    {
      "name": "Skill Issue Dashboard",
      "command": "skill-issue ui --port <PORT>",
      "icon": "lint",
      "stopOnSettle": true,
      "previewUrl": "http://127.0.0.1:<PORT>",
      "autoOpenPreview": true
    }
  ]
}
```

- Keep `--port` in `command` and `previewUrl` identical.
- `stopOnSettle: true` lets T3 Code stop the local dashboard server automatically when the thread settles.
- Note: Hookah's standalone `hookah ui --open` binds ports `43117`–`43130` (falling back to an OS-assigned port). Choose a non-colliding port range for `skill-issue` so both dashboards coexist cleanly.

## Standalone Browser Mode

```sh
skill-issue ui --open
```

Runs against the current directory (or `--root DIR`) and prints the bound `http://127.0.0.1:<PORT>` URL.

## Dashboard Views & Session-Bound Controls

When multiple sessions share a workspace, the dashboard displays an explicit **session selector** keyed by `(harness_id, host_session_id, child_id_opt)` (never inferred from `cwd`). Session-scoped actions (`load`, `pin`, `mute`) remain bound to the selected session and require an explicit selection before mutating session state.

| Tab / Area | Purpose |
| --- | --- |
| **Overview** | Selected session's active skills, delivery standing (`recommended`, `delivered`, `stale`, `unknown`), **per-skill routing reasons**, routing/coherence scores, token savings, **explicit `Run Doctor` control**, and **live scorer reachability** (`SYSTEMONE_MODEL_URL` health probe + `SYSTEMONE_MODEL_PIN` validity, beyond env presence) |
| **Library** | Indexed `~/.agents` skills, scopes, content fingerprints, broken/looped symlinks, and quick **`load`**, **`pin`**, and **`mute`** actions bound to the selected session |
| **Worktrees** | Status across Git worktrees in the same repository |
| **Setup & Config** | Installed harness hook status, coexistence summary (Hookah/ORCA/Horon), live scorer reachability status (`SYSTEMONE_MODEL_URL` / `SYSTEMONE_MODEL_PIN`), explicit `Run Doctor` trigger, and copyable `t3.json` snippet |

## Security & Local Access Model

Mirroring Hookah's verified T3 Code security model:

- Listens on **`127.0.0.1` only** (never `0.0.0.0`) and validates the request `Host` header.
- State-changing endpoints (setup, `load`, `pin`, `mute`, index refresh, `doctor`) require an explicit dashboard request header and validate `Origin` when sent by the browser.
- Read endpoints never modify repository files.
- User-scoped harness setup commands are displayed for the user to run explicitly rather than silently editing home-directory configs.

## Limitations

- Manual launch from T3 Code's thread details panel or command palette; no automatic hook interception inside T3 Code itself.
- Exact `skill-issue` dashboard port default and `t3.json` `icon` enum support should be confirmed live against the installed T3 Code build.
- Running `skill-issue ui` requires the `skill-issue` binary on `PATH` for the T3 Code process.
