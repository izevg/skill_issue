use std::fs;

use serde_json::json;
use skill_issue_setup::{HarnessId, Program, SetupError, owns_hook_command};

use super::super::TestResult;
use super::super::fixture::{Sandbox, read_json};

#[test]
fn hook_ownership_accepts_supported_home_and_shell_prefixes() {
    // Arrange
    let commands = [
        "$HOME/.local/bin/skill-issue hook codex",
        "\"$HOME/work bin/skill-issue\" hook codex",
        "${HOME}/.local/bin/skill-issue hook codex",
        "~/.local/bin/skill-issue hook codex",
        "mise x -- ~/.local/bin/skill-issue hook codex",
        "C:/tools/skill-issue.exe hook codex",
        "\"C:\\Program Files\\skill-issue.exe\" hook codex",
        "\"/folder\\\"with quotes/skill-issue\" hook codex",
        "\"/folder\\$literal/skill-issue\" hook codex",
        "mise.exe exec -- '/opt/skill-issue' hook codex",
        "  /opt/my\\ bin/skill-issue\thook codex  ",
    ];

    // Act
    let outcomes = commands.map(|command| owns_hook_command(command, HarnessId::Codex));

    // Assert
    assert_eq!(outcomes, [true; 11]);
}

#[test]
fn hook_ownership_rejects_shell_control_syntax_without_extra_arguments() {
    // Arrange
    let commands = [
        "sudo exec -- /opt/skill-issue hook codex",
        "/tmp/part;/skill-issue hook codex",
        "/tmp/part|/skill-issue hook codex",
        "/tmp/part&/skill-issue hook codex",
        "/tmp/part>/skill-issue hook codex",
        "/tmp/part</skill-issue hook codex",
        "/tmp/(part)/skill-issue hook codex",
        "/tmp/part#/skill-issue hook codex",
        "/tmp/part*/skill-issue hook codex",
        "/tmp/part?/skill-issue hook codex",
        "/tmp/[part]/skill-issue hook codex",
        "/tmp/`part`/skill-issue hook codex",
        "/tmp/$(part)/skill-issue hook codex",
        "\"/tmp/$(part)/skill-issue\" hook codex",
        "\"/tmp/`part`/skill-issue\" hook codex",
        "/tmp/\n/skill-issue hook codex",
        "/tmp/\0/skill-issue hook codex",
        "/tmp/\r/skill-issue hook codex",
        "/tmp/skill-issue hook codex\n",
        "\"/tmp/skill-issue hook codex",
        "mise other -- skill-issue hook codex",
        "mise exec configure skill-issue hook codex",
        "$HOMEname/bin/skill-issue hook codex",
        "~root/bin/skill-issue hook codex",
        "/tmp/$HOME/bin/skill-issue hook codex",
    ];

    // Act
    let outcomes = commands.map(|command| owns_hook_command(command, HarnessId::Codex));

    // Assert
    assert_eq!(outcomes, [false; 25]);
}

#[test]
fn program_formats_expandable_home_and_windows_paths() -> TestResult {
    // Arrange
    let input = [
        (
            "$HOME/work bin/skill-issue",
            r#""${HOME}/work bin/skill-issue""#,
        ),
        ("${HOME}/bin/skill-issue", r#""${HOME}/bin/skill-issue""#),
        ("~/bin/skill-issue", r#""${HOME}/bin/skill-issue""#),
        (
            r"C:\Program Files\skill-issue.exe",
            r#""C:/Program Files/skill-issue.exe""#,
        ),
        (
            r"\\server\share\skill-issue.exe",
            r#""//server/share/skill-issue.exe""#,
        ),
        (r"\\?\C:\bin\skill-issue.exe", r#""C:/bin/skill-issue.exe""#),
        ("/opt/skill-issue", "/opt/skill-issue"),
        (
            "/opt/local's bin/skill-issue",
            r"'/opt/local'\''s bin/skill-issue'",
        ),
        (
            r#"$HOME/weird\a"$f`/skill-issue"#,
            r#""${HOME}/weird\\a\"\$f\`/skill-issue""#,
        ),
    ];

    // Act
    let programs = input
        .map(|(path, _)| Program::new(path))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let rendered = programs
        .iter()
        .map(|program| program.shell_executable())
        .collect::<Vec<_>>();
    let ownership = programs
        .iter()
        .map(|program| owns_hook_command(&program.hook_command(HarnessId::Codex), HarnessId::Codex))
        .collect::<Vec<_>>();

    // Assert
    assert_eq!(rendered, input.map(|(_, expected)| expected));
    assert_eq!(ownership, [true; 9]);
    Ok(())
}

#[test]
fn invalid_program_paths_are_not_serialized() {
    // Arrange
    let input = [
        "hookah",
        "\n/opt/skill-issue",
        "/a\r/skill-issue",
        "/a\0/skill-issue",
        r"C:\%PATH%\skill-issue.exe",
        r"C:\!PATH!\skill-issue.exe",
        r#"C:\quo"te\skill-issue.exe"#,
        r"C:\home\$env\skill-issue.exe",
        r"C:\home\`name\skill-issue.exe",
    ];

    // Act
    let invalid = input.map(|path| matches!(Program::new(path), Err(SetupError::InvalidProgram)));

    // Assert
    assert_eq!(invalid, [true; 9]);
}

#[test]
fn uninstall_owns_only_supported_command_forms_in_real_config() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let other = json!({"command":"sudo exec -- skill-issue hook codex"});
    let filename = sandbox.write(
        "project/.codex/hooks.json",
        serde_json::to_vec(&json!({
            "hooks": {"Stop": [{"hooks": [
                other.clone(),
                {"command": "$HOME/.local/bin/skill-issue hook codex"},
                {"command": "~/.local/bin/skill-issue hook codex"},
                {"command": r#""${HOME}/space dir/skill-issue" hook codex"#},
            ]}]}
        }))?,
    )?;

    // Act
    sandbox.uninstall(HarnessId::Codex, false)?;
    let remaining = read_json(&filename)?;

    // Assert
    assert_eq!(remaining, json!({"hooks": {"Stop": [{"hooks": [other]}]}}));
    assert!(fs::metadata(filename).is_ok());
    Ok(())
}
