mod env;
mod library;
mod paths;

use skill_issue_setup::{HarnessId, Scope, detect};

use crate::TestResult;
use crate::fixture::Sandbox;

fn find_detection(
    detections: &[skill_issue_setup::io::Detection],
    harness: HarnessId,
) -> Result<&skill_issue_setup::io::Detection, &'static str> {
    detections
        .iter()
        .find(|entry| entry.harness == harness)
        .ok_or("missing harness detection")
}

#[test]
fn detect_reports_uninstalled_and_unconfigured_harnesses_as_false() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let detections = detect(&sandbox.env, &sandbox.project)?;
    let claude = find_detection(&detections, HarnessId::Claude)?;
    let hermes = find_detection(&detections, HarnessId::Hermes)?;
    let claude_file = claude
        .project
        .first()
        .ok_or("expected claude project file")?;

    // Assert
    assert!(!claude.installed(Scope::Project));
    assert!(!claude_file.configured);
    assert!(!hermes.installed(Scope::Project));
    assert!(hermes.project.is_empty());
    Ok(())
}

#[test]
fn detect_reports_installed_after_setup() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Claude)?;

    // Act
    let detections = detect(&sandbox.env, &sandbox.project)?;
    let claude = find_detection(&detections, HarnessId::Claude)?;

    // Assert
    assert!(claude.installed(Scope::Project));
    Ok(())
}

#[test]
fn detect_ignores_regular_file_at_native_skill_root() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write("project/.claude/skills", "not a directory\n")?;

    // Act
    let detections = detect(&sandbox.env, &sandbox.project)?;
    let claude = find_detection(&detections, HarnessId::Claude)?;

    // Assert
    assert!(claude.divergent_skill_roots.is_empty());
    Ok(())
}

#[test]
fn detect_ignores_regular_files_and_hidden_directories_inside_skill_roots() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write("project/.claude/skills/notes.txt", "readme\n")?;
    sandbox.write("project/.claude/skills/.hidden/SKILL.md", "# hidden\n")?;

    // Act
    let detections = detect(&sandbox.env, &sandbox.project)?;
    let claude = find_detection(&detections, HarnessId::Claude)?;

    // Assert
    assert!(claude.divergent_skill_roots.is_empty());
    Ok(())
}
