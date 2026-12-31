use std::collections::BTreeSet;

use skill_issue_domain::safety::{
    KeywordEdit, SkillIssueCode, SkillIssueSeverity, find_missing_resource_refs,
    find_missing_resource_refs_in_root, frontmatter_text, parse_and_validate_skill_md,
    plan_frontmatter_repair, resolve_root_relative_target,
};

#[test]
fn library_diagnostic_wire_codes_round_trip_as_canonical_uppercase() {
    // Arrange
    use SkillIssueCode::*;
    let contract = [
        (InvalidFrontmatter, "INVALID_FRONTMATTER"),
        (DuplicateKey, "DUPLICATE_KEY"),
        (DuplicateSkillId, "DUPLICATE_SKILL_ID"),
        (MissingName, "MISSING_NAME"),
        (MissingDescription, "MISSING_DESCRIPTION"),
        (DescriptionTooLong, "DESCRIPTION_TOO_LONG"),
        (InvalidSkillId, "INVALID_SKILL_ID"),
        (MissingKeywords, "MISSING_KEYWORDS"),
        (OversizedBody, "OVERSIZED_BODY"),
        (MixedLineEndings, "MIXED_LINE_ENDINGS"),
        (MissingSkillMd, "MISSING_SKILL_MD"),
        (ResourceMissingRef, "RESOURCE_MISSING_REF"),
    ];

    // Act
    let encoded = contract.map(|(code, _)| code.wire_code());
    let decoded = contract.map(|(_, wire)| SkillIssueCode::parse_wire_code(wire));

    // Assert
    assert_eq!(encoded, contract.map(|(_, wire)| wire));
    assert_eq!(decoded, contract.map(|(code, _)| Some(code)));
}

#[test]
fn invalid_explicit_id_falls_back_to_the_directory_slug() {
    // Arrange
    let raw = "---\nid: 'invalid id'\ndescription: Used in repair\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "custom-dir");

    // Assert
    assert_eq!(report.resolved_id, "custom-dir");
    assert_eq!(report.diagnostics[0].code, SkillIssueCode::InvalidSkillId);
    assert!(!report.recommendable);
}

#[test]
fn closing_delimiter_requires_exact_line_not_prefix() {
    // Arrange
    let raw = "---\nname: demo\n---foo\ndescription: hi\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::InvalidFrontmatter)
    );
}

#[test]
fn surgical_repair_preserves_explicit_id_comments_and_custom_fields() -> Result<(), &'static str> {
    // Arrange
    let raw = "---\nid: custom-id\n# note\nowner: team\n---\nBody text\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "dir-slug");
    let repaired = report.proposed_repair.ok_or("expected surgical repair")?;

    // Assert
    assert_eq!(report.resolved_id, "custom-id");
    assert!(repaired.contains("id: custom-id"));
    assert!(repaired.contains("# note"));
    assert!(repaired.contains("owner: team"));
    assert!(repaired.ends_with("Body text\n"));
    Ok(())
}

#[test]
fn mixed_line_endings_require_manual_resolution_without_repair() {
    // Arrange
    let raw = "---\r\nname: demo\r\ndescription: ok\n---\r\nBody\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert!(report.manual_resolution_required);
    assert_eq!(report.proposed_repair, None);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::MixedLineEndings)
    );
}

#[test]
fn duplicate_frontmatter_key_is_rejected() {
    // Arrange
    let raw = "---\nname: a\nname: b\n---\nBody\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "a");

    // Assert
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::DuplicateKey)
    );
}

#[test]
fn unquoted_second_mapping_separator_is_invalid() {
    // Arrange
    let raw = "---\nname: demo\ndescription: foo: bar\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert_eq!(
        report.diagnostics[0].code,
        SkillIssueCode::InvalidFrontmatter
    );
}

#[test]
fn unknown_flow_collection_is_accepted() {
    // Arrange
    let raw = "---\nname: demo\ndescription: useful\ncustom: [one, two]\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert!(report.recommendable);
}

#[test]
fn unknown_block_collection_is_accepted() {
    // Arrange
    let raw = "---\nname: demo\ndescription: useful\ncustom:\n  - one\n  - two\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert!(report.recommendable);
}

#[test]
fn conflicts_rejects_nonstring_sequence_members() {
    // Arrange
    let raw = "---\nname: demo\ndescription: useful\nconflicts: [other, true]\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert_eq!(
        report.diagnostics[0].code,
        SkillIssueCode::InvalidFrontmatter
    );
}

#[test]
fn nested_metadata_accepts_trimmed_conflict_aliases() {
    // Arrange
    let raw = "---\nname: demo\ndescription: useful\nconflicts: [alpha]\nmetadata:\n  conflicts: \" beta, , gamma \"\n  conflicts_with: [\" delta \", \"\"]\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");
    let conflicts = report
        .frontmatter
        .map(|frontmatter| frontmatter.conflicts_with);

    // Assert
    assert_eq!(
        conflicts,
        Some(
            ["alpha", "beta", "gamma", "delta"]
                .map(str::to_owned)
                .to_vec()
        )
    );
}

#[test]
fn blank_name_repair_replaces_only_its_value_span() {
    // Arrange
    let raw = "---\nname: \"\" # note\ndescription: useful\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert_eq!(
        report.proposed_repair.as_deref(),
        Some("---\nname: \"demo\" # note\ndescription: useful\n---\n")
    );
}

#[test]
fn delimiter_only_mixed_line_endings_require_manual_resolution() {
    // Arrange
    let raw = "---\r\nid: explicit\n---\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert_eq!(report.diagnostics[0].code, SkillIssueCode::MixedLineEndings);
}

#[test]
fn numeric_description_is_rejected_by_typed_validation() {
    // Arrange
    use skill_issue_domain::safety::{ParsedFrontmatter, YamlValue, validate_parsed_frontmatter};
    let parsed = ParsedFrontmatter {
        fields: [("description".to_owned(), YamlValue::Int(42))].into(),
    };

    // Act
    let result = validate_parsed_frontmatter(&parsed);

    // Assert
    assert_eq!(result, Err(SkillIssueCode::InvalidFrontmatter));
}

#[test]
fn find_missing_resource_refs_flags_unresolved_relative_links_and_ignores_external_or_fenced() {
    // Arrange
    let md = "---\nname: demo\ndescription: Demo.\n---\n\nSee [ok](references/present.md), [broken](references/not-found.md), [ext](https://example.com), [mail](mailto:a@b.c), and [sec](#heading).\n```md\n[ignored](references/in-code.md)\n```\n";
    let existing = BTreeSet::from(["references/present.md"]);

    // Act
    let diagnostics = find_missing_resource_refs(md, &existing);

    // Assert
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, SkillIssueCode::ResourceMissingRef);
    assert_eq!(diagnostics[0].severity, SkillIssueSeverity::Warning);
    assert!(diagnostics[0].message.contains("references/not-found.md"));
}

#[test]
fn triple_backtick_spans_leave_inline_and_reference_links_in_prose() {
    // Arrange
    let body = r#"```[code](hidden.md)``` see [manual][manual-id] and [local](here.md)
Then [next](later.md) and [after][].

[manual-id]: references/manual.md
[after]: assets/after.png

~~~example `ticks`
[ignored](fenced.md)
~~~
```rust
[ignored](example.md)
```"#;
    let existing = BTreeSet::new();
    let missing = SkillIssueCode::ResourceMissingRef;

    // Act
    let diagnostics = find_missing_resource_refs(body, &existing);
    let observed: Vec<_> = diagnostics
        .iter()
        .map(|issue| (issue.code, issue.message.as_str()))
        .collect();

    // Assert
    assert_eq!(
        observed,
        [
            (
                missing,
                "referenced resource 'references/manual.md' does not exist"
            ),
            (missing, "referenced resource 'here.md' does not exist"),
            (missing, "referenced resource 'later.md' does not exist"),
            (
                missing,
                "referenced resource 'assets/after.png' does not exist"
            ),
        ]
    );
}

#[test]
fn used_reference_links_resolve_normalized_labels_and_skip_code_and_remote_targets() {
    // Arrange
    let body = r#"See [manual][Manual   ID], [Collapsed][], [SHORT], [ok], [alias] and [inline](missing.md).
[web] [secure] [mail] [section] `[example]` ``[example]`` [hidden]
~~~
[example]
[hidden]: fenced.md
~~~

[manual id]: <references/missing manual.md> "Guide"
[manual id]: ignored-duplicate.md
[collapsed]: assets/image.png
[short]: scripts/demo.sh
[alias]: ./missing.md#example
[ok]: references/present.md
[unused]: unused.md
[web]: http://example.org
[secure]: https://example.org
[mail]: mailto:x@example.org
[section]: #top
[example]: in-code.md"#;
    let existing = BTreeSet::from(["references/present.md"]);

    // Act
    let diagnostics = find_missing_resource_refs(body, &existing);
    let missing: Vec<_> = diagnostics
        .iter()
        .map(|issue| issue.message.as_str())
        .collect();

    // Assert
    assert_eq!(
        missing,
        [
            "referenced resource 'references/missing manual.md' does not exist",
            "referenced resource 'assets/image.png' does not exist",
            "referenced resource 'scripts/demo.sh' does not exist",
            "referenced resource 'missing.md' does not exist",
        ]
    );
}

#[test]
fn folded_and_literal_block_scalars_parse_into_skill_frontmatter() -> Result<(), &'static str> {
    // Arrange
    let md = "---\nname: motion-router\ndescription: >-\n  Use for UI/UX motion design,\n  transitions, and SVG graphics.\nkeywords:\n  - motion\n  - svg\n---\n\n# Motion\n";

    // Act
    let report = parse_and_validate_skill_md(md, "motion-router");
    let fm = report.frontmatter.as_ref().ok_or("expected frontmatter")?;

    // Assert
    assert!(report.recommendable);
    assert_eq!(fm.name.as_deref(), Some("motion-router"));
    assert_eq!(
        fm.description.as_deref(),
        Some("Use for UI/UX motion design, transitions, and SVG graphics.")
    );
    assert_eq!(fm.keywords, ["motion", "svg"]);
    Ok(())
}

#[test]
fn literal_block_scalar_preserves_newlines_and_rejects_malformed_header() -> Result<(), &'static str>
{
    // Arrange
    let valid = "---\nname: demo\ndescription: |\n  Line one.\n  Line two.\n---\nBody\n";
    let invalid = "---\nname: demo\ndescription: >-- bad\n  Line one.\n---\nBody\n";

    // Act
    let ok_report = parse_and_validate_skill_md(valid, "demo");
    let bad_report = parse_and_validate_skill_md(invalid, "demo");
    let fm = ok_report
        .frontmatter
        .as_ref()
        .ok_or("expected frontmatter")?;

    // Assert
    assert!(ok_report.recommendable);
    assert_eq!(fm.description.as_deref(), Some("Line one.\nLine two.\n"));
    assert!(
        bad_report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::InvalidFrontmatter)
    );
    Ok(())
}

#[test]
fn root_relative_links_resolve_sibling_and_directory_targets_while_rejecting_missing_and_escapes() {
    // Arrange
    let md = concat!(
        "---\nname: power-bi\ndescription: BI.\nkeywords: [dax]\n---\n",
        "See [dir](references), [dir2](references/), [sib](../sibling/SKILL.md), ",
        "[shared](../references/api.md), [nested](../../frontend-common/), ",
        "[gone](missing/SKILL.md), and [escape](../../../../etc/passwd).\n"
    );
    let existing = BTreeSet::from(["references/a.md"]);
    let in_root = BTreeSet::from([
        "skills/da/sibling/SKILL.md",
        "skills/da/references/api.md",
        "skills/frontend-common/",
    ]);

    // Act
    let diagnostics = find_missing_resource_refs_in_root(
        md,
        "skills/da/power-bi/SKILL.md",
        &existing,
        |candidate| in_root.contains(candidate),
    );
    let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
    let escaped =
        resolve_root_relative_target("skills/da/power-bi/SKILL.md", "../../../../etc/passwd");

    // Assert
    assert_eq!(escaped, None);
    assert_eq!(
        messages,
        [
            "referenced resource 'missing/SKILL.md' does not exist",
            "referenced resource '../../../../etc/passwd' does not exist",
        ]
    );
}

#[test]
fn utf8_bom_frontmatter_parses_cleanly_with_zero_diagnostics() -> Result<(), &'static str> {
    // Arrange
    let raw = "\u{feff}---\nname: pbi-demo\ndescription: demo\nkeywords: [\"dax\"]\n---\n# Body\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "pbi-demo");
    let fm = report.frontmatter.as_ref().ok_or("expected frontmatter")?;
    let span = frontmatter_text(raw);
    let ref_diags = find_missing_resource_refs(raw, &BTreeSet::new());

    // Assert
    assert!(report.diagnostics.is_empty());
    assert!(report.recommendable);
    assert_eq!(fm.name.as_deref(), Some("pbi-demo"));
    assert_eq!(fm.description.as_deref(), Some("demo"));
    assert_eq!(fm.keywords, ["dax"]);
    assert_eq!(
        span,
        Some("\u{feff}---\nname: pbi-demo\ndescription: demo\nkeywords: [\"dax\"]\n---\n")
    );
    assert!(ref_diags.is_empty());
    Ok(())
}

#[test]
fn utf8_bom_keyword_and_surgical_repair_emit_clean_frontmatter_and_preserve_body()
-> Result<(), &'static str> {
    // Arrange
    let body = "# Заголовок\nLine 1\nLine 2\n";
    let raw = format!("\u{feff}---\nname: pbi-demo\ndescription: demo\n---\n{body}");
    let edit = KeywordEdit::Add(vec!["dax".to_owned()]);

    // Act
    let report = plan_frontmatter_repair(&raw, "pbi-demo", Some(&edit));
    let repaired = report.proposed_repair.ok_or("expected keyword repair")?;
    let reparsed = parse_and_validate_skill_md(&repaired, "pbi-demo");

    // Assert
    assert!(repaired.starts_with("---\n"));
    assert!(!repaired.starts_with('\u{feff}'));
    assert!(repaired.ends_with(&format!("---\n{body}")));
    assert!(reparsed.diagnostics.is_empty());
    assert_eq!(
        reparsed.frontmatter.map(|fm| fm.keywords),
        Some(vec!["dax".to_owned()])
    );
    Ok(())
}

#[test]
fn utf8_bom_surgical_repair_fills_missing_fields_without_corrupting_crlf_body()
-> Result<(), &'static str> {
    // Arrange
    let body = "# Body\r\nСохранить байты\r\n";
    let raw = format!("\u{feff}---\r\nname: pbi-demo\r\n---\r\n{body}");

    // Act
    let report = parse_and_validate_skill_md(&raw, "pbi-demo");
    let repaired = report.proposed_repair.ok_or("expected surgical repair")?;

    // Assert
    assert_eq!(
        repaired,
        format!("---\r\nname: pbi-demo\r\ndescription: \"\"\r\n---\r\n{body}")
    );
    Ok(())
}

#[test]
fn trailing_slash_directory_links_reject_regular_files_and_accept_directories() {
    // Arrange
    let md = concat!(
        "---\nname: demo\ndescription: Demo.\nkeywords: [demo]\n---\n",
        "See [ok-local](references/), [bad-local](references/guide.md/), ",
        "[ok-dir](../examples/real/), [bad-file](../examples/real/SKILL.md/).\n"
    );
    let existing = BTreeSet::from(["references/guide.md"]);
    let in_root = BTreeSet::from(["skills/examples/real/", "skills/examples/real/SKILL.md"]);

    // Act
    let diagnostics =
        find_missing_resource_refs_in_root(md, "skills/demo/SKILL.md", &existing, |candidate| {
            in_root.contains(candidate)
        });
    let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
    let dir_target = resolve_root_relative_target("skills/demo/SKILL.md", "../examples/real/");
    let root_target = resolve_root_relative_target("skills/demo/SKILL.md", "../../");

    // Assert
    assert_eq!(dir_target.as_deref(), Some("skills/examples/real/"));
    assert_eq!(root_target, None);
    assert_eq!(
        messages,
        [
            "referenced resource 'references/guide.md/' does not exist",
            "referenced resource '../examples/real/SKILL.md/' does not exist",
        ]
    );
}
mod boundaries;
mod references;
