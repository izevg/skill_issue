use super::*;
use crate::eval::replay::engine::test_support::{TestResult, error_code, fixture, require};

fn wal_fixture() -> TestResult<Value> {
    fixture("R12")
}

fn validated_operations(row: &Value) -> Result<[&Value; 3], Failure> {
    operations(&row["concurrency_plan"], array(row, "events")?)
}

#[test]
fn schedule_preserves_the_two_writers_and_competing_reader() -> TestResult {
    // Arrange
    let row = wal_fixture()?;

    // Act
    let [first, second, reader] = require(validated_operations(&row))?;

    // Assert
    assert_eq!(
        [first, second, reader],
        [&row["events"][1], &row["events"][4], &row["events"][2]]
    );
    Ok(())
}

#[test]
fn each_wal_schedule_disagreement_is_rejected() -> TestResult {
    // Arrange
    let row = wal_fixture()?;
    let mut wrong_mode = row.clone();
    wrong_mode["concurrency_plan"]["journal_mode"] = json!("delete");
    let mut short_events = row.clone();
    short_events["events"] = json!([]);
    let mut short_schedule = row.clone();
    short_schedule["concurrency_plan"]["schedule"] = json!([]);
    let mut wrong_action = row.clone();
    wrong_action["concurrency_plan"]["schedule"][0]["action"] = json!("commit");
    let mut wrong_seq = row.clone();
    wrong_seq["concurrency_plan"]["schedule"][0]["at_seq"] = json!(77);
    let mut wrong_event = row.clone();
    wrong_event["events"][0]["type"] = json!("hook_event");
    let mut wrong_reference = row;
    wrong_reference["concurrency_plan"]["schedule"][0]["event_id"] = json!("foreign");

    // Act
    let codes = [
        wrong_mode,
        short_events,
        short_schedule,
        wrong_action,
        wrong_seq,
        wrong_event,
        wrong_reference,
    ]
    .each_ref()
    .map(|row| error_code(validated_operations(row)));

    // Assert
    assert_eq!(codes, std::array::from_fn(|_| json!("INVALID_ARGS")));
    Ok(())
}

#[test]
fn store_failures_are_preserved_as_wal_diagnostics() -> TestResult {
    // Arrange
    let mut events = [json!({}), json!({})];
    let busy = ApplicationError::StoreUnavailable("writer still held".into());

    // Act
    require(observe_error(&mut events, busy))?;

    // Assert
    assert_eq!(
        events,
        [
            json!({}),
            json!({"E5":{"sqlite_wal_errors":1,"sqlite_wal_diagnostics":["writer still held"]}})
        ]
    );
    Ok(())
}
