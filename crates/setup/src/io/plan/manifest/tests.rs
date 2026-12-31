use std::fs;
use std::path::Path;

use super::{Entry, Manifest, archive_conflict, directory, save};
use crate::io::plan::{Change, Operation, Plan};
use crate::io::storage::{Snapshot, canonical_target, hash};
use crate::{Result, SetupError};

fn make_change(root: &Path, name: &str, before: &[u8], after: &[u8]) -> Result<Change> {
    let path = canonical_target(&root.join(name))?;
    fs::write(&path, before).map_err(|error| SetupError::io(&path, error))?;
    Change::new(
        path.clone(),
        Snapshot::read(&path)?,
        Some(after.to_vec()),
        false,
    )?
    .ok_or(SetupError::PlanMismatch)
}

fn save_with_forged_manifest(
    operation: Operation,
    selection: &str,
    keep_files: bool,
) -> Result<()> {
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let change = make_change(root.path(), "cfg.json", b"a", b"b")?;
    let files = if keep_files {
        vec![Entry {
            path: change.path().to_path_buf(),
            pre_image_sha256: change.pre_image_sha256(),
            post_image_sha256: change.post_image_sha256(),
        }]
    } else {
        Vec::new()
    };
    let data = root.path().join("data");
    let plan = Plan::build(
        Operation::Setup,
        "claude:project".into(),
        vec![change],
        Some(data.clone()),
    )?;
    let forged = Manifest {
        id: plan.plan_id().into(),
        operation,
        selection: selection.into(),
        created_unix_secs: 1,
        files,
    };
    let dir = directory(&data, plan.plan_id())?;
    fs::create_dir_all(&dir).map_err(|error| SetupError::io(&dir, error))?;
    let path = dir.join("manifest.json");
    let bytes =
        serde_json::to_vec_pretty(&forged).map_err(|error| SetupError::parse(&path, error))?;
    fs::write(&path, bytes).map_err(|error| SetupError::io(&path, error))?;
    save(&plan)
}

#[test]
fn directory_rejects_short_hex_and_non_hex_plan_ids() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let non_hex = "g".repeat(64);

    // Act
    let short_result = directory(root.path(), "abcd");
    let non_hex_result = directory(root.path(), &non_hex);

    // Assert
    assert!(matches!(short_result, Err(SetupError::BackupNotFound(id)) if id == "abcd"));
    assert!(matches!(non_hex_result, Err(SetupError::BackupNotFound(id)) if id == non_hex));
    Ok(())
}

#[test]
fn archive_conflict_records_the_planned_bytes_for_the_matching_edit() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let first = make_change(root.path(), "first.json", b"before-1", b"planned-1")?;
    let second = make_change(root.path(), "second.json", b"before-2", b"planned-2")?;
    let target = second.path().to_path_buf();
    let data = root.path().join("data");
    let plan = Plan::build(
        Operation::Setup,
        "codex:project".into(),
        vec![first, second],
        Some(data.clone()),
    )?;

    // Act
    archive_conflict(&plan, &target)?;
    let key = hash(target.as_os_str().as_encoded_bytes());
    let planned_path = directory(&data, plan.plan_id())?.join(format!("{key}.planned"));
    let planned = fs::read(&planned_path).map_err(|error| SetupError::io(&planned_path, error))?;

    // Assert
    assert_eq!(planned, b"planned-2");
    Ok(())
}

#[test]
fn save_rejects_existing_manifest_with_mismatched_metadata_or_files() {
    // Arrange
    // Each call pre-seeds manifest.json with one mutated field relative to the plan.

    // Act
    let bad_operation = save_with_forged_manifest(Operation::Uninstall, "claude:project", true);
    let bad_selection = save_with_forged_manifest(Operation::Setup, "cursor:project", true);
    let bad_files = save_with_forged_manifest(Operation::Setup, "claude:project", false);

    // Assert
    assert!(matches!(bad_operation, Err(SetupError::PostImage(_))));
    assert!(matches!(bad_selection, Err(SetupError::PostImage(_))));
    assert!(matches!(bad_files, Err(SetupError::PostImage(_))));
}
