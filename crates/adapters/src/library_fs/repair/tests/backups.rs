use super::{
    super::tests::{Fixture, TestResult},
    *,
};

#[test]
fn setup_backups_use_a_skill_folder_without_repair_scope() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    // Act
    let path = folder(&repair.directory, "setup", &repair.skill)?;
    // Assert
    assert_eq!(path, repair.directory.join("setup/format"));
    Ok(())
}

#[test]
fn backup_path_rejects_empty_and_dot_components() {
    // Arrange
    let names = ["", ".", "..", "bad/name"];
    // Act
    let observed = names.map(component);
    // Assert
    assert!(
        observed
            .into_iter()
            .all(|result| matches!(result, Err(ApplicationError::InvalidArgs(_))))
    );
}

#[test]
fn replacing_a_backup_directory_invalidates_its_pinned_handle() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    repair.create_backup("before", 1)?;
    let destination = repair.destination()?;
    fs::rename(
        &destination.folder,
        destination.folder.with_extension("retired"),
    )?;
    fs::create_dir(&destination.folder)?;
    // Act
    let result = destination.revalidate(&repair.cache);
    // Assert
    assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
    Ok(())
}

#[test]
fn a_durable_backup_cannot_sync_through_an_unrelated_root() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    repair.create_backup("before", 1)?;
    let destination = repair.destination()?;
    // Act
    let result = destination.sync(&repair.root);
    // Assert
    assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
    Ok(())
}

#[test]
fn durable_backup_manifest_accepts_padding_below_its_read_limit() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    let id = repair.create_backup("original", 14)?;
    let destination = repair.destination()?;
    let file = destination.folder.join(format!("{id}.meta.json"));
    let mut data = fs::read(&file)?;
    data.resize(2_048, b' ');
    fs::write(file, data)?;
    // Act
    let record = destination.manifest(&id)?;
    // Assert
    assert_eq!(record.backup_id, id);
    assert_eq!(record.created_at_ms, 14);
    Ok(())
}

#[test]
#[cfg(unix)]
fn backup_read_and_directory_open_check_the_parent_volume() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    let id = repair.create_backup("original", 1)?;
    let mut destination = repair.destination()?;
    destination.node.id.dev = destination.node.id.dev.wrapping_add(1);
    let mut parent = Node::anchor(destination.folder.parent().ok_or("backup scope parent")?)?;
    parent.id.dev = parent.id.dev.wrapping_add(1);
    // Act
    let read = destination.read(&format!("{id}.bak"), 64);
    let open = directory_child(&parent, &repair.skill.skill_id);
    // Assert
    assert!(matches!(read, Err(ApplicationError::PreImageMismatch(_))));
    assert!(matches!(open, Err(ApplicationError::PreImageMismatch(_))));
    Ok(())
}

#[test]
#[cfg(unix)]
fn backup_publication_refuses_an_existing_stage_without_modifying_it() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    repair.create_backup("original", 1)?;
    let destination = repair.destination()?;
    let staged = destination.folder.join(".revision.bak.tmp");
    fs::write(&staged, b"already staged")?;
    // Act
    let result = publish(&destination.node, "revision.bak", b"replacement");
    let contents = fs::read(staged)?;
    let published = destination.folder.join("revision.bak").try_exists()?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    assert_eq!(contents, b"already staged");
    assert!(!published);
    Ok(())
}

#[cfg(unix)]
#[test]
fn non_directory_ancestors_do_not_count_as_absent_backup_or_cache_paths() -> TestResult {
    // Arrange
    let file = tempfile::NamedTempFile::new()?;
    let path = file.path().join("nested");
    // Act
    let backup = prepare_root(&path);
    let cache = cache_node(&path);
    // Assert
    assert!(matches!(backup, Err(ApplicationError::IoError(_))));
    assert!(matches!(cache, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[test]
fn backup_ancestry_rejects_a_pinned_parent_even_with_a_distinct_path() -> TestResult {
    // Arrange
    let home = tempfile::tempdir()?;
    let child = home.path().join("child");
    fs::create_dir(&child)?;
    let node = Node::anchor(&child)?;
    let ancestor = Node::anchor(home.path())?;
    // Act
    let result = check_ancestry(&node, &ancestor);
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[cfg(unix)]
#[test]
fn backup_sync_propagates_an_unsyncable_descriptor() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let mut node = Node::anchor(dir.path())?;
    node.file = fs::File::open("/dev/null")?;
    // Act
    let result = sync_directory(&node);
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[test]
fn backup_verification_requires_both_plan_and_valid_identifier() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    let (snapshot, _) = super::super::probe(Node::anchor(&repair.root)?, "SKILL.md")?;
    let mut missing_plan = repair.request(snapshot.clone(), "valid".into());
    missing_plan.plan_id = "".into();
    let encoded = repair.request(snapshot, "invalid:backup".into());
    // Act
    let results = [missing_plan, encoded].map(|request| verify_plan(&request));
    // Assert
    assert!(
        results
            .into_iter()
            .all(|result| matches!(result, Err(ApplicationError::InvalidArgs(_))))
    );
    Ok(())
}
