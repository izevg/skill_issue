use serde_json::{Value, json};

use super::{ReplayMode, finish, verify_rows};
use crate::eval::test_support::{TestResult, failure, named_row};

pub(super) fn scenario(id: &str) -> TestResult<Value> {
    let source = include_str!("../../../../../../docs/benchmarks/fixtures/replay-v1.jsonl");
    named_row(source, "scenario_id", id)
}

#[test]
fn rejects_duplicate_scenarios_before_online_replay() -> TestResult {
    // Arrange
    let row = scenario("R01")?;
    let rows = [row.clone(), row];

    // Act
    let error = failure(verify_rows(&rows))?;

    // Assert
    assert_eq!(error["message"], "Duplicate replay scenario identifier");
    Ok(())
}

#[test]
fn rejects_report_with_a_failed_case_even_when_another_passed() -> TestResult {
    // Arrange
    let cases = [json!({"passed": true}), json!({"passed": false})];

    // Act
    let error = failure(finish(ReplayMode::Hybrid, true, &cases))?;

    // Assert
    assert_eq!(error["code"], "FIXTURE_ASSERTION_FAILED");
    assert_eq!(error["details"]["report"]["passed"], 1);
    assert_eq!(error["details"]["report"]["total"], 2);
    Ok(())
}

#[test]
fn rejects_report_when_all_cases_were_skipped() -> TestResult {
    // Arrange
    let cases = [json!({"passed": false, "skipped": true})];

    // Act
    let error = failure(finish(ReplayMode::Hybrid, true, &cases))?;

    // Assert
    assert_eq!(error["code"], "FIXTURE_ASSERTION_FAILED");
    assert_eq!(error["details"]["report"]["skipped"], 1);
    Ok(())
}
