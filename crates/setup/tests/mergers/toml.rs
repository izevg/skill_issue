use std::fs;

use skill_issue_setup::{HarnessId, Program, Scope, SetupError, apply_setup, plan_setup};

use crate::TestResult;
use crate::fixture::{Sandbox, guard};

fn install_with(sandbox: &Sandbox, harness: HarnessId, executable: &str) -> TestResult {
    let program = Program::new(executable)?;
    let plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        harness,
        Scope::default_for(harness),
        &program,
    )?;
    apply_setup(&plan, guard(&plan))?;
    Ok(())
}

#[test]
fn codex_upgrade_updates_both_mcp_and_hook_commands() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Codex)?;
    let toml_path = sandbox.path("project/.codex/config.toml");

    // Act
    install_with(&sandbox, HarnessId::Codex, "/opt/bin/skill-issue")?;
    let updated = fs::read_to_string(&toml_path)?;

    // Assert
    assert!(updated.contains("command = \"/opt/bin/skill-issue\""));
    assert!(updated.contains("command = \"/opt/bin/skill-issue hook codex\""));
    Ok(())
}

#[test]
fn codex_install_adds_missing_hooks_when_mcp_is_already_current() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let toml_path = sandbox.write(
        "project/.codex/config.toml",
        "[mcp_servers.skill-issue]\ncommand = \"skill-issue\"\nargs = [\"mcp\"]\n",
    )?;

    // Act
    sandbox.install(HarnessId::Codex)?;
    let updated = fs::read_to_string(&toml_path)?;

    // Assert
    assert!(updated.contains("skill-issue hook codex"));
    assert!(updated.contains("[[hooks.SessionStart]]"));
    Ok(())
}

#[test]
fn codex_install_adds_missing_mcp_and_syncs_stale_hook_matcher() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Codex)?;
    let toml_path = sandbox.path("project/.codex/config.toml");
    let without_mcp = fs::read_to_string(&toml_path)?
        .replace("startup|resume|clear|compact|fork", "stale-matcher");
    fs::write(&toml_path, &without_mcp)?;

    // Act
    sandbox.install(HarnessId::Codex)?;
    let synced = fs::read_to_string(&toml_path)?;
    let stripped_mcp = synced
        .split("[mcp_servers.skill-issue]")
        .next()
        .ok_or("expected mcp section")?
        .to_owned();
    fs::write(&toml_path, stripped_mcp)?;
    sandbox.install(HarnessId::Codex)?;
    let restored = fs::read_to_string(&toml_path)?;

    // Assert
    assert!(synced.contains("startup|resume|clear|compact|fork"));
    assert!(restored.contains("[mcp_servers.skill-issue]"));
    Ok(())
}

#[test]
fn codex_uninstall_removes_mcp_only_config_and_preserves_other_mcp_servers() -> TestResult {
    // Arrange
    let solo = Sandbox::new()?;
    let solo_path = solo.write(
        "project/.codex/config.toml",
        "model = \"o3\"\n\n[mcp_servers.skill-issue]\ncommand = \"skill-issue\"\nargs = [\"mcp\"]\n",
    )?;
    let shared = Sandbox::new()?;
    let shared_path = shared.write(
        "project/.codex/config.toml",
        "[mcp_servers.other]\ncommand = \"other\"\nargs = []\n\n[mcp_servers.skill-issue]\ncommand = \"skill-issue\"\nargs = [\"mcp\"]\n",
    )?;

    // Act
    solo.uninstall(HarnessId::Codex, false)?;
    shared.uninstall(HarnessId::Codex, false)?;
    let solo_after = fs::read_to_string(&solo_path)?;
    let shared_after = fs::read_to_string(&shared_path)?;

    // Assert
    assert!(!solo_after.contains("mcp_servers"));
    assert!(solo_after.contains("model = \"o3\""));
    assert!(shared_after.contains("[mcp_servers.other]"));
    assert!(!shared_after.contains("skill-issue"));
    Ok(())
}

#[test]
fn codex_uninstall_respects_original_mcp_servers_header_presence() -> TestResult {
    // Arrange
    let had_table = Sandbox::new()?;
    let had_path = had_table.write("project/.codex/config.toml", "[mcp_servers]\n")?;
    had_table.install(HarnessId::Codex)?;
    fs::write(
        &had_path,
        format!("model = \"o3\"\n{}", fs::read_to_string(&had_path)?),
    )?;

    let no_table = Sandbox::new()?;
    let no_path = no_table.write("project/.codex/config.toml", "model = \"o1\"\n")?;
    no_table.install(HarnessId::Codex)?;
    fs::write(
        &no_path,
        fs::read_to_string(&no_path)?.replace("model = \"o1\"", "model = \"o3\""),
    )?;

    // Act
    had_table.uninstall(HarnessId::Codex, false)?;
    no_table.uninstall(HarnessId::Codex, false)?;
    let had_after = fs::read_to_string(&had_path)?;
    let no_after = fs::read_to_string(&no_path)?;

    // Assert
    assert!(had_after.contains("[mcp_servers]"));
    assert!(!no_after.contains("mcp_servers"));
    Ok(())
}

#[test]
fn codex_rejects_foreign_skill_issue_mcp_on_install_and_preserves_it_on_uninstall() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(
        "project/.codex/config.toml",
        "[mcp_servers.skill-issue]\ncommand = \"skill-issue\"\nargs = [\"serve\"]\n",
    )?;

    // Act
    let install_result = sandbox.setup_plan(HarnessId::Codex);
    sandbox.uninstall(HarnessId::Codex, false)?;
    let after = fs::read_to_string(&path)?;

    // Assert
    assert!(matches!(install_result, Err(SetupError::Parse { .. })));
    assert!(after.contains("args = [\"serve\"]"));
    Ok(())
}

#[test]
fn codex_uninstall_preserves_foreign_hooks_and_groups_with_metadata() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(
        "project/.codex/config.toml",
        "[[hooks.SessionStart]]\ndescription = \"keep\"\n[[hooks.SessionStart.hooks]]\ntype = \"command\"\ncommand = \"skill-issue hook codex\"\ntimeout = 30\n\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"foreign-stop\"\ntimeout = 10\n",
    )?;

    // Act
    sandbox.uninstall(HarnessId::Codex, false)?;
    let after = fs::read_to_string(&path)?;

    // Assert
    assert!(after.contains("description = \"keep\""));
    assert!(after.contains("command = \"foreign-stop\""));
    assert!(!after.contains("skill-issue hook codex"));
    Ok(())
}

#[test]
fn kimi_upgrade_syncs_command_matcher_and_preserves_foreign_hooks_on_uninstall() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Kimi)?;
    let path = sandbox.path("home/.kimi-code/config.toml");

    // Act
    install_with(&sandbox, HarnessId::Kimi, "/opt/bin/skill-issue")?;
    let after_cmd = fs::read_to_string(&path)?;
    fs::write(&path, after_cmd.replace("startup|resume", "stale-matcher"))?;
    install_with(&sandbox, HarnessId::Kimi, "/opt/bin/skill-issue")?;
    let after_matcher = fs::read_to_string(&path)?;
    fs::write(
        &path,
        format!(
            "{after_matcher}\n[[hooks]]\nevent = \"SessionStart\"\nmatcher = \"startup\"\ncommand = \"foreign-kimi\"\ntimeout = 10\n"
        ),
    )?;
    sandbox.uninstall(HarnessId::Kimi, false)?;
    let after_remove = fs::read_to_string(&path)?;

    // Assert
    assert!(after_cmd.contains("command = \"/opt/bin/skill-issue hook kimi\""));
    assert!(after_matcher.contains("matcher = \"startup|resume\""));
    assert!(after_remove.contains("command = \"foreign-kimi\""));
    assert!(!after_remove.contains("skill-issue hook kimi"));
    Ok(())
}
