use skill_issue_application::ports::AliasOverlayStorePort;
use skill_issue_domain::governance::QuarantineReason;

use super::*;
use crate::commands::tests::{TestResult, checked, runtime};

fn deps<'a>(runtime: &'a Runtime, overlay: &'a dyn AliasOverlayStorePort) -> AliasesDeps<'a> {
    AliasesDeps {
        overlay,
        fs: &runtime.fs,
        store: &runtime.store,
        clock: &runtime.clock,
        overlay_enabled: true,
    }
}

#[test]
fn quarantined_entries_retain_their_resolution_and_reason() {
    // Arrange
    let entries = [QuarantinedAliasEntry {
        namespace: "global".into(),
        scope_root_id: Some("global".into()),
        skill_id: "review".into(),
        reason: QuarantineReason::TextDigestMismatch,
        message: "Skill text digest changed".into(),
    }];

    // Act
    let rows = quarantined_json(&entries);

    // Assert
    assert_eq!(
        rows,
        [json!({
            "namespace":"global", "scope_root_id":"global", "skill_id":"review",
            "reason_code":"TEXT_DIGEST_MISMATCH", "message":"Skill text digest changed",
        })]
    );
}

#[test]
fn export_rejects_new_files_in_a_trusted_skill_root() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = runtime(temp.path())?;
    let overlay = runtime.local.paths.overlay_store(&runtime.aliases)?;
    let deps = deps(&runtime, &overlay);
    let path = runtime.local.paths.global_skill_root.join("export.toml");

    // Act
    let result = write_exclusive_export(&runtime, &deps, &path, b"schema_version = 1\n");
    let error = result.err().ok_or("Expected protected export rejection")?;
    let exists = path.try_exists()?;

    // Assert
    assert_eq!(error.envelope["error"]["code"], "GUARDED_WRITE_REQUIRED");
    assert!(!exists);
    Ok(())
}

#[cfg(unix)]
#[test]
fn export_probe_propagates_a_parent_replaced_by_a_file() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = runtime(temp.path())?;
    let overlay = runtime.local.paths.overlay_store(&runtime.aliases)?;
    let deps = deps(&runtime, &overlay);
    let parent = dunce::canonicalize(temp.path())?.join("export");
    fs::write(&parent, "no longer a directory")?;

    // Act
    let result = check_export_target(&runtime, &deps, &parent.join("aliases.toml"));
    let error = result.err().ok_or("Expected an invalid parent error")?;

    // Assert
    assert_eq!(error.envelope["error"]["code"], "INTERNAL_ERROR");
    Ok(())
}

#[test]
fn exclusive_export_preserves_an_existing_destination() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("aliases.toml");
    fs::write(&path, b"operator's file")?;

    // Act
    let result = create_export(&path);
    let error = result
        .err()
        .ok_or("Expected refusal to overwrite the destination")?;
    let contents = fs::read(&path)?;

    // Assert
    assert_eq!(error.envelope["error"]["code"], "GUARDED_WRITE_REQUIRED");
    assert_eq!(contents, b"operator's file");
    Ok(())
}

#[test]
fn import_preview_leaves_the_live_overlay_absent() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = runtime(temp.path())?;
    let overlay = runtime.local.paths.overlay_store(&runtime.aliases)?;
    let deps = deps(&runtime, &overlay);
    let file = temp.path().join("portable.toml");
    fs::write(&file, "schema_version = 1\n")?;
    let params = ImportParams {
        file,
        apply: false,
        plan_id: None,
        expect_sha256: None,
        confirm_maintenance: false,
    };

    // Act
    let report = checked(import_overlay(&deps, &runtime.roots, params))?;
    let updated = runtime.local.paths.aliases_file.try_exists()?;

    // Assert
    assert_eq!(report["status"], "planned");
    assert_eq!(report["active_count"], 0);
    assert!(!updated);
    Ok(())
}
