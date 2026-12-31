use serde_json::json;

use super::{super::tests::scenario, verify};
use crate::eval::test_support::{TestResult, failure};

#[test]
fn rejects_project_markdown_with_a_stale_digest() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["project_contexts"][0]["agents_md"] = json!("Changed instructions");

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "FINGERPRINT_MISMATCH");
    Ok(())
}

#[test]
fn rejects_skill_markdown_with_a_stale_digest() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["skill_catalog"][0]["raw_markdown"] = json!("Changed skill text");

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "FINGERPRINT_MISMATCH");
    Ok(())
}

#[test]
fn rejects_skill_paths_that_leave_the_fixture_root() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["skill_catalog"][0]["path"] = json!("/fixture/../outside/SKILL.md");

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_missing_manifest_resources() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["skill_catalog"][0]["resource_contents"] = json!({});

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_initial_anchor_markdown_with_a_stale_digest() -> TestResult {
    // Arrange
    let mut row = scenario("R19")?;
    row["initial_anchors"][0]["prior_raw_markdown"] = json!("Changed anchor text");

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "FINGERPRINT_MISMATCH");
    Ok(())
}

#[test]
fn rejects_noncontiguous_event_sequences() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["events"][0]["seq"] = json!(2);

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_a_clock_that_moves_backwards_in_one_session() -> TestResult {
    // Arrange
    let mut row = scenario("R03")?;
    row["events"][1]["timestamp_ms"] = json!(1_766_949_999_999_u64);

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn accepts_equal_timestamps_with_distinct_sequence_numbers() -> TestResult {
    // Arrange
    let mut row = scenario("R03")?;
    row["events"][1]["timestamp_ms"] = row["events"][0]["timestamp_ms"].clone();

    // Act
    let result = verify(&row).map_err(|error| error.envelope);

    // Assert
    assert_eq!(result, Ok(()));
    Ok(())
}

#[test]
fn rejects_events_referring_to_uncatalogued_skills() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["events"][0]["skill_id"] = json!("unlisted");

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_retries_that_change_the_prompt_of_the_original_event() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    let original = row["events"][0].clone();
    let mut retry = original.clone();
    retry["seq"] = json!(2);
    retry["event_id"] = json!("evt-r01-retry");
    retry["retry_of_event_id"] = original["event_id"].clone();
    retry["prompt"] = json!("An unrelated prompt");
    row["events"] = json!([original, retry]);

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_assertions_addressed_to_event_zero() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["arm_expectations"]["E1"][0]["at_seq"] = json!(0);

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_a_stub_reply_for_the_wrong_origin() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["scorer_stub"]["responses"][0]["origin_event_id"] = json!("unrelated-event");

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_parity_requests_that_do_not_send_the_pinned_model() -> TestResult {
    // Arrange
    let mut row = scenario("R17")?;
    row["scorer_stub"]["responses"][0]["endpoint_b"]["pin"] = json!("unexpected-model");

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn rejects_scoring_keys_outside_the_catalog() -> TestResult {
    // Arrange
    let mut row = scenario("R01")?;
    row["scorer_stub"]["responses"][0]["noul"]["uncatalogued"] = json!(0.5);

    // Act
    let error = failure(verify(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}
