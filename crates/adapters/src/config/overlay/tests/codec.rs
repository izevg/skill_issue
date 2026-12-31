use skill_issue_domain::governance::QuarantineReason;

use super::{super::codec, TestResult};

const ENTRY: &str = r#"
schema_version = 1
[[entries]]
namespace = "team"
skill_id = "sample"
expected_text_digest = "digest"
aliases = [""]
evidence_status = "local_replay_verified"
approved_at_ms = 0
corpus_digest = "corpus"
rules_digest = "rules"
alias_digest = "alias"
test_set_digest = "test"
"#;

#[test]
fn parser_quarantines_unknown_entry_fields() -> TestResult {
    // Arrange
    let raw = format!("{ENTRY}extra = 'unknown'\n");
    // Act
    let overlay = codec::parse_toml(&raw)?;
    // Assert
    assert!(overlay.entries.is_empty());
    let [entry] = overlay.malformed_entries.as_slice() else {
        return Err("Expected exactly one quarantined entry".into());
    };
    assert_eq!(entry.reason, QuarantineReason::MalformedEntry);
    Ok(())
}
