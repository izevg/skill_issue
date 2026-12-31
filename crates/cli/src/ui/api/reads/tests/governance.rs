use super::*;
use crate::commands::index_refresh;
use std::fs;

#[test]
fn status_lists_the_indexed_winner_with_its_catalog_fields() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let local = crate::runtime::test_local(temp.path());
    let skill = local.paths.global_skill_root.join("indexed");
    fs::create_dir_all(&skill)?;
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: indexed\ndescription: A fixture skill\n---\nBody\n",
    )?;
    let runtime = Runtime::open(local)?;
    index_refresh(&runtime, false)?;
    let request = Request::read(&b"GET /api/v1/status HTTP/1.1\r\n\r\n"[..])?;

    // Act
    let response = read_status(&runtime, &request)?;

    // Assert
    assert_eq!(response["skills"][0]["skill_id"], "indexed");
    assert_eq!(response["skills"][0]["scope_root_id"], "global");
    assert_eq!(response["skills"][0]["description"], "A fixture skill");
    Ok(())
}
