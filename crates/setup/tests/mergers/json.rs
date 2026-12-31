use std::fs;

use skill_issue_setup::{HarnessId, Program, Scope, apply_setup, plan_setup};

use crate::TestResult;
use crate::fixture::{Sandbox, guard, read_json};

#[test]
fn zcode_upgrade_updates_legacy_command_hook_with_subcommand_arguments() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(
        "project/.zcode/config.json",
        r#"{"hooks":{"enabled":true,"events":{"SessionStart":[{"hooks":[{"type":"command","command":"skill-issue hook zcode","timeout":30}]}]}}}"#,
    )?;
    let upgraded = Program::new("/opt/bin/skill-issue")?;

    // Act
    let plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::ZCode,
        Scope::Project,
        &upgraded,
    )?;
    apply_setup(&plan, guard(&plan))?;
    let json = read_json(&path)?;

    // Assert
    assert_eq!(
        json["hooks"]["events"]["SessionStart"][0]["hooks"][0]["command"],
        "/opt/bin/skill-issue hook zcode"
    );
    Ok(())
}

#[test]
fn claude_uninstall_preserves_group_with_extra_metadata() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(
        "project/.claude/settings.json",
        r#"{"hooks":{"SessionStart":[{"matcher":".*","description":"keep","hooks":[{"type":"command","command":"skill-issue hook claude","timeout":30}]}]}}"#,
    )?;

    // Act
    sandbox.uninstall(HarnessId::Claude, false)?;
    let json = read_json(&path)?;

    // Assert
    assert_eq!(json["hooks"]["SessionStart"][0]["description"], "keep");
    assert_eq!(
        json["hooks"]["SessionStart"][0]["hooks"],
        serde_json::json!([])
    );
    Ok(())
}

#[test]
fn cursor_uninstall_preserves_user_modified_or_preexisting_version_field() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Cursor)?;
    let path = sandbox.path("project/.cursor/hooks.json");
    let mut modified = read_json(&path)?;
    modified["version"] = serde_json::json!(2);
    fs::write(&path, serde_json::to_vec_pretty(&modified)?)?;

    // Act
    sandbox.uninstall(HarnessId::Cursor, false)?;
    let after_bump = read_json(&path)?;

    // Assert
    assert_eq!(after_bump["version"], 2);
    Ok(())
}

#[test]
fn cursor_uninstall_keeps_version_when_original_had_it_or_other_keys_remain() -> TestResult {
    // Arrange
    let with_original = Sandbox::new()?;
    let orig_path = with_original.write("project/.cursor/hooks.json", "{\"version\": 1}\n")?;
    with_original.install(HarnessId::Cursor)?;
    fs::write(&orig_path, format!("{}\n", fs::read_to_string(&orig_path)?))?;

    let with_sibling = Sandbox::new()?;
    let sib_path = with_sibling.write("project/.cursor/hooks.json", "{\"other\": true}\n")?;
    with_sibling.install(HarnessId::Cursor)?;
    let mut edited = read_json(&sib_path)?;
    edited["other"] = serde_json::json!(false);
    fs::write(&sib_path, serde_json::to_vec_pretty(&edited)?)?;

    // Act
    with_original.uninstall(HarnessId::Cursor, false)?;
    with_sibling.uninstall(HarnessId::Cursor, false)?;
    let original_after = read_json(&orig_path)?;
    let sibling_after = read_json(&sib_path)?;

    // Assert
    assert_eq!(original_after["version"], 1);
    assert_eq!(sibling_after["version"], 1);
    assert_eq!(sibling_after["other"], false);
    Ok(())
}

#[test]
fn zcode_uninstall_removes_setup_enabled_flag_after_user_edit() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.zcode/config.json", "{}\n")?;
    sandbox.install(HarnessId::ZCode)?;
    let mut edited = read_json(&path)?;
    edited["theme"] = serde_json::json!("dark");
    fs::write(&path, serde_json::to_vec_pretty(&edited)?)?;

    // Act
    sandbox.uninstall(HarnessId::ZCode, false)?;
    let after = read_json(&path)?;

    // Assert
    assert_eq!(after, serde_json::json!({"theme": "dark"}));
    Ok(())
}

#[test]
fn zcode_uninstall_preserves_false_enabled_flag_and_foreign_events() -> TestResult {
    // Arrange
    let disabled_box = Sandbox::new()?;
    let disabled_path = disabled_box.write("project/.zcode/config.json", "{}\n")?;
    disabled_box.install(HarnessId::ZCode)?;
    let mut disabled_json = read_json(&disabled_path)?;
    disabled_json["hooks"]["enabled"] = serde_json::json!(false);
    fs::write(&disabled_path, serde_json::to_vec_pretty(&disabled_json)?)?;

    let foreign_box = Sandbox::new()?;
    let foreign_path = foreign_box.write("project/.zcode/config.json", "{}\n")?;
    foreign_box.install(HarnessId::ZCode)?;
    let mut foreign_json = read_json(&foreign_path)?;
    foreign_json["hooks"]["events"]["Custom"] = serde_json::json!([{"command": "other"}]);
    fs::write(&foreign_path, serde_json::to_vec_pretty(&foreign_json)?)?;

    // Act
    disabled_box.uninstall(HarnessId::ZCode, false)?;
    foreign_box.uninstall(HarnessId::ZCode, false)?;
    let disabled_after = read_json(&disabled_path)?;
    let foreign_after = read_json(&foreign_path)?;

    // Assert
    assert_eq!(disabled_after["hooks"]["enabled"], false);
    assert_eq!(foreign_after["hooks"]["enabled"], true);
    assert!(foreign_after["hooks"]["events"]["Custom"].is_array());
    Ok(())
}

#[test]
fn claude_uninstall_preserves_empty_event_present_in_original_config() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(
        "project/.claude/settings.json",
        "{\"hooks\":{\"SessionStart\":[]}}\n",
    )?;
    sandbox.install(HarnessId::Claude)?;
    let mut edited = read_json(&path)?;
    edited["extra"] = serde_json::json!(1);
    fs::write(&path, serde_json::to_vec_pretty(&edited)?)?;

    // Act
    sandbox.uninstall(HarnessId::Claude, false)?;
    let after = read_json(&path)?;

    // Assert
    assert_eq!(after["hooks"]["SessionStart"], serde_json::json!([]));
    assert_eq!(after["extra"], 1);
    Ok(())
}

fn uninstall_antigravity(source: &str) -> crate::TestResultValue<serde_json::Value> {
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.agents/hooks.json", source)?;
    sandbox.uninstall(HarnessId::Antigravity, false)?;
    read_json(&path)
}

#[test]
fn antigravity_uninstall_removes_leading_or_trailing_skill_issue_group() -> TestResult {
    // Arrange
    let leading = "{\n  \"skill-issue\": {\n    \"SessionStart\": [\n      {\n        \"type\": \"command\",\n        \"command\": \"skill-issue hook antigravity\",\n        \"timeout\": 30\n      }\n    ]\n  },\n  \"other\": {\n    \"SessionStart\": []\n  }\n}\n";
    let trailing = "{\n  \"other\": {\n    \"SessionStart\": []\n  },\n  \"skill-issue\": {\n    \"SessionStart\": [\n      {\n        \"type\": \"command\",\n        \"command\": \"skill-issue hook antigravity\",\n        \"timeout\": 30\n      }\n    ]\n  }\n}\n";

    // Act
    let after_leading = uninstall_antigravity(leading)?;
    let after_trailing = uninstall_antigravity(trailing)?;

    // Assert
    assert!(after_leading.get("skill-issue").is_none());
    assert_eq!(
        after_leading["other"]["SessionStart"],
        serde_json::json!([])
    );
    assert!(after_trailing.get("skill-issue").is_none());
    assert_eq!(
        after_trailing["other"]["SessionStart"],
        serde_json::json!([])
    );
    Ok(())
}
