use skill_issue_domain::{
    activation::Tier,
    session::{BindingRecord, ScopeKey, ScoreObservation, SessionKey, SessionRef, SkillKey},
};
use skill_issue_harness::HarnessId;

use super::*;
use crate::{
    args::Binding,
    commands::tests::{TestResult, checked, report},
};

fn action(scorer: bool, project_ctx: bool) -> Cache {
    Cache::Clear {
        all: false,
        mutants: false,
        scorer,
        project_ctx,
    }
}

fn cache_entries(root: &Path) -> std::io::Result<Vec<String>> {
    let mut entries = fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

#[test]
fn scorer_cache_clear_keeps_project_context() -> TestResult {
    // Arrange
    let cache = tempfile::tempdir()?;
    fs::create_dir(cache.path().join("scorer"))?;
    fs::create_dir(cache.path().join("project-ctx"))?;

    // Act
    let response = report(checked(clear_cache(cache.path(), action(true, false)))?)?;
    let remaining = cache_entries(cache.path())?;

    // Assert
    assert_eq!(response, json!({"schema_version":"1","cleared":["scorer"]}));
    assert_eq!(remaining, ["project-ctx"]);
    Ok(())
}

#[test]
fn project_context_cache_clear_keeps_scorer_cache() -> TestResult {
    // Arrange
    let cache = tempfile::tempdir()?;
    fs::create_dir(cache.path().join("project-ctx"))?;
    fs::create_dir(cache.path().join("scorer"))?;

    // Act
    let response = report(checked(clear_cache(cache.path(), action(false, true)))?)?;
    let remaining = cache_entries(cache.path())?;

    // Assert
    assert_eq!(
        response,
        json!({"schema_version":"1","cleared":["project-ctx"]})
    );
    assert_eq!(remaining, ["scorer"]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn cache_clear_surfaces_the_wrong_file_type() -> TestResult {
    // Arrange
    let cache = tempfile::tempdir()?;
    let file = cache.path().join("scorer");
    fs::write(&file, "unexpected regular file")?;

    // Act
    let result = clear_cache(cache.path(), action(true, false));
    let error = result.err().ok_or("Expected a directory removal error")?;

    // Assert
    assert_eq!(error.envelope["error"]["code"], "INTERNAL_ERROR");
    Ok(())
}

fn state(
    harness: HarnessId,
    host: HostIdentity,
) -> Result<SessionState, skill_issue_domain::DomainError> {
    SessionState::new(SessionRef {
        key: SessionKey {
            harness: harness.into(),
            host,
        },
        scope: ScopeKey::new("/repo", "/worktree"),
        generation: 1,
    })
}

#[test]
fn session_selector_requires_both_harness_and_host() -> TestResult {
    // Arrange
    let same_host = state(HarnessId::Claude, HostIdentity::Root("host".into()))?;
    let same_harness = state(HarnessId::Codex, HostIdentity::Root("other".into()))?;
    let matching = state(HarnessId::Codex, HostIdentity::Root("host".into()))?;
    let selector = Binding {
        harness: Some(HarnessId::Codex),
        session: Some("host".into()),
    };

    // Act
    let results = [
        matches_selector(&same_host, &selector),
        matches_selector(&same_harness, &selector),
        matches_selector(&matching, &selector),
    ];

    // Assert
    assert_eq!(results, [false, false, true]);
    Ok(())
}

#[test]
fn framed_child_requires_both_an_origin_and_a_child_id() {
    // Arrange
    let frame = "4:hostchild";
    let missing_host = "0:child";
    let missing_child = "4:host";

    // Act
    let records = [
        framed_child(frame),
        framed_child(missing_host),
        framed_child(missing_child),
    ];

    // Assert
    assert_eq!(records, [Some(("host", "child")), None, None]);
}

#[test]
fn binding_status_reports_the_required_tier() {
    // Arrange
    let mut binding = BindingRecord::fresh(SkillKey::new("global", "review", "hash"), 1);
    binding.score = Some(ScoreObservation {
        score_bps: 9400,
        ema_bps: 9200,
        tier: Tier::Required,
        eligible: true,
    });

    // Act
    let report = binding_status(&binding, None, None);

    // Assert
    assert_eq!(report["last_tier"], "required");
}
