use super::*;

fn global(path: &Path) -> Result<ScopedSkillRoot, Failure> {
    Ok(ScopedSkillRoot {
        scope_root_id: "global".into(),
        scope_kind: RootKind::Global,
        project_key: None,
        root_path: path_text(path)?,
        priority: 10,
        portable_namespace: Some("global".into()),
    })
}

#[test]
fn setup_uses_the_selected_operator_home_and_data_directory() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let local = test_local(temp.path());

    // Act
    let environment = local.setup_env()?;

    // Assert
    assert_eq!(environment.home, Some(temp.path().join("home")));
    assert_eq!(environment.data_dir, Some(temp.path().join("data")));
    Ok(())
}

#[test]
fn a_global_root_that_is_a_file_is_ignored() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let local = test_local(temp.path());
    fs::create_dir_all(temp.path().join("home"))?;
    fs::write(&local.paths.global_skill_root, "")?;
    let root = global(&local.paths.global_skill_root)?;

    // Act
    let (roots, _) = local.roots(&root)?;

    // Assert
    assert_eq!(roots.len(), 0);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_global_root_with_a_file_ancestor_reports_the_io_error() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let local = test_local(temp.path());
    fs::create_dir_all(temp.path().join("home"))?;
    fs::write(&local.paths.global_skill_root, "")?;
    let root = global(&local.paths.global_skill_root.join("nested"))?;

    // Act
    let result = local.roots(&root).err().map(|error| error.exit);

    // Assert
    assert_eq!(result, Some(1));
    Ok(())
}

#[test]
fn operation_id_clears_only_the_sign_bit() -> Result<(), Failure> {
    // Arrange
    let sample = 0xf121_3456_789a_bcde_u64;

    // Act
    let id = id(|bytes| {
        bytes.copy_from_slice(&sample.to_le_bytes());
        Ok(())
    })?;

    // Assert
    assert_eq!(id, 0x7121_3456_789a_bcde);
    Ok(())
}

#[test]
fn build_target_reports_the_compiled_triple() {
    // Arrange
    let expected = env!("SKILL_ISSUE_TARGET");

    // Act
    let target = build_target();

    // Assert
    assert_eq!(target, expected);
}
