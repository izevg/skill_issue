use skill_issue_domain::identity::{HarnessNamespace, ScopeKey};

use super::*;
use crate::eval::test_support::{TestResult, success};

const SESSION: &str = "root-session";

fn active_session(generation: u64) -> TestResult<BTreeMap<String, SessionRef>> {
    let mut session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "main"),
        SESSION,
    )?;
    session.generation = generation;
    Ok(BTreeMap::from([(SESSION.into(), session)]))
}

fn catalog() -> Value {
    json!({"skill_catalog": [{"skill_id": "pdf-extract"}, {"skill_id": "git-rebase"}]})
}

fn stale_pdf() -> Value {
    json!({
        "delivery_state_by_session": {SESSION: {"pdf-extract": "stale", "git-rebase": "delivered"}}
    })
}

fn compacted(row: &Value, active: &BTreeMap<String, SessionRef>) -> TestResult<DeliveryReplay> {
    let mut tracker = DeliveryReplay::default();
    let event = json!({"type": "post_compaction", "session_id": SESSION});
    success(tracker.observe(row, &event, active, &mut stale_pdf()))?;
    Ok(tracker)
}

#[test]
fn a_compacted_stale_delivery_remains_hidden_in_its_generation() -> TestResult {
    // Arrange
    let row = catalog();
    let active = active_session(1)?;
    let mut tracker = compacted(&row, &active)?;
    let event = json!({"type": "hook_event", "session_id": SESSION});
    let mut outcome = stale_pdf();

    // Act
    success(tracker.observe(&row, &event, &active, &mut outcome))?;

    // Assert
    assert_eq!(
        outcome["delivery_state"],
        json!({"pdf-extract": "unknown", "git-rebase": "delivered"})
    );
    Ok(())
}

#[test]
fn compaction_does_not_hide_stale_delivery_in_the_next_generation() -> TestResult {
    // Arrange
    let row = catalog();
    let mut tracker = compacted(&row, &active_session(1)?)?;
    let resumed = active_session(2)?;
    let event = json!({"type": "hook_event", "session_id": SESSION});
    let mut outcome = stale_pdf();

    // Act
    success(tracker.observe(&row, &event, &resumed, &mut outcome))?;

    // Assert
    assert_eq!(outcome["delivery_state"]["pdf-extract"], "stale");
    Ok(())
}

#[test]
fn catalogue_mutation_reexposes_the_stale_delivery() -> TestResult {
    // Arrange
    let row = catalog();
    let active = active_session(1)?;
    let mut tracker = compacted(&row, &active)?;
    let event =
        json!({"type": "catalog_mutation", "session_id": SESSION, "skill_id": "pdf-extract"});
    let mut outcome = stale_pdf();

    // Act
    success(tracker.observe(&row, &event, &active, &mut outcome))?;

    // Assert
    assert_eq!(outcome["delivery_state"]["pdf-extract"], "stale");
    Ok(())
}

#[test]
fn discovered_skills_do_not_count_as_delivered() -> TestResult {
    // Arrange
    let row = catalog();
    let active = active_session(1)?;
    let mut tracker = DeliveryReplay::default();
    let mut outcome =
        json!({"delivery_state_by_session": {SESSION: {"pdf-extract": "discovered"}}});
    let event = json!({"type": "hook_event", "session_id": SESSION});

    // Act
    success(tracker.observe(&row, &event, &active, &mut outcome))?;

    // Assert
    assert_eq!(outcome["delivery_state"]["pdf-extract"], "unknown");
    Ok(())
}
