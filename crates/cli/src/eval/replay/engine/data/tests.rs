use std::num::NonZeroU32;

use serde_json::json;

use super::super::test_support::{TestResult, engine, fixture, require};
use super::*;
use crate::runtime::test_local;

#[test]
fn resource_artifacts_are_materialized_with_their_original_bytes() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let row = fixture("R13")?;

    // Act
    let engine = engine(dir.path(), &row)?;
    let path = engine
        .skill_paths
        .get("pdf-extract")
        .ok_or("Missing indexed skill")?;
    let bytes = fs::read(path.with_file_name("scripts").join("extract.py"))?;

    // Assert
    assert_eq!(bytes, b"def extract_tables(path):\n    return []\n");
    Ok(())
}

#[test]
fn replay_reads_the_real_scoped_invocation_override() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let local = test_local(dir.path());
    let row = json!({});
    let project = dunce::canonicalize(dir.path())?;
    let key = serde_json::to_string(&project.to_string_lossy())?;
    fs::write(
        &local.paths.config_file,
        format!("[projects.{key}.scorer.invocation]\nmax_posts_per_session=3\n"),
    )?;
    let config = require(configuration(&local, &row, true))?;

    // Act
    let override_config = config.load_project_override(&project.to_string_lossy())?;

    // Assert
    assert_eq!(
        override_config,
        Some(ProjectInvocationOverride {
            max_posts_per_session: NonZeroU32::new(3).map(PostLimit::AtMost),
            ..ProjectInvocationOverride::default()
        })
    );
    Ok(())
}
