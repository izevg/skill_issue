use std::{fs, path::Path};

use skill_issue_adapters::config::CentralAliasOverlayStore;
use skill_issue_application::{
    ApplicationError,
    ports::{AliasOverlayStorePort, ImageDigests, OverlayReplaceRequest},
};
use skill_issue_domain::{governance::AliasOverlayFile, safety::PatchOutcome};

use super::TestResult;

fn store(dir: &Path) -> Result<CentralAliasOverlayStore, ApplicationError> {
    CentralAliasOverlayStore::new(
        dir.join("aliases.toml"),
        dir.join("backups"),
        dir.join("cache"),
    )
}

fn padded_overlay(bytes: usize) -> String {
    let document = "schema_version = 1\n";
    format!("{document}{}", " ".repeat(bytes - document.len()))
}

fn replace(store: &CentralAliasOverlayStore, content: String) -> OverlayReplaceRequest {
    OverlayReplaceRequest {
        plan_id: "approved".into(),
        backup_id: "backup".into(),
        digests: ImageDigests {
            pre_image_sha256: store.sha256_hex(b""),
            post_image_sha256: store.sha256_hex(content.as_bytes()),
        },
        proposed_content: content,
    }
}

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
fn imported_overlay_obeys_the_inclusive_two_mib_limit() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = store(dir.path())?;
    let allowed = padded_overlay(2_097_152);
    let oversized = padded_overlay(2_097_153);
    // Act
    let boundary = store.parse_untrusted_overlay(&allowed);
    let rejected = store.parse_untrusted_overlay(&oversized);
    // Assert
    assert_eq!(boundary?, AliasOverlayFile::default());
    assert!(matches!(rejected, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[test]
fn persisted_overlay_obeys_the_inclusive_two_mib_limit() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let accepted = store(dir.path())?;
    let large = CentralAliasOverlayStore::new(
        dir.path().join("large.toml"),
        dir.path().join("backups"),
        dir.path().join("cache"),
    )?;
    fs::write(accepted.overlay_path(), padded_overlay(2_097_152))?;
    fs::write(large.overlay_path(), padded_overlay(2_097_153))?;
    // Act
    let boundary = accepted.read_overlay();
    let rejected = large.read_overlay();
    // Assert
    assert_eq!(boundary?.raw_content.len(), 2_097_152);
    assert!(matches!(rejected, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[test]
fn replacement_rejects_either_bad_post_image_property() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = store(dir.path())?;
    let too_large = replace(&store, padded_overlay(2_097_153));
    let mut wrong_digest = replace(&store, padded_overlay(64));
    wrong_digest.digests.post_image_sha256 = store.sha256_hex(b"other");
    // Act
    let [oversized, mismatched] =
        [too_large, wrong_digest].map(|req| store.apply_replacement(&req));
    // Assert
    assert_eq!(
        [oversized?, mismatched?],
        [PatchOutcome::PostImageMismatch; 2]
    );
    Ok(())
}

#[test]
fn replacement_at_the_size_limit_proceeds_to_durable_backup_verification() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = store(dir.path())?;
    let boundary = replace(&store, padded_overlay(2_097_152));
    let mut unsigned = replace(&store, padded_overlay(64));
    unsigned.plan_id = "".into();
    // Act
    let result = store.apply_replacement(&boundary);
    let denied = store.apply_replacement(&unsigned);
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    assert_eq!(denied?, PatchOutcome::GuardedWriteRequired);
    Ok(())
}

#[test]
fn renderer_preserves_evidence_pins_and_accepts_the_exact_size_limit() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = store(dir.path())?;
    let mut file = store.parse_untrusted_overlay(ENTRY)?;
    let blank = store.render_overlay(&file)?;
    let entry = file.entries.first_mut().ok_or("Expected valid entry")?;
    entry.aliases[0] = "a".repeat(2_097_152 - blank.len());
    let mut oversized = file.clone();
    oversized.entries[0].aliases[0].push('a');
    // Act
    let rendered = store.render_overlay(&file)?;
    let parsed = store.parse_untrusted_overlay(&rendered)?;
    let rejected = store.render_overlay(&oversized);
    // Assert
    assert_eq!(rendered.len(), 2_097_152);
    assert_eq!(parsed, file);
    assert!(rejected.is_err());
    Ok(())
}
