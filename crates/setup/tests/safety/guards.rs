use std::fs;

use skill_issue_setup::io::ApplyGuard;
use skill_issue_setup::{HarnessId, SetupError, apply_setup};

use super::super::TestResult;
use super::super::fixture::{Sandbox, guard, read_json};

#[test]
fn stale_multifile_plan_does_not_write_the_other_codex_file() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let toml = sandbox.write("project/.codex/config.toml", "# original\n")?;
    let json = sandbox.write("project/.codex/hooks.json", "{}\n")?;
    let plan = sandbox.setup_plan(HarnessId::Codex)?;
    fs::write(&json, r#"{"userSettings":true}"#)?;

    // Act
    let result = apply_setup(&plan, guard(&plan));

    // Assert
    assert!(matches!(result, Err(SetupError::PreImage { .. })));
    assert_eq!(fs::read_to_string(toml)?, "# original\n");
    assert_eq!(fs::read_to_string(json)?, r#"{"userSettings":true}"#);
    assert!(!sandbox.manifest(&plan).exists());
    Ok(())
}

#[test]
fn file_appearing_after_an_absent_plan_is_refused() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    fs::create_dir(sandbox.path("project/.cursor"))?;
    let plan = sandbox.setup_plan(HarnessId::Cursor)?;
    let path = sandbox.write("project/.cursor/hooks.json", r#"{"version":1}"#)?;

    // Act
    let result = apply_setup(&plan, guard(&plan));

    // Assert
    assert_eq!(plan.pre_image_sha256(), "absent");
    assert!(matches!(result, Err(SetupError::PreImage { .. })));
    assert_eq!(fs::read_to_string(path)?, r#"{"version":1}"#);
    Ok(())
}

#[test]
fn replacement_with_identical_bytes_changes_the_plan_identity() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.cursor/hooks.json", r#"{"version":1}"#)?;
    #[cfg(not(unix))]
    std::thread::sleep(std::time::Duration::from_millis(25));
    let replacement = sandbox.write("project/.cursor/replacement", r#"{"version":1}"#)?;
    let original = sandbox.setup_plan(HarnessId::Cursor)?;
    fs::rename(replacement, &path)?;

    // Act
    let replanned = sandbox.setup_plan(HarnessId::Cursor)?;
    let result = apply_setup(&replanned, guard(&original));

    // Assert
    assert_eq!(replanned.pre_image_sha256(), original.pre_image_sha256());
    assert_ne!(replanned.plan_id(), original.plan_id());
    assert!(matches!(result, Err(SetupError::PlanMismatch)));
    assert_eq!(fs::read_to_string(path)?, r#"{"version":1}"#);
    Ok(())
}

#[test]
fn replacing_only_the_parent_invalidates_setup_before_backups() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let source = r#"{"version":1}"#;
    let path = sandbox.write("project/.cursor/hooks.json", source)?;
    let parent = sandbox.path("project/.cursor");
    let saved = sandbox.path("project/saved");
    let plan = sandbox.setup_plan(HarnessId::Cursor)?;
    fs::rename(&parent, &saved)?;
    fs::create_dir(&parent)?;
    fs::rename(saved.join("hooks.json"), &path)?;

    // Act
    let result = apply_setup(&plan, guard(&plan));

    // Assert
    assert!(
        matches!(result, Err(SetupError::PreImage { actual, .. }) if actual == "parent directory changed")
    );
    assert!(!sandbox.manifest(&plan).exists());
    assert_eq!(fs::read_to_string(path)?, source);
    Ok(())
}

#[cfg(unix)]
#[test]
fn substituting_a_symlink_redirect_for_the_parent_invalidates_setup() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.cursor/hooks.json", "{}")?;
    let parent = sandbox.path("project/.cursor");
    let saved = sandbox.path("project/saved");
    let plan = sandbox.setup_plan(HarnessId::Cursor)?;
    fs::rename(&parent, &saved)?;
    std::os::unix::fs::symlink(&saved, &parent)?;

    // Act
    let result = apply_setup(&plan, guard(&plan));

    // Assert
    assert!(
        matches!(result, Err(SetupError::PreImage { actual, .. }) if actual == "parent directory changed")
    );
    assert!(!sandbox.manifest(&plan).exists());
    assert_eq!(fs::read_to_string(path)?, "{}");
    Ok(())
}

#[test]
fn newly_created_parent_invalidates_an_absent_plan() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let plan = sandbox.setup_plan(HarnessId::Cursor)?;
    fs::create_dir(sandbox.path("project/.cursor"))?;

    // Act
    let result = apply_setup(&plan, guard(&plan));

    // Assert
    assert!(
        matches!(result, Err(SetupError::PreImage { actual, .. }) if actual == "parent directory changed")
    );
    assert!(!sandbox.path("project/.cursor/hooks.json").exists());
    Ok(())
}

#[test]
fn setup_plan_reports_distinct_operations_fingerprints_and_divergent_roots() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write("project/.codex/skills/native/SKILL.md", "native")?;
    sandbox.write("project/.codex/config.toml", "# original\n")?;
    sandbox.write("project/.codex/hooks.json", "{}")?;
    let expected_pre = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";

    // Act
    let setup = sandbox.setup_plan(HarnessId::Codex)?;
    let paths_and_images = setup
        .changes()
        .map(|edit| {
            (
                edit.path().to_path_buf(),
                edit.pre_image_sha256(),
                edit.post_image_sha256(),
            )
        })
        .collect::<Vec<_>>();
    apply_setup(&setup, guard(&setup))?;
    let uninstall = sandbox.uninstall_plan(HarnessId::Codex, false)?;
    let no_edit = sandbox.setup_plan(HarnessId::Codex)?;

    // Assert
    assert_eq!(setup.operation(), skill_issue_setup::io::Operation::Setup);
    assert_eq!(
        uninstall.operation(),
        skill_issue_setup::io::Operation::Uninstall
    );
    assert_eq!(
        setup.divergent_skill_roots(),
        [sandbox.path("project/.codex/skills")]
    );
    assert_eq!(paths_and_images[1].1, expected_pre);
    assert_eq!(paths_and_images[1].2.len(), 64);
    assert_eq!(setup.pre_image_sha256().len(), 64);
    assert_eq!(no_edit.pre_image_sha256(), "absent");
    Ok(())
}

#[test]
fn concurrent_applies_of_the_same_plan_admit_one_replacement() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let file = sandbox.write("project/.cursor/hooks.json", r#"{"version":1}"#)?;
    let plan = sandbox.setup_plan(HarnessId::Cursor)?;
    let start = std::sync::Barrier::new(2);
    let worker = || {
        start.wait();
        apply_setup(&plan, guard(&plan))
    };

    // Act
    let (left, right) = std::thread::scope(|threads| {
        let left = threads.spawn(worker);
        let right = threads.spawn(worker);
        (left.join(), right.join())
    });
    let outcomes = [
        left.map_err(|_| "left worker panicked")?,
        right.map_err(|_| "right worker panicked")?,
    ];
    let installed = read_json(&file)?;

    // Assert
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(result, Err(SetupError::PreImage { .. })))
            .count(),
        1
    );
    assert_eq!(
        installed["hooks"]["stop"][0]["command"],
        "skill-issue hook cursor"
    );
    Ok(())
}

#[test]
fn plan_digest_and_maintenance_confirmation_bind_the_write() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let plan = sandbox.setup_plan(HarnessId::Cursor)?;

    // Act
    let unconfirmed = apply_setup(
        &plan,
        ApplyGuard {
            confirm_maintenance: false,
            ..guard(&plan)
        },
    );
    let wrong_plan = apply_setup(
        &plan,
        ApplyGuard {
            plan_id: "other",
            ..guard(&plan)
        },
    );
    let wrong_digest = apply_setup(
        &plan,
        ApplyGuard {
            expect_sha256: "some digest",
            ..guard(&plan)
        },
    );

    // Assert
    assert!(matches!(unconfirmed, Err(SetupError::GuardRequired)));
    assert!(matches!(wrong_plan, Err(SetupError::PlanMismatch)));
    assert!(matches!(wrong_digest, Err(SetupError::PreImage { .. })));
    assert!(!sandbox.path("project/.cursor").exists());
    Ok(())
}

#[test]
fn deterministic_preview_and_one_time_backup_use_exact_pre_image() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/.qoder/settings.json", "{}\n")?;
    let plan = sandbox.setup_plan(HarnessId::Qoder)?;
    let repeated = sandbox.setup_plan(HarnessId::Qoder)?;
    let preview = plan
        .changes()
        .next()
        .ok_or("missing config change")?
        .unified_diff();
    let planned_pre_image = plan.pre_image_sha256().to_owned();

    // Act
    apply_setup(&plan, guard(&plan))?;
    let manifest = read_json(&sandbox.manifest(&plan))?;
    let modified = r#"{"theme":"dark","hooks":{}}"#;
    fs::write(path, modified)?;
    sandbox.install(HarnessId::Qoder)?;

    // Assert
    assert_eq!(plan.plan_id(), repeated.plan_id());
    assert_eq!(manifest["files"][0]["pre_image_sha256"], planned_pre_image);
    assert!(preview.contains("\n@@ -1,1 +1,"));
    assert!(preview.contains("\n-{}\n"));
    assert_eq!(
        fs::read_to_string(sandbox.path("project/.qoder/settings.json.skill-issue.bak"))?,
        "{}\n"
    );
    Ok(())
}

#[test]
fn uninstall_prunes_a_config_and_directory_created_by_setup() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Cursor)?;

    // Act
    sandbox.uninstall(HarnessId::Cursor, false)?;
    let repeat = sandbox
        .uninstall_plan(HarnessId::Cursor, false)?
        .changes()
        .len();

    // Assert
    assert!(!sandbox.path("project/.cursor").exists());
    assert_eq!(repeat, 0);
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlinked_harness_directory_cannot_redirect_a_project_install() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let foreign = sandbox.write("outside/settings.json", "{}\n")?;
    std::os::unix::fs::symlink(sandbox.path("outside"), sandbox.path("project/.claude"))?;

    // Act
    let plan = sandbox.setup_plan(HarnessId::Claude);
    let detected = skill_issue_setup::detect(&sandbox.env, &sandbox.project)?;
    let claude = detected
        .iter()
        .find(|entry| entry.harness == HarnessId::Claude)
        .ok_or("missing Claude status")?;

    // Assert
    assert!(matches!(plan, Err(SetupError::InvalidFileType(_))));
    assert_eq!(detected.len(), 11);
    assert!(
        claude
            .project_diagnostic
            .as_deref()
            .is_some_and(|message| message.contains("INVALID_FILE_TYPE"))
    );
    assert_eq!(fs::read_to_string(foreign)?, "{}\n");
    Ok(())
}

#[test]
fn uninstall_clears_active_provenance_and_reinstall_backs_up_the_new_config() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let active = sandbox.path("data/backups/setup/active");
    let manual = r#"{ "version": 1, "theme": "dark" }"#;
    sandbox.install(HarnessId::Cursor)?;

    // Act
    let entries_before = fs::read_dir(&active)?.collect::<std::io::Result<Vec<_>>>()?;
    sandbox.uninstall(HarnessId::Cursor, false)?;
    let entries_after = fs::read_dir(&active)?.collect::<std::io::Result<Vec<_>>>()?;
    sandbox.write("project/.cursor/hooks.json", manual)?;
    sandbox.install(HarnessId::Cursor)?;
    let backup = fs::read_to_string(sandbox.path("project/.cursor/hooks.json.skill-issue.bak"))?;

    // Assert
    assert_eq!(entries_before.len(), 1);
    assert!(entries_after.is_empty());
    assert_eq!(backup, manual);
    Ok(())
}
