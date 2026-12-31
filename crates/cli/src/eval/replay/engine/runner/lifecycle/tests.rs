use skill_issue_domain::session::{BindingRecord, ScopeKey, SkillKey};

use super::*;
use crate::eval::replay::engine::test_support::{TestResult, error_code};

fn state(generation: u64, version: &str, status: BindingStatus) -> TestResult<SessionState> {
    let scope = ScopeKey::new("/fixture/repo", "/fixture/repo");
    let session = SessionRef::try_root(HarnessId::Codex.into(), scope, "parent")?;
    let mut state = SessionState::new(session.with_generation(generation))?;
    let mut record = BindingRecord::fresh(SkillKey::new("global", "review", version), generation);
    record.status = status;
    state
        .bindings
        .insert(("global".into(), "review".into()), record);
    Ok(state)
}

#[test]
fn resume_requires_current_generation_same_version_and_an_unknown_load() -> TestResult {
    // Arrange
    let prior = state(1, "v1", BindingStatus::Delivered)?;
    let mut stale_generation = state(2, "v1", BindingStatus::LoadUnknown)?;
    stale_generation
        .bindings
        .values_mut()
        .next()
        .ok_or("Missing binding")?
        .generation = 1;
    let wrong_version = state(2, "v2", BindingStatus::LoadUnknown)?;
    let wrong_status = state(2, "v1", BindingStatus::Delivered)?;

    // Act
    let codes = [stale_generation, wrong_version, wrong_status]
        .each_ref()
        .map(|next| error_code(resumed_bindings(&prior, next)));

    // Assert
    assert_eq!(codes, std::array::from_fn(|_| json!("INTERNAL_ERROR")));
    Ok(())
}

#[test]
fn fork_cannot_claim_a_different_child_id() {
    // Arrange
    let payload = json!({
        "hook_event_name":"SessionStart",
        "session_id":"parent",
        "child_id":"actual-child",
        "source":"fork",
    });

    // Act
    let code = error_code(parse_start(&payload.to_string(), "different-child"));

    // Assert
    assert_eq!(code, "INVALID_ARGS");
}

#[test]
fn resume_cannot_claim_a_different_host_session_id() {
    // Arrange
    let payload = json!({
        "hook_event_name":"SessionStart",
        "session_id":"actual-host",
        "source":"resume",
    });

    // Act
    let code = error_code(parse_start(&payload.to_string(), "different-host"));

    // Assert
    assert_eq!(code, "INVALID_ARGS");
}
