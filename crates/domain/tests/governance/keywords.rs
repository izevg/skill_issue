use skill_issue_domain::safety::{
    KeywordEdit, SkillIssueCode, SkillIssueSeverity, parse_and_validate_skill_md,
    plan_frontmatter_repair,
};

#[test]
fn add_keyword_preserves_keys_comments_crlf_and_body_bytes() {
    // Arrange
    let raw = "---\r\n# author header comment\r\nname: pdf-tool\r\ndescription: Extract text from PDFs\r\nkeywords: [pdf] # keep comment\r\ntags: [docs]\r\n---\r\nBody line 1\r\nBody line 2\r\n";
    let edit = KeywordEdit::Add(vec!["  извлечь pdf  ".into(), "PDF".into(), "ocr".into()]);

    // Act
    let report = plan_frontmatter_repair(raw, "pdf-tool", Some(&edit));

    // Assert
    let expected = "---\r\n# author header comment\r\nname: pdf-tool\r\ndescription: Extract text from PDFs\r\nkeywords: [\"pdf\", \"извлечь pdf\", \"ocr\"] # keep comment\r\ntags: [docs]\r\n---\r\nBody line 1\r\nBody line 2\r\n";
    assert!(!report.manual_resolution_required);
    assert_eq!(report.proposed_repair.as_deref(), Some(expected));
}

#[test]
fn add_keyword_preserves_all_three_block_comments_for_lf_and_crlf() {
    // Arrange
    let lf = "---\nname: pdf-tool\ndescription: Extract PDFs\nkeywords: # keep header\n  - pdf # keep item\n  # keep rationale\n  - csv\ntags: [docs]\n---\nBody\n";
    let crlf = lf.replace('\n', "\r\n");
    let edit = KeywordEdit::Add(vec!["xlsx".into()]);

    // Act
    let lf_rep = plan_frontmatter_repair(lf, "pdf-tool", Some(&edit));
    let crlf_rep = plan_frontmatter_repair(&crlf, "pdf-tool", Some(&edit));

    // Assert
    let expected_lf = "---\nname: pdf-tool\ndescription: Extract PDFs\nkeywords: # keep header\n  - pdf # keep item\n  # keep rationale\n  - csv\n  - \"xlsx\"\ntags: [docs]\n---\nBody\n";
    assert!(!lf_rep.manual_resolution_required);
    assert_eq!(lf_rep.proposed_repair.as_deref(), Some(expected_lf));
    assert!(!crlf_rep.manual_resolution_required);
    assert_eq!(
        crlf_rep.proposed_repair.as_deref(),
        Some(expected_lf.replace('\n', "\r\n").as_str())
    );
}

#[test]
fn set_keywords_preserves_three_block_comments_when_commented_item_is_retained() {
    // Arrange
    let lf = "---\nname: pdf-tool\ndescription: Extract PDFs\nkeywords: # keep header\n  - pdf # keep item\n  # keep rationale\n  - csv\ntags: [docs]\n---\nBody\n";
    let crlf = lf.replace('\n', "\r\n");
    let edit = KeywordEdit::Set(vec!["pdf".into(), "xlsx".into()]);

    // Act
    let lf_rep = plan_frontmatter_repair(lf, "pdf-tool", Some(&edit));
    let crlf_rep = plan_frontmatter_repair(&crlf, "pdf-tool", Some(&edit));

    // Assert
    let expected_lf = "---\nname: pdf-tool\ndescription: Extract PDFs\nkeywords: # keep header\n  - pdf # keep item\n  # keep rationale\n  - \"xlsx\"\ntags: [docs]\n---\nBody\n";
    assert!(!lf_rep.manual_resolution_required);
    assert_eq!(lf_rep.proposed_repair.as_deref(), Some(expected_lf));
    assert!(!crlf_rep.manual_resolution_required);
    assert_eq!(
        crlf_rep.proposed_repair.as_deref(),
        Some(expected_lf.replace('\n', "\r\n").as_str())
    );
}

#[test]
fn set_keywords_requires_manual_resolution_rather_than_dropping_item_comment() {
    // Arrange
    let raw = "---\nname: pdf-tool\ndescription: Extract PDFs\nkeywords: # keep header\n  - pdf # keep item\n  # keep rationale\n  - csv\ntags: [docs]\n---\nBody\n";
    let edit = KeywordEdit::Set(vec!["fresh".into(), "topic".into()]);

    // Act
    let report = plan_frontmatter_repair(raw, "pdf-tool", Some(&edit));

    // Assert
    assert!(report.manual_resolution_required);
    assert_eq!(report.proposed_repair, None);
}

#[test]
fn set_keywords_replaces_block_sequence_preserving_trailing_comments() {
    // Arrange
    let raw = "---\nname: sql-opt\ndescription: Optimize SQL queries\nkeywords:\n  - sql\n  - postgres\n# keep trailing comment\ntags: [database]\n---\nExact body.\n";
    let edit = KeywordEdit::Set(vec!["migration".into(), "rollback".into()]);

    // Act
    let report = plan_frontmatter_repair(raw, "sql-opt", Some(&edit));

    // Assert
    let expected = "---\nname: sql-opt\ndescription: Optimize SQL queries\nkeywords: [\"migration\", \"rollback\"]\n# keep trailing comment\ntags: [database]\n---\nExact body.\n";
    assert_eq!(report.proposed_repair.as_deref(), Some(expected));
}

#[test]
fn mixed_line_endings_blocks_keyword_repair_safely() {
    // Arrange
    let raw = "---\nname: mixed\r\ndescription: Mixed EOL\n---\nBody\n";
    let edit = KeywordEdit::Add(vec!["rust".into()]);

    // Act
    let report = plan_frontmatter_repair(raw, "mixed", Some(&edit));

    // Assert
    assert!(report.manual_resolution_required);
    assert_eq!(report.proposed_repair, None);
    assert_eq!(report.diagnostics[0].code, SkillIssueCode::MixedLineEndings);
}

#[test]
fn advisory_role_and_domain_do_not_mutate_tags_or_workflow_eligibility() {
    // Arrange
    let raw = "---\nname: api-review\ndescription: Review REST APIs\nkeywords: [api]\nrole: workflow\nroles: [reviewer, workflow]\ndomain: Backend\ntags: [http]\n---\nBody\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "api-review");

    // Assert
    let fm = report.frontmatter;
    assert!(report.recommendable);
    assert_eq!(
        fm.as_ref().map(|f| f.tags.clone()),
        Some(vec!["http".to_string()])
    );
    assert_eq!(
        fm.as_ref().map(|f| f.roles.clone()),
        Some(vec!["workflow".to_string(), "reviewer".to_string()])
    );
    assert_eq!(
        fm.as_ref().and_then(|f| f.domain.clone()),
        Some("backend".to_string())
    );
}

#[test]
fn oversized_roles_and_invalid_domain_emit_warnings_without_invalidating_skill() {
    // Arrange
    let raw = "---\nname: api-review\ndescription: Review REST APIs\nkeywords: [api]\nroles: [r1, r2, r3, r4, r5, r6, r7, r8, r9]\ndomain: [not-a-string]\ntags: [http]\n---\nBody\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "api-review");

    // Assert
    let has_error = report
        .diagnostics
        .iter()
        .any(|d| d.severity == SkillIssueSeverity::Error);
    let facet_warnings = report
        .diagnostics
        .iter()
        .filter(|d| {
            d.code == SkillIssueCode::InvalidFacet && d.severity == SkillIssueSeverity::Warning
        })
        .count();
    assert!(!has_error);
    assert!(report.recommendable);
    assert_eq!(facet_warnings, 2);
    assert_eq!(
        report.frontmatter.as_ref().map(|f| f.tags.clone()),
        Some(vec!["http".to_string()])
    );
    assert_eq!(
        report.frontmatter.as_ref().map(|f| f.roles.clone()),
        Some(Vec::new())
    );
    assert_eq!(
        report.frontmatter.as_ref().and_then(|f| f.domain.clone()),
        None
    );
}

macro_rules! annotated_duplicate {
    ($name:ident, $edit:expr, $duplicate:literal, $newline:literal) => {
        #[test]
        fn $name() {
            let source = concat!(
                "---\nname: pdf-tool\ndescription: Extract PDFs\nkeywords:\n",
                "  - pdf # first\n  - ",
                $duplicate,
                " # second\n  - csv\n---\nBody\n"
            )
            .replace('\n', $newline);
            let edit = $edit;

            let report = plan_frontmatter_repair(&source, "pdf-tool", Some(&edit));

            assert!(report.manual_resolution_required);
            assert_eq!(report.proposed_repair, None);
        }
    };
}

fn add_fresh() -> KeywordEdit {
    KeywordEdit::Add(vec!["fresh".into()])
}

fn set_with_fresh() -> KeywordEdit {
    KeywordEdit::Set(vec!["pdf".into(), "csv".into(), "fresh".into()])
}

annotated_duplicate!(annotated_duplicate_add_lf, add_fresh(), "pdf", "\n");
annotated_duplicate!(annotated_variant_add_lf, add_fresh(), "PDF", "\n");
annotated_duplicate!(annotated_duplicate_add_crlf, add_fresh(), "pdf", "\r\n");
annotated_duplicate!(annotated_variant_add_crlf, add_fresh(), "PDF", "\r\n");
annotated_duplicate!(annotated_duplicate_set_lf, set_with_fresh(), "pdf", "\n");
annotated_duplicate!(annotated_variant_set_lf, set_with_fresh(), "PDF", "\n");
annotated_duplicate!(
    annotated_duplicate_set_crlf,
    set_with_fresh(),
    "pdf",
    "\r\n"
);
annotated_duplicate!(annotated_variant_set_crlf, set_with_fresh(), "PDF", "\r\n");
