use std::fs;

use serde_json::{Value, json};
use skill_issue_setup::{HarnessId, Program, Scope, apply_setup, plan_setup};

use super::super::TestResult;
use super::super::fixture::{Sandbox, guard, read_json};
use super::fixtures::{AGY, AGY_HOOKAH, files};

#[test]
fn detection_reports_divergent_skills_at_configured_user_roots() -> TestResult {
    // Arrange
    let mut sandbox = Sandbox::new()?;
    sandbox.env.openclaw_dir = None;
    sandbox.env.openclaw_home = Some(sandbox.path("openclaw-home"));
    let roots = [
        (HarnessId::Pi, "pi/skills"),
        (HarnessId::Openclaw, "openclaw-home/.openclaw/skills"),
        (HarnessId::Hermes, "hermes/skills"),
        (HarnessId::Opencode, "xdg-config/opencode/skills"),
        (HarnessId::Kimi, "home/.kimi-code/skills"),
    ];
    roots.iter().try_for_each(|(_, path)| {
        sandbox
            .write(&format!("{path}/native/SKILL.md"), "Native skill")
            .map(drop)
    })?;
    let expected = roots.map(|(_, path)| vec![sandbox.path(path)]);

    // Act
    let detected = skill_issue_setup::detect(&sandbox.env, &sandbox.project)?;
    let actual = roots.map(|(harness, _)| {
        detected
            .iter()
            .find(|entry| entry.harness == harness)
            .map(|entry| entry.divergent_skill_roots.clone())
    });

    // Assert
    assert_eq!(actual, expected.map(Some));
    Ok(())
}

#[test]
fn openclaw_home_is_a_fallback_and_state_directory_takes_precedence() -> TestResult {
    // Arrange
    let mut sandbox = Sandbox::new()?;
    sandbox.env.openclaw_home = Some(sandbox.path("alternate-home"));
    sandbox.install(HarnessId::Openclaw)?;
    let explicit = sandbox.path("openclaw/extensions/skill-issue/index.js");
    sandbox.env.openclaw_dir = None;

    // Act
    sandbox.install(HarnessId::Openclaw)?;
    let fallback = sandbox.path("alternate-home/.openclaw/extensions/skill-issue/index.js");
    let contents = fs::read_to_string(&fallback)?;
    sandbox.uninstall(HarnessId::Openclaw, false)?;

    // Assert
    assert!(explicit.is_file());
    assert!(!fallback.exists());
    assert_eq!(contents, skill_issue_harness::plugins::OPENCLAW_PLUGIN);
    Ok(())
}

#[test]
fn reconfiguring_an_event_updates_every_owned_hook_group() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let old = json!({"command": "skill-issue hook claude"});
    let foreign = json!({"command": "hookah hook claude"});
    let config = json!({"hooks": {"Stop": [
        {"hooks": [old.clone(), foreign.clone()]},
        {"hooks": [old.clone(), old]},
    ]}});
    let path = sandbox.write(
        "project/.claude/settings.json",
        serde_json::to_vec(&config)?,
    )?;
    let program = Program::new("/new/skill-issue")?;

    // Act
    let plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Claude,
        Scope::Project,
        &program,
    )?;
    apply_setup(&plan, guard(&plan))?;
    let installed = read_json(&path)?;

    // Assert
    let new = json!({"command": "/new/skill-issue hook claude"});
    assert_eq!(
        installed["hooks"]["Stop"],
        json!([
            {"hooks": [new.clone(), foreign]}, {"hooks": [new.clone(), new]},
        ])
    );
    Ok(())
}

#[test]
fn antigravity_keeps_other_groups_byte_for_byte() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.agents/hooks.json", AGY)?;

    // Act
    sandbox.install(HarnessId::Antigravity)?;
    let configured = fs::read_to_string(&path)?;
    let json = read_json(&path)?;

    // Assert
    assert!(configured.contains(AGY_HOOKAH));
    assert!(configured.contains(r#""orca": { "Stop": [{ "command": "orca-hook" }] }"#));
    assert!(configured.contains(r#""custom": { "PreInvocation": [{ "command": "notify" }] }"#));
    assert_eq!(json["skill-issue"]["PreInvocation"][0]["timeout"], 10);
    Ok(())
}

#[test]
fn codex_writes_both_user_formats_and_preserves_mcp_coexistence() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let source = files(HarnessId::Codex)[0].1;
    let path = sandbox.write("home/.codex/config.toml", source)?;
    let program = Program::new("/opt/Skill Issue/skill-issue")?;

    // Act
    let plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Codex,
        Scope::User,
        &program,
    )?;
    apply_setup(&plan, guard(&plan))?;
    let config = fs::read_to_string(path)?.parse::<toml_edit::DocumentMut>()?;
    let standalone = read_json(&sandbox.path("codex/hooks.json"))?;

    // Assert
    assert_eq!(
        config["mcp_servers"]["horon"]["command"].as_str(),
        Some("horon")
    );
    assert_eq!(
        config["mcp_servers"]["skill-issue"]["command"].as_str(),
        Some(program.executable())
    );
    assert_eq!(
        standalone["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
        "'/opt/Skill Issue/skill-issue' hook codex"
    );
    assert!(!sandbox.path("home/.codex/hooks.json").exists());
    Ok(())
}

#[test]
fn uninstall_preserves_hooks_added_after_install() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.claude/settings.json", "{}\n")?;
    sandbox.install(HarnessId::Claude)?;
    let mut config = read_json(&path)?;
    let grouped = config["hooks"]["Stop"][0]["hooks"]
        .as_array_mut()
        .ok_or("missing Stop hook array")?;
    grouped.push(json!({"type":"command","command":"horon hook claude"}));
    fs::write(&path, serde_json::to_vec(&config)?)?;

    // Act
    sandbox.uninstall(HarnessId::Claude, false)?;
    let remaining = read_json(&path)?;

    // Assert
    assert_eq!(
        remaining,
        json!({"hooks":{"Stop":[{"hooks":[{"type":"command","command":"horon hook claude"}]}]}})
    );
    assert_eq!(
        fs::read_to_string(sandbox.path("project/.claude/settings.json.skill-issue.bak"))?,
        "{}\n"
    );
    Ok(())
}

#[test]
fn zcode_leaves_foreign_process_and_explicit_disable_flag() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let source = files(HarnessId::ZCode)[0].1;
    let path = sandbox.write("project/zcode.json", source)?;
    let before: Value = serde_json::from_str(source)?;

    // Act
    sandbox.install(HarnessId::ZCode)?;
    let configured = read_json(&path)?;

    // Assert
    assert_eq!(configured["hooks"]["enabled"], false);
    assert_eq!(
        configured["hooks"]["events"]["Stop"][0],
        before["hooks"]["events"]["Stop"][0]
    );
    assert_eq!(
        configured["hooks"]["events"]["Stop"][1]["hooks"][0],
        json!({"type":"process","command":"skill-issue","args":["hook","zcode"],"timeoutMs":120000})
    );
    Ok(())
}

#[test]
fn reconfiguring_a_hook_after_foreign_edits_does_not_restore_the_older_config() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.claude/settings.json", r#"{"theme":"light"}"#)?;
    sandbox.install(HarnessId::Claude)?;
    let mut config = read_json(&path)?;
    config["theme"] = "dark".into();
    fs::write(&path, serde_json::to_vec(&config)?)?;
    let program = Program::new("/new/bin/skill-issue")?;

    // Act
    let upgrade = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Claude,
        Scope::Project,
        &program,
    )?;
    apply_setup(&upgrade, guard(&upgrade))?;
    sandbox.uninstall(HarnessId::Claude, false)?;
    let remaining = read_json(&path)?;

    // Assert
    assert_eq!(remaining, json!({"theme":"dark"}));
    Ok(())
}

#[test]
fn changing_only_the_invoked_program_preserves_exact_uninstall_provenance() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let original = r#"{"theme": "light", "hooks": { }}"#;
    let path = sandbox.write("project/.claude/settings.json", original)?;
    sandbox.install(HarnessId::Claude)?;
    let program = Program::new("/new/bin/skill-issue")?;

    // Act
    let upgrade = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Claude,
        Scope::Project,
        &program,
    )?;
    apply_setup(&upgrade, guard(&upgrade))?;
    sandbox.uninstall(HarnessId::Claude, false)?;

    // Assert
    assert_eq!(fs::read_to_string(path)?, original);
    Ok(())
}

#[test]
fn codex_upgrade_migrates_owned_post_tool_matcher_and_preserves_foreign_hooks() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let old_json = json!({"hooks": {"PostToolUse": [
        {"matcher": "^(apply_patch|Bash|shell|exec_command)$", "hooks": [{"type": "command", "command": "skill-issue hook codex", "timeout": 30}]},
        {"matcher": "^Bash$", "hooks": [{"type": "command", "command": "hookah hook codex", "timeout": 30}]}
    ]}});
    let old_toml = "[[hooks.PostToolUse]]\nmatcher = \"^(apply_patch|Bash|shell|exec_command)$\"\n[[hooks.PostToolUse.hooks]]\ntype = \"command\"\ncommand = \"skill-issue hook codex\"\ntimeout = 30\n\n[[hooks.PostToolUse]]\nmatcher = \"^Bash$\"\n[[hooks.PostToolUse.hooks]]\ntype = \"command\"\ncommand = \"hookah hook codex\"\ntimeout = 30\n";
    let json_path = sandbox.write("project/.codex/hooks.json", serde_json::to_vec(&old_json)?)?;
    let toml_path = sandbox.write("project/.codex/config.toml", old_toml)?;

    // Act
    sandbox.install(HarnessId::Codex)?;
    let upgraded_json = read_json(&json_path)?;
    let upgraded_toml: Value = toml_edit::de::from_str(&fs::read_to_string(&toml_path)?)?;

    // Assert
    let expected = "^(apply_patch|Bash|shell|exec_command|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill)$";
    assert_eq!(
        upgraded_json["hooks"]["PostToolUse"][0]["matcher"],
        expected
    );
    assert_eq!(
        upgraded_json["hooks"]["PostToolUse"][1]["matcher"],
        "^Bash$"
    );
    assert_eq!(
        upgraded_toml["hooks"]["PostToolUse"][0]["matcher"],
        expected
    );
    assert_eq!(
        upgraded_toml["hooks"]["PostToolUse"][1]["matcher"],
        "^Bash$"
    );
    Ok(())
}

#[test]
fn cursor_upgrade_migrates_owned_post_tool_matcher_and_preserves_foreign_hooks() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let old = json!({"version": 1, "hooks": {"postToolUse": [
        {"command": "skill-issue hook cursor", "matcher": "^Shell$", "timeout": 30},
        {"command": "hookah hook cursor", "matcher": "^Shell$", "timeout": 30}
    ]}});
    let path = sandbox.write("project/.cursor/hooks.json", serde_json::to_vec(&old)?)?;

    // Act
    sandbox.install(HarnessId::Cursor)?;
    let upgraded = read_json(&path)?;

    let repeat = sandbox.setup_plan(HarnessId::Cursor)?.changes().len();
    sandbox.uninstall(HarnessId::Cursor, false)?;
    let remaining = read_json(&path)?;

    // Assert
    assert_eq!(repeat, 0);
    assert_eq!(
        remaining["hooks"]["postToolUse"],
        json!([old["hooks"]["postToolUse"][1]])
    );
    assert_eq!(
        upgraded["hooks"]["postToolUse"][0]["matcher"],
        "^(Shell|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill)$"
    );
    assert_eq!(upgraded["hooks"]["postToolUse"][1]["matcher"], "^Shell$");
    Ok(())
}

#[test]
fn kimi_upgrade_migrates_owned_post_tool_matcher_and_preserves_foreign_hooks() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let old = "[[hooks]]\nevent = \"PostToolUse\"\nmatcher = \"Write|Edit|Shell\"\ncommand = \"skill-issue hook kimi\"\ntimeout = 30\n\n[[hooks]]\nevent = \"PostToolUse\"\nmatcher = \"Write\"\ncommand = \"hookah hook kimi\"\ntimeout = 30\n";
    let path = sandbox.write("home/.kimi-code/config.toml", old)?;

    // Act
    sandbox.install(HarnessId::Kimi)?;
    let upgraded: Value = toml_edit::de::from_str(&fs::read_to_string(&path)?)?;

    let repeat = sandbox.setup_plan(HarnessId::Kimi)?.changes().len();
    sandbox.uninstall(HarnessId::Kimi, false)?;
    let remaining: Value = toml_edit::de::from_str(&fs::read_to_string(&path)?)?;

    // Assert
    assert_eq!(repeat, 0);
    assert_eq!(remaining["hooks"], json!([upgraded["hooks"][1]]));
    assert_eq!(
        upgraded["hooks"][0]["matcher"],
        "Write|Edit|Shell|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill"
    );
    assert_eq!(upgraded["hooks"][1]["matcher"], "Write");
    Ok(())
}

#[test]
fn mixed_codex_group_keeps_foreign_matcher_through_upgrade_and_removal() -> TestResult {
    let sandbox = Sandbox::new()?;
    let foreign = json!({"type":"command","command":"hookah hook codex","timeout":15});
    let original = json!({"matcher":"^Bash$","tag":"keep","hooks":[foreign]});
    let mut mixed = original.clone();
    mixed["hooks"]
        .as_array_mut()
        .ok_or("missing group")?
        .push(json!({"type":"command","command":"skill-issue hook codex","timeout":30}));
    let config = json!({"hooks":{"PostToolUse":[mixed]}});
    let json_path = sandbox.write("project/.codex/hooks.json", serde_json::to_vec(&config)?)?;
    let toml_path = sandbox.write(
        "project/.codex/config.toml",
        r#"
[[hooks.PostToolUse]]
matcher = "^Bash$"
tag = "keep"
[[hooks.PostToolUse.hooks]]
type = "command"
command = "hookah hook codex"
timeout = 15
[[hooks.PostToolUse.hooks]]
type = "command"
command = "skill-issue hook codex"
timeout = 30
"#,
    )?;

    sandbox.install(HarnessId::Codex)?;
    let json = read_json(&json_path)?;
    let toml: Value = toml_edit::de::from_str(&fs::read_to_string(&toml_path)?)?;
    let repeat = sandbox.setup_plan(HarnessId::Codex)?.changes().len();
    sandbox.uninstall(HarnessId::Codex, false)?;
    let remaining = read_json(&json_path)?;
    let remaining_toml: Value = toml_edit::de::from_str(&fs::read_to_string(toml_path)?)?;

    let groups = &json["hooks"]["PostToolUse"];
    assert_eq!(groups[0], original);
    assert_eq!(groups[1]["hooks"][0]["command"], "skill-issue hook codex");
    assert!(
        groups[1]["matcher"]
            .as_str()
            .is_some_and(|text| text.contains("mcp_skill[_-]issue_load_skill"))
    );
    assert_eq!(toml["hooks"]["PostToolUse"], *groups);
    assert_eq!(repeat, 0);
    assert_eq!(remaining["hooks"]["PostToolUse"], json!([original]));
    assert_eq!(remaining_toml["hooks"]["PostToolUse"], json!([original]));
    Ok(())
}
