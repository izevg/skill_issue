use super::*;

#[test]
fn preview_marks_missing_newline_on_existing_frontmatter_only() {
    // Arrange
    let before = "---\nname: guide\n---";
    let after = "---\nname: guide\nkeywords: [guide]\n---\n# Body\n";

    // Act
    let patch = frontmatter_diff("guide/SKILL.md", before, after);

    // Assert
    assert_eq!(
        patch,
        concat!(
            "--- a/guide/SKILL.md\n+++ b/guide/SKILL.md\n@@ -1,3 +1,4 @@\n",
            "----\n-name: guide\n----\n\\ No newline at end of file\n",
            "+---\n+name: guide\n+keywords: [guide]\n+---\n",
        )
    );
}

#[test]
fn apply_reports_a_guarded_replacement_failure() {
    // Arrange
    let path = "guide/SKILL.md";

    // Act
    let result = map_patch_outcome(PatchOutcome::PostImageMismatch, path);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::PostImageMismatch(path.into()))
    );
}

#[test]
fn proposed_repair_with_duplicate_keys_fails_validation() {
    // Arrange
    let proposed = "---\nname: guide\nname: guide\n---\n";

    // Act
    let result = check_proposed_document(proposed, "guide");

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::PostImageMismatch(
            "proposed repair failed post-image validation".into()
        ))
    );
}
