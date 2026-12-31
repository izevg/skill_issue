use std::collections::BTreeSet;

use skill_issue_domain::safety::find_missing_resource_refs;

fn missing(body: &str) -> Vec<String> {
    find_missing_resource_refs(body, &BTreeSet::new())
        .into_iter()
        .map(|diagnostic| diagnostic.message)
        .collect()
}

#[test]
fn escaped_brackets_and_matched_code_spans_are_skipped_before_the_next_link() {
    // Arrange
    let body = "See \\[escaped](ignored.md) ``embedded ` and [code](ignored.md)`` [file](x).";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(refs, ["referenced resource 'x' does not exist"]);
}

#[test]
fn uneven_code_delimiter_runs_do_not_hide_later_links() {
    // Arrange
    let body = "See `unclosed [file](visible.md) and ``unclosed";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(refs, ["referenced resource 'visible.md' does not exist"]);
}

#[test]
fn an_escaped_bracket_at_the_start_of_prose_does_not_open_a_link() {
    // Arrange
    let body = "\\[escaped](hidden.md) [visible](next.md)";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(refs, ["referenced resource 'next.md' does not exist"]);
}

#[test]
fn reference_image_does_not_consume_its_enclosing_link_label() {
    // Arrange
    let body = "[manual ![cover][a]](manual.md)\n\n[a]: cover.png";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(
        refs,
        [
            "referenced resource 'cover.png' does not exist",
            "referenced resource 'manual.md' does not exist",
        ]
    );
}

#[test]
fn a_longer_delimiter_does_not_close_an_inline_code_span() {
    // Arrange
    let body = "See `` text ``` [code](ignored.md) `` then [file](visible.md)";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(refs, ["referenced resource 'visible.md' does not exist"]);
}

#[test]
fn fence_closes_only_on_a_matching_run_without_trailing_text() {
    // Arrange
    let body =
        "~~~markdown\n```\n[code](one.md)\n~~~ suffix\n[code](two.md)\n~~~~\n[prose](visible.md)";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(refs, ["referenced resource 'visible.md' does not exist"]);
}

#[test]
fn reference_labels_accept_at_most_999_characters_and_match_single_character_ids() {
    // Arrange
    let max = "é".repeat(999);
    let too_long = format!("{max}x");
    let body = format!(
        "[max][{max}] [too long][{too_long}] [short][a](ignored.md)\n\n[{max}]: max.md\n[{too_long}]: oversized.md\n[a]: short.md"
    );

    // Act
    let refs = missing(&body);

    // Assert
    assert_eq!(
        refs,
        [
            "referenced resource 'max.md' does not exist",
            "referenced resource 'short.md' does not exist",
        ]
    );
}

#[test]
fn nested_parentheses_in_local_filenames_do_not_terminate_the_destination() {
    // Arrange
    let body = "[doc](guide(section(v2)).md#intro) [empty title](<other.md> \"See (2)\") [next](x)";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(
        refs,
        [
            "referenced resource 'guide(section(v2)).md' does not exist",
            "referenced resource 'other.md' does not exist",
            "referenced resource 'x' does not exist",
        ]
    );
}

#[test]
fn absolute_targets_are_ignored_and_colons_in_relative_filenames_are_retained() {
    // Arrange
    let body = "[abs](/file) [remote](git+ssh://repo) [local](notes/name:part.md) [empty scheme](:file.md)";

    // Act
    let refs = missing(body);

    // Assert
    assert_eq!(
        refs,
        [
            "referenced resource 'notes/name:part.md' does not exist",
            "referenced resource ':file.md' does not exist",
        ]
    );
}
