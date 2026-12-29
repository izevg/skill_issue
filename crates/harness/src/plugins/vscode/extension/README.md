# skill-issue for VS Code and Cursor

Open the **skill-issue** Activity Bar view in a trusted workspace. Select a session
to inspect active skills, routing reasons, delivery standing, and estimated
token savings. The Library shows index issues and read-only skill previews.
Pin and mute apply to the selected session. **Run Doctor** checks configuration
and scorer reachability.

Install `skill-issue` on the workspace extension host. If the executable is
outside the host's PATH, set `skill-issue.binary` to its absolute path.
Per-turn skill activation uses the hosted agent's own hooks or MCP tools.

This extension can run alongside `hookah.hookah-dashboard`.
