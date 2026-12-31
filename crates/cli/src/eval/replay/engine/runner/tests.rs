use super::*;
use crate::eval::replay::engine::test_support::{TestResult, engine, error_code, fixture, require};

#[test]
fn an_existing_non_utf8_project_instructions_file_is_an_io_failure() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let row = fixture("R08")?;
    let engine = engine(dir.path(), &row)?;
    fs::write(engine.base.join("AGENTS.md"), [0xff])?;

    // Act
    let code = error_code(engine.project_instructions(&json!({})));

    // Assert
    assert_eq!(code, "INTERNAL_ERROR");
    Ok(())
}

#[test]
fn an_unconfirmed_native_read_records_no_delivery_or_loaded_tokens() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let row = fixture("R10")?;
    let mut engine = engine(dir.path(), &row)?;
    let event = &row["events"][2];

    // Act
    let observed = require(engine.event(event, ReplayMode::Hybrid))?;

    // Assert
    assert_eq!(observed["delivery_state"], json!({}));
    assert_eq!(observed["loaded_tokens"], 0);
    Ok(())
}

#[test]
fn a_confirmed_native_read_reports_the_skill_as_delivered() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let row = fixture("R10")?;
    let mut engine = engine(dir.path(), &row)?;
    let event = &row["events"][0];

    // Act
    let observed = require(engine.event(event, ReplayMode::Hybrid))?;
    let persisted = engine.store.load_registry()?;
    let session = engine
        .sessions
        .get("sess-r10-ok")
        .ok_or("Missing replay session")?;
    let delivery = persisted
        .sessions
        .get(&session.key)
        .and_then(|state| state.bindings.get(&("global".into(), "sql-migrate".into())))
        .and_then(|binding| binding.delivered_via);

    // Assert
    assert_eq!(
        observed["delivery_state"],
        json!({"sql-migrate":"delivered"})
    );
    assert_eq!(observed["delivered"], json!(["sql-migrate"]));
    assert_eq!(delivery, Some(DeliveryChannel::Native));
    Ok(())
}

#[test]
fn duplicate_and_empty_skips_have_distinct_suppression_status() -> TestResult {
    // Arrange
    let skips = [SkipReason::Duplicate, SkipReason::Empty].map(PushOutcome::Skipped);

    // Act
    let [duplicate, empty] = skips.map(outcome);
    let duplicate = require(duplicate)?;
    let empty = require(empty)?;

    // Assert
    assert_eq!(duplicate["duplicate_suppressed"], true);
    assert_eq!(empty["duplicate_suppressed"], false);
    assert_eq!(empty["verdict_status"], "NO_SKILL_NEEDED");
    Ok(())
}
