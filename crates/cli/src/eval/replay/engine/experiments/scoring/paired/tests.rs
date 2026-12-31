use super::*;
use crate::eval::replay::engine::test_support::{TestResult, candidate, error_code, require};

fn endpoint(side: &str, issuer: &str) -> Value {
    json!({
        "pin":"scorer-v1",
        "served_revision":"scorer-v1",
        "revision_attestation":{
            "upstream_request_id": format!("parity-demo:{side}"),
            "issuer": issuer,
            "resolved_revision":"scorer-v1",
        },
        "wire_request_body":{
            "model":"scorer-v1",
            "state":"Review a patch",
            "questions":{"review":"Reviews a code patch"},
        },
        "noul":{"review":0.8},
    })
}

fn right_endpoint() -> Value {
    endpoint("endpoint_b", "plumb-inference-runtime")
}

fn pair(right: Value) -> Result<Value, Failure> {
    let rows = [json!({
        "turn_id":"prompt",
        "endpoint_a": endpoint("endpoint_a", "openrouter-upstream"),
        "endpoint_b": right,
    })];
    let stub = Stub::new(&rows);
    observe_pair(&stub, "prompt", "parity-demo", &[candidate(2, "review")])
}

#[test]
fn parity_reports_matching_scored_endpoints_and_authoritative_revisions() -> TestResult {
    // Arrange
    let right = right_endpoint();

    // Act
    let result = require(pair(right))?;

    // Assert
    assert_eq!(result["served_revision_verified"], true);
    assert_eq!(result["top1_agreement"], true);
    assert_eq!(result["input_content_sha256_match"], true);
    assert_eq!(result["endpoints"][0]["winner"], "review");
    assert_eq!(result["endpoints"][1]["winner"], "review");
    assert_eq!(result["endpoints"][1]["call_sequence"], json!(["noul_200"]));
    Ok(())
}

#[test]
fn parity_requires_each_attestation_field_on_both_arms() -> TestResult {
    // Arrange
    let mut wrong_request = right_endpoint();
    wrong_request["revision_attestation"]["upstream_request_id"] = json!("other:endpoint_b");
    let mut wrong_issuer = right_endpoint();
    wrong_issuer["revision_attestation"]["issuer"] = json!("other-upstream");
    let mut wrong_attested_pin = right_endpoint();
    wrong_attested_pin["revision_attestation"]["resolved_revision"] = json!("scorer-v2");
    let mut wrong_served_pin = right_endpoint();
    wrong_served_pin["served_revision"] = json!("scorer-v2");
    wrong_served_pin["revision_attestation"]["resolved_revision"] = json!("scorer-v2");

    // Act
    let reports = require(
        [
            wrong_request,
            wrong_issuer,
            wrong_attested_pin,
            wrong_served_pin,
        ]
        .map(pair)
        .into_iter()
        .collect::<Result<Vec<_>, _>>(),
    )?;
    let verified = reports
        .iter()
        .map(|row| &row["served_revision_verified"])
        .collect::<Vec<_>>();

    // Assert
    assert_eq!(verified, [&json!(false); 4]);
    Ok(())
}

#[test]
fn either_a_failed_score_or_a_model_mismatch_invalidates_a_pair() {
    // Arrange
    let mut bad_response = right_endpoint();
    bad_response["http_status"] = json!(500);
    let mut wrong_model = right_endpoint();
    wrong_model["wire_request_body"]["model"] = json!("scorer-v2");

    // Act
    let codes = [bad_response, wrong_model].map(|endpoint| error_code(pair(endpoint)));

    // Assert
    assert_eq!(codes, [json!("INVALID_ARGS"), json!("INVALID_ARGS")]);
}
