# VS Code & Cursor Dashboard Extension

- **v0.1.0 Verification Tier:** `Live E2E + Contract` (Tier-1 priority)
- **Hookah Reference:** `crates/harness/src/plugins/vscode/{mod.rs,extension/package.json}`, `docs/setup/editors/vscode.md`

`skill-issue` ships a companion sidebar webview extension compatible with **VS Code (`engines.vscode: "^1.85.0"`)** and **Cursor**, following Hookah's minimal 4-file extension package architecture (`package.json`, `extension.js`, `icon.svg`, `README.md`).

> **Two-layer model:** The extension provides observability and controls in the Activity Bar; per-turn skill recommendations inside Cursor's agent or hosted terminal agents come from each harness's own hooks (`skill-issue setup <harness>`) or MCP tools.

## Architecture & Manifest Contract

Grounded in Hookah's `crates/harness/src/plugins/vscode/extension/package.json`:

- **Stable extension ID (`publisher.name`):** `izevg.skill-issue`.
- **Engine compatibility:** `"engines": { "vscode": "^1.85.0" }`.
- **4 shipped files:** `package.json`, `extension.js` (CommonJS), `icon.svg`, `README.md`.
- **Workspace trust:** `"untrustedWorkspaces": { "supported": false }`, `"virtualWorkspaces": false`, `"extensionKind": ["workspace"]`.
- **Activation events:** `["onStartupFinished", "onView:skill-issue.dashboard"]`.
- **Activity Bar contribution:** Webview view container (`id: "skill-issue"`) hosting a dashboard view (`id: "skill-issue.dashboard"`).
- **Commands:**
  - `skill-issue.openDashboard` — reveals the sidebar view.
  - `skill-issue.doctor` — runs `skill-issue doctor` for the active workspace folder.
  - `skill-issue.refresh` — reloads active session skills, scores, routing reasons, token savings, scorer reachability, and status bar.
- **Configuration:** `skill-issue.binary` (`type: "string"`, `scope: "machine"`, default `"skill-issue"`). Set to an absolute path when the editor's extension host `PATH` omits the binary.

### Coexistence with Hookah

`izevg.skill-issue` and `hookah.hookah-dashboard` can run side by side in VS Code and Cursor. They have distinct `publisher.name` extension IDs, Activity Bar IDs, and command namespaces.

## Local Loopback Proxy & CSP Security

Mirroring Hookah's verified security design (`docs/setup/editors/vscode.md`):

- For each trusted workspace folder, the extension host spawns a `skill-issue` local HTTP process bound to an **ephemeral loopback (`127.0.0.1`) port** and stops it when the folder is removed or the extension deactivates.
- The webview enforces a **Content Security Policy (CSP) blocking all direct network access**.
- Webview requests travel exclusively over `postMessage` to the extension host, which forwards **only `GET` and `POST` requests under `/api/`** to that workspace folder's loopback process.
- In multi-root workspaces, the sidebar follows the folder of the active editor.

## UI Capabilities & Explicit Session Identity

Because one workspace folder can host multiple concurrent sessions (for example, Cursor agent plus a terminal Codex CLI session), the sidebar displays an explicit **selected-session identity picker** keyed by `(harness_id, host_session_id, child_id_opt)` rather than binding implicitly to the active folder alone.

- **Status bar item:** Selected session skill count, delivery health, and token-savings summary; clicking reveals the sidebar.
- **Sidebar tabs:**
  - **Overview:** Selected session's active skills, delivery standing, **per-skill routing reasons**, relevance/coherence scores, token savings, and **`SYSTEMONE_MODEL_URL` live reachability & `SYSTEMONE_MODEL_PIN` readiness**.
  - **Library:** `~/.agents` health and **`load`**, **`pin`**, and **`mute`** controls bound strictly to the selected session ID (disabled when no concrete session is selected).
  - **Worktrees:** Status across Git worktrees in the same repository.
  - **Setup & Config:** Explicit **`skill-issue doctor`** action, harness hook readiness, scorer reachability & pin diagnostics, and coexistence with Hookah/ORCA/Horon.
- Follows the editor theme automatically.

## Setup & Uninstall

```sh
skill-issue ui --install-vscode
skill-issue ui --install-cursor
```

Each installer targets its editor's extensions directory (`~/.vscode/extensions` or `~/.cursor/extensions`, honoring `VSCODE_EXTENSIONS_DIR` and `CURSOR_EXTENSIONS_DIR`). It writes the `izevg.skill-issue-<version>` directory, removes older directories for that extension, and preserves all installed `hookah.hookah-dashboard-<version>` directories. Run **Developer: Reload Window**, open a trusted workspace, and select **skill-issue** in the Activity Bar.

For a manual export:

```sh
skill-issue plugin vscode --out <dir>
```

To uninstall, remove `izevg.skill-issue` via the editor's Extensions view and reload the window, or delete the installed `izevg.skill-issue-<version>` directory while the editor is closed. Preserve any installed `hookah.hookah-dashboard-<version>` directories.

## Limitations

- Requires a trusted, non-virtual workspace.
- Does not intercept Cursor IDE agent prompts directly (see [Cursor Hook Contract](../hooks/ide/cursor.md) for `cursor`'s hook-level limits, including `afterFileEdit` having no model output channel and unverified `afterShellExecution.additional_context` model delivery).
- Does not run inside remote/uninstalled extension hosts unless the `skill-issue` binary is available on that host.
