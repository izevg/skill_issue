use std::fs;

use super::{
    super::tests::{Fixture, TestResult},
    *,
};

#[test]
fn rollback_review_selects_newest_and_does_not_modify_the_live_file() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    let older = repair.create_backup("early original", 10)?;
    let newer = repair.create_backup("newer original", 12)?;
    // Act
    let preview = rollback(
        Node::anchor(&repair.root)?,
        (&repair.directory, &repair.cache),
        &repair.skill,
        None,
        true,
    )?;
    let unconfirmed = rollback(
        Node::anchor(&repair.root)?,
        (&repair.directory, &repair.cache),
        &repair.skill,
        Some(&older),
        false,
    )?;
    let unchanged = fs::read(&repair.path)?;
    // Assert
    let results = [preview, unconfirmed]
        .map(|selection| selection.map(|revision| (revision.backup_id, revision.applied)));
    assert_eq!(results, [Some((newer, false)), Some((older, false))]);
    assert_eq!(unchanged, b"live");
    Ok(())
}

#[test]
fn rollback_selection_requires_every_target_identity_field() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    let id = repair.create_backup("original", 1)?;
    let destination = repair.destination()?;
    let manifest = destination.manifest(&id)?;
    let mut scope = repair.skill.clone();
    scope.scope_root_id = "other-root".into();
    let mut skill = repair.skill.clone();
    skill.skill_id = "other-skill".into();
    let mut relative = repair.skill.clone();
    relative.target_rel_path = "elsewhere/SKILL.md".into();
    let different = repair.root.join("other/SKILL.md");
    // Act
    let matched = [
        same_target(&manifest, "other-id", &repair.skill, &repair.path),
        same_target(&manifest, &id, &scope, &repair.path),
        same_target(&manifest, &id, &skill, &repair.path),
        same_target(&manifest, &id, &repair.skill, &different),
        same_target(&manifest, &id, &relative, &repair.path),
    ];
    // Assert
    assert_eq!(matched, [false; 5]);
    Ok(())
}
