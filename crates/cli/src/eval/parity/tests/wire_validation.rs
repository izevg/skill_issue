use super::*;
use crate::eval::fixtures::hash;

#[test]
fn wire_model_has_to_match_the_case_pin() -> TestResult {
    // Arrange
    let mut row = parity_case("P01-noul-single-gold")?;
    row["endpoint_a"]["wire_request_body"]["model"] = json!("unrelated-model");

    // Act
    let error = failure(wire(&row, &row["endpoint_a"]))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn wire_rejects_questions_using_different_instructions() -> TestResult {
    // Arrange
    let mut row = parity_case("P01-noul-single-gold")?;
    row["endpoint_a"]["wire_request_body"]["questions"]["pdf-extract"]["instructions"] =
        json!("Choose a playbook without context.");
    let body = &row["endpoint_a"]["wire_request_body"];
    row["input_content_sha256"] = json!(hash(
        json!({
            "state": body["state"],
            "questions": body["questions"],
        })
        .to_string()
    ));
    let body = &row["endpoint_a"]["wire_request_body"];
    row["endpoint_a"]["wire_payload_sha256"] = json!(hash(body.to_string()));

    // Act
    let error = failure(wire(&row, &row["endpoint_a"]))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn wire_rejects_a_wrong_request_fingerprint() -> TestResult {
    // Arrange
    let mut row = parity_case("P01-noul-single-gold")?;
    row["endpoint_a"]["wire_payload_sha256"] = json!(hash("unrelated request"));

    // Act
    let error = failure(wire(&row, &row["endpoint_a"]))?;

    // Assert
    assert_eq!(error["code"], "FINGERPRINT_MISMATCH");
    Ok(())
}

#[test]
fn same_primitive_parity_rejects_mismatched_canonical_groups() -> TestResult {
    // Arrange
    let mut row = parity_case("P06-choice-control")?;
    row.as_object_mut()
        .ok_or("Expected a parity case object")?
        .shift_remove("input_content_sha256");
    let body = &mut row["endpoint_b"]["wire_request_body"];
    body["questions"] = json!({
        "renamed": body["questions"]["g1"],
        "g2": body["questions"]["g2"],
    });
    row["endpoint_b"]["wire_payload_sha256"] = json!(hash(body.to_string()));
    row["endpoint_b"]["groups"][0]["group_id"] = json!("renamed");

    // Act
    let error = failure(compare_wires(&row, "choice"))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn choice_response_must_echo_the_order_of_its_group_options() -> TestResult {
    // Arrange
    let mut row = parity_case("P06-choice-control")?;
    row["endpoint_b"]["groups"][0]["options"] = json!(["git-rebase", "db-migrate", "__none__"]);

    // Act
    let error = failure(evaluate(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn scoring_rejects_an_unrequested_response_key() -> TestResult {
    // Arrange
    let mut row = parity_case("P01-noul-single-gold")?;
    row["endpoint_a"]["scores"]["unrequested"] = json!(0.1);

    // Act
    let error = failure(evaluate(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}

#[test]
fn attestation_requires_the_expected_issuer_even_with_the_correct_request_id() -> TestResult {
    // Arrange
    let mut row = parity_case("P01-noul-single-gold")?;
    row["endpoint_b"]["revision_attestation"]["issuer"] = json!("untrusted-issuer");

    // Act
    let error = failure(evaluate(&row))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}
