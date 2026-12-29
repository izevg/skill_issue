use std::fs;
use std::path::Path;

use super::{Change, Plan, Snapshot, canonical_target, report_failure, undo};
use crate::io::plan::Operation;
use crate::{Result, SetupError};

fn change(root: &Path) -> Result<Change> {
    let path = canonical_target(&root.join("target.json"))?;
    fs::write(&path, "before").map_err(|error| SetupError::io(&path, error))?;
    Change::new(
        path.clone(),
        Snapshot::read(&path)?,
        Some(b"after".to_vec()),
        false,
    )?
    .ok_or(SetupError::PlanMismatch)
}

#[test]
fn rollback_rejects_a_foreign_image() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let change = change(root.path())?;
    fs::write(&change.path, "foreign").map_err(|error| SetupError::io(&change.path, error))?;

    // Act
    let result = undo(&change, false);
    let snapshot = Snapshot::read(&change.path)?;

    // Assert
    assert!(matches!(result, Err(SetupError::PreImage { .. })));
    assert_eq!(snapshot.bytes.as_deref(), Some(b"foreign".as_slice()));
    Ok(())
}

#[test]
fn rollback_restores_a_written_image_even_if_write_status_is_uncertain() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let change = change(root.path())?;
    fs::write(&change.path, "after").map_err(|error| SetupError::io(&change.path, error))?;

    // Act
    undo(&change, true)?;
    let snapshot = Snapshot::read(&change.path)?;

    // Assert
    assert_eq!(snapshot.bytes.as_deref(), Some(b"before".as_slice()));
    Ok(())
}

#[test]
fn reported_post_image_failure_archives_the_live_bytes() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let change = change(root.path())?;
    let path = change.path.clone();
    let data = root.path().join("data");
    let plan = Plan::build(
        Operation::Setup,
        "test".into(),
        vec![change],
        Some(data.clone()),
    )?;
    fs::write(&path, "foreign").map_err(|error| SetupError::io(&path, error))?;

    // Act
    let result = report_failure(&plan, SetupError::PostImage(path.clone()));
    let name = format!(
        "{}.{}.observed",
        crate::io::storage::hash(path.as_os_str().as_encoded_bytes()),
        crate::io::storage::hash(b"foreign")
    );
    let archive = data.join("backups/setup").join(plan.plan_id()).join(name);
    let snapshot = Snapshot::read(&archive)?;

    // Assert
    assert!(matches!(result, Err(SetupError::PostImage(_))));
    assert_eq!(snapshot.bytes.as_deref(), Some(b"foreign".as_slice()));
    Ok(())
}
