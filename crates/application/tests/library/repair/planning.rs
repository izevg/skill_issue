use super::*;
use crate::fixtures::{make_raw_skill, make_raw_skill_at};
use skill_issue_application::library::{
    plan_skill_repair, plan_skill_repair_with_keywords, resolve_repair_skill,
};
use skill_issue_domain::safety::KeywordEdit;

#[test]
fn preview_binds_the_inserted_frontmatter_to_the_scoped_artifact() -> Result<(), String> {
    // Arrange
    let fs = MemoryFs::default();
    let pre_image = seed_broken_skill(&fs);
    fs.scanned.borrow_mut().push(make_raw_skill(
        "broken",
        "# Plain body without frontmatter\n",
        11,
    ));

    // Act
    let result = plan_skill_repair(&RepairDeps { fs: &fs }, &global_root(), "broken")
        .map_err(|error| error.to_string())?;
    let plan = result.ok_or("expected a repair preview")?;
    let plan_id = plan.plan_id.as_str();

    // Assert
    assert_eq!(plan_id, PLAN_ID);
    assert_eq!(plan.pre_image_sha256, pre_image);
    assert_eq!(plan.post_image_sha256, POST_SHA);
    assert_eq!(
        plan.frontmatter_diff,
        concat!(
            "--- a/skills/broken/SKILL.md\n+++ b/skills/broken/SKILL.md\n",
            "@@ -0,0 +1,4 @@\n+---\n+name: \"broken\"\n+description: \"\"\n+---\n",
        )
    );
    assert!(fs.events.borrow().is_empty());
    Ok(())
}

#[test]
fn repair_selection_ignores_malformed_shadow_and_other_skill() -> Result<(), String> {
    // Arrange
    let fs = MemoryFs::default();
    let expected = make_raw_skill_at(
        "z-valid",
        "guide",
        "---\nname: guide\ndescription: Example\n---\n",
        30,
    );
    fs.scanned.borrow_mut().extend([
        make_raw_skill_at("a-invalid", "guide", "---\nname: [bad\n---\n", 10),
        make_raw_skill("other", "---\nname: other\ndescription: Example\n---\n", 20),
        expected.clone(),
    ]);

    // Act
    let winner = resolve_repair_skill(&fs, &global_root(), "guide")
        .map_err(|error| error.to_string())?
        .map(|file| file.rel_path);

    // Assert
    assert_eq!(winner, Some(expected.rel_path));
    Ok(())
}

#[test]
fn a_matching_digest_cannot_validate_an_inconsistent_read_length() -> Result<(), String> {
    // Arrange
    let fs = MemoryFs::default();
    seed_broken_skill(&fs);
    fs.files
        .borrow_mut()
        .get_mut("skills/broken/SKILL.md")
        .ok_or("missing repair fixture")?
        .total_bytes += 1;
    let request = repair_req(None, None, RepairMode::DryRun);

    // Act
    let result = repair_skill(&RepairDeps { fs: &fs }, &request);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::PreImageMismatch(
            "skills/broken/SKILL.md".into()
        ))
    );
    Ok(())
}

#[test]
fn preview_rejects_an_invalid_operator_keyword_list() {
    // Arrange
    let fs = MemoryFs::default();
    seed_broken_skill(&fs);
    fs.scanned.borrow_mut().push(make_raw_skill(
        "broken",
        "# Plain body without frontmatter\n",
        11,
    ));
    let invalid = KeywordEdit::Set(vec!["".into()]);

    // Act
    let result = plan_skill_repair_with_keywords(
        &RepairDeps { fs: &fs },
        &global_root(),
        "broken",
        Some(invalid),
    );

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::InvalidArgs(
            "invalid operator frontmatter keywords".into()
        ))
    );
}

#[test]
fn unchanged_valid_keywords_do_not_require_a_repair() -> Result<(), String> {
    // Arrange
    let fs = MemoryFs::default();
    seed_broken_skill(&fs);
    let body = "---\nname: broken\ndescription: Guide\nkeywords: [\"example\"]\n---\n";
    fs.set_digest(body.as_bytes(), PRE_SHA);
    let mut files = fs.files.borrow_mut();
    let read = files
        .get_mut("skills/broken/SKILL.md")
        .ok_or("missing repair fixture")?;
    read.content = body.into();
    read.total_bytes = body.len() as u64;
    drop(files);
    let mut request = repair_req(None, None, RepairMode::DryRun);
    request.keyword_edit = Some(KeywordEdit::Set(vec!["example".into()]));

    // Act
    let outcome = repair_skill(&RepairDeps { fs: &fs }, &request);

    // Assert
    assert_eq!(outcome, Ok(RepairOutcome::NoRepairNeeded));
    Ok(())
}
