use std::fs;

use serde_json::{Map, Value, json};
use skill_issue_harness::plugins::{
    HERMES_PLUGIN, OPENCLAW_MANIFEST, OPENCLAW_PLUGIN, OPENCODE_PLUGIN, PI_EXTENSION,
};
use skill_issue_setup::HarnessId;

use super::super::TestResult;
use super::super::fixture::{Sandbox, read_json};

type Event = (&'static str, i64, &'static str);
const CODEX: &[Event] = &[
    ("SessionStart", 30, "startup|resume|clear|compact|fork"),
    ("UserPromptSubmit", 10, ""),
    (
        "PostToolUse",
        30,
        "^(apply_patch|Bash|shell|exec_command|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill)$",
    ),
    ("Stop", 120, ""),
];
const QODER: &[Event] = &[
    ("SessionStart", 30, ""),
    ("PostToolUse", 30, ""),
    ("Stop", 120, ""),
];
const CLAUDE: &[Event] = &[
    ("SessionStart", 30, ""),
    ("UserPromptSubmit", 30, ""),
    ("PostToolUse", 30, ""),
    ("PreCompact", 30, ""),
    ("Stop", 120, ""),
    ("SubagentStop", 120, ""),
];

fn expected_events(harness: &str, events: &[Event]) -> Map<String, Value> {
    events
        .iter()
        .map(|(event, timeout, matcher)| {
            let command = format!("skill-issue hook {harness}");
            let hook = json!({"type": "command", "command": command, "timeout": timeout});
            let mut group = json!({"hooks": [hook]});
            if !matcher.is_empty() {
                group["matcher"] = json!(matcher);
            }
            ((*event).into(), json!([group]))
        })
        .collect()
}

#[test]
fn codex_installs_matching_toml_and_json_hooks() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let expected = json!(expected_events("codex", CODEX));

    // Act
    sandbox.install(HarnessId::Codex)?;
    let config = fs::read_to_string(sandbox.path("project/.codex/config.toml"))?;
    let toml: Value = toml_edit::de::from_str(&config)?;
    let json = read_json(&sandbox.path("project/.codex/hooks.json"))?;

    // Assert
    assert_eq!(toml["hooks"], expected);
    assert_eq!(json, json!({"hooks": expected}));
    Ok(())
}

fn grouped_payload(id: HarnessId, path: &str, events: &[Event]) -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let expected = json!({"hooks": expected_events(id.as_str(), events)});

    // Act
    sandbox.install(id)?;
    let payload = read_json(&sandbox.path(path))?;

    // Assert
    assert_eq!(payload, expected);
    Ok(())
}

#[test]
fn claude_installs_exact_hook_payload() -> TestResult {
    grouped_payload(HarnessId::Claude, "project/.claude/settings.json", CLAUDE)
}

#[test]
fn qoder_installs_exact_hook_payload() -> TestResult {
    grouped_payload(HarnessId::Qoder, "project/.qoder/settings.json", QODER)
}

#[test]
fn antigravity_installs_exact_hook_payload() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let command = "skill-issue hook antigravity";
    let hook = |timeout: i64| json!({"type": "command", "command": command, "timeout": timeout});

    // Act
    sandbox.install(HarnessId::Antigravity)?;
    let payload = read_json(&sandbox.path("project/.agents/hooks.json"))?;

    // Assert
    assert_eq!(
        payload,
        json!({"skill-issue": {
            "SessionStart": [hook(30)], "PreInvocation": [hook(10)],
            "PostToolUse": [{"matcher": ".*", "hooks": [hook(30)]}], "Stop": [hook(120)]
        }})
    );
    Ok(())
}

#[test]
fn cursor_installs_flat_hooks_with_timeouts() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let command = "skill-issue hook cursor";

    // Act
    sandbox.install(HarnessId::Cursor)?;
    let payload = read_json(&sandbox.path("project/.cursor/hooks.json"))?;

    // Assert
    assert_eq!(
        payload,
        json!({"version": 1, "hooks": {
            "sessionStart": [{"command": command, "timeout": 30}],
            "postToolUse": [{"command": command, "matcher": "^(Shell|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill)$", "timeout": 30}],
            "afterShellExecution": [{"command": command, "timeout": 30}],
            "stop": [{"command": command, "timeout": 120}]
        }})
    );
    Ok(())
}

#[test]
fn zcode_installs_process_runner_payload() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let runner = |timeout: i64| {
        json!([{"hooks": [{
            "type": "process", "command": "skill-issue", "args": ["hook", "zcode"], "timeoutMs": timeout
        }]}])
    };

    // Act
    sandbox.install(HarnessId::ZCode)?;
    let payload = read_json(&sandbox.path("project/.zcode/config.json"))?;

    // Assert
    assert_eq!(
        payload,
        json!({"hooks": {"enabled": true, "events": {
            "SessionStart": runner(30000), "PostToolUse": runner(30000), "Stop": runner(120000)
        }}})
    );
    Ok(())
}

#[test]
fn kimi_installs_only_the_four_supported_hook_fields() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let command = "skill-issue hook kimi";

    // Act
    sandbox.install(HarnessId::Kimi)?;
    let config = fs::read_to_string(sandbox.path("home/.kimi-code/config.toml"))?;
    let payload: Value = toml_edit::de::from_str(&config)?;

    // Assert
    assert_eq!(
        payload,
        json!({"hooks": [
            {"event": "SessionStart", "matcher": "startup|resume", "command": command, "timeout": 30},
            {"event": "PostToolUse", "matcher": "Write|Edit|Shell|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill", "command": command, "timeout": 30}
        ]})
    );
    Ok(())
}

fn plugin_payload(id: HarnessId, files: &[(&str, &str)]) -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let expected = files.iter().map(|(_, source)| *source).collect::<Vec<_>>();

    // Act
    sandbox.install(id)?;
    let actual = files
        .iter()
        .map(|(path, _)| fs::read_to_string(sandbox.path(path)))
        .collect::<std::io::Result<Vec<_>>>()?;

    // Assert
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn opencode_installs_bundled_payload() -> TestResult {
    plugin_payload(
        HarnessId::Opencode,
        &[("project/.opencode/plugins/skill-issue.ts", OPENCODE_PLUGIN)],
    )
}

#[test]
fn pi_installs_bundled_payload() -> TestResult {
    plugin_payload(
        HarnessId::Pi,
        &[("project/.pi/extensions/skill-issue.ts", PI_EXTENSION)],
    )
}

#[test]
fn hermes_installs_plugin_and_enables_it() -> TestResult {
    plugin_payload(
        HarnessId::Hermes,
        &[
            ("hermes/plugins/skill-issue/plugin.py", HERMES_PLUGIN),
            (
                "hermes/plugins/skill-issue/__init__.py",
                "from .plugin import register as register\n",
            ),
            (
                "hermes/plugins/skill-issue/plugin.yaml",
                "name: skill-issue\nversion: \"1.0\"\ndescription: Advisory skill recommendations\nprovides_hooks:\n  - on_session_start\n  - on_session_end\n  - pre_llm_call\n  - transform_tool_result\n",
            ),
            (
                "hermes/config.yaml",
                "plugins:\n  enabled:\n    - skill-issue\n",
            ),
        ],
    )
}

#[test]
fn openclaw_installs_bundle_with_index_entrypoint() -> TestResult {
    plugin_payload(
        HarnessId::Openclaw,
        &[
            ("openclaw/extensions/skill-issue/index.js", OPENCLAW_PLUGIN),
            (
                "openclaw/extensions/skill-issue/openclaw.plugin.json",
                OPENCLAW_MANIFEST,
            ),
        ],
    )
}
