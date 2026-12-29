use skill_issue_setup::HarnessId;

pub(super) const AGY_HOOKAH: &str =
    r#""hookah":{"SessionStart":[ {"command":"hookah hook antigravity"} ]}"#;
pub(super) const AGY: &str = r#"{
 "hookah":{"SessionStart":[ {"command":"hookah hook antigravity"} ]},
 "orca": { "Stop": [{ "command": "orca-hook" }] },
 "custom": { "PreInvocation": [{ "command": "notify" }] }
}
"#;

const CODEX_TOML: &str = r#"# Keep my Codex configuration
model = "example" # Keep this comment
[[hooks.SessionStart]]
matcher = "startup"
[[hooks.SessionStart.hooks]]
type = "command"
command = "hookah hook codex" # A second comment
[[hooks.SessionStart.hooks]]
type = "command"
command = "/opt/orca/codex-notify"

[mcp_servers.horon]
command = "horon"
args = ["mcp"]
"#;

const CODEX_JSON: &str = r#"{"hooks":{"Stop":[{"hooks":[{"command":"horon hook codex"},{"command":"custom-codex"}]}]},"custom":true}"#;
const CLAUDE_JSON: &str = r#"{"permissions":{"allow":[]},"hooks":{"Stop":[{"hooks":[{"command":"hookah hook claude"},{"command":"orca hook claude"},{"command":"horon hook claude"},{"command":"notify"}]}]}}"#;
const CURSOR_JSON: &str = r#"{"version":1,"hooks":{"stop":[{"command":"hookah hook cursor"},{"command":"orca hook cursor"},{"command":"custom"}]},"userPref":true}"#;
const QODER_JSON: &str = r#"{"theme":"light","hooks":{"SessionStart":[{"hooks":[{"command":"hookah hook qoder"},{"command":"horon hook qoder"}]}]}}"#;
const ZCODE_JSON: &str = r#"{"hooks":{"enabled":false,"events":{"Stop":[{"hooks":[{"type":"process","command":"hookah","args":["hook","zcode"]},{"type":"command","command":"orca hook zcode"}]}]}}}"#;
const KIMI_TOML: &str = "# Kimi settings\n[[hooks]]\nevent = 'SessionStart'\nmatcher = 'startup'\ncommand = 'hookah hook kimi'\ntimeout = 30\n";
const HERMES_YAML: &str =
    "# Hermes config\r\nplugins:\r\n  enabled:\r\n    - hookah # keep\r\nmodel: example";

type Source = (&'static str, &'static str);

const FIXTURES: &[(HarnessId, &[Source])] = &[
    (
        HarnessId::Codex,
        &[
            ("project/.codex/config.toml", CODEX_TOML),
            ("project/.codex/hooks.json", CODEX_JSON),
        ],
    ),
    (
        HarnessId::Antigravity,
        &[("project/.agents/hooks.json", AGY)],
    ),
    (
        HarnessId::Claude,
        &[("project/.claude/settings.json", CLAUDE_JSON)],
    ),
    (
        HarnessId::Cursor,
        &[("project/.cursor/hooks.json", CURSOR_JSON)],
    ),
    (
        HarnessId::Qoder,
        &[("project/.qoder/settings.json", QODER_JSON)],
    ),
    (HarnessId::ZCode, &[("project/zcode.json", ZCODE_JSON)]),
    (
        HarnessId::Kimi,
        &[("home/.kimi-code/config.toml", KIMI_TOML)],
    ),
    (
        HarnessId::Opencode,
        &[("project/.opencode/plugins/hookah.ts", "// Hookah plugin\n")],
    ),
    (
        HarnessId::Hermes,
        &[
            ("hermes/config.yaml", HERMES_YAML),
            ("hermes/plugins/hookah/plugin.py", "# Hookah\n"),
        ],
    ),
    (
        HarnessId::Pi,
        &[("project/.pi/extensions/hookah.ts", "// Hookah extension\n")],
    ),
    (
        HarnessId::Openclaw,
        &[
            ("openclaw/openclaw.json", "{ // Unrelated JSON5\n }"),
            ("openclaw/extensions/hookah/plugin.js", "// Hookah\n"),
        ],
    ),
];

pub(super) fn files(id: HarnessId) -> &'static [Source] {
    FIXTURES
        .iter()
        .find(|(harness, _)| *harness == id)
        .map_or(&[], |(_, files)| *files)
}
