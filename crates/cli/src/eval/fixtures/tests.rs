use std::io::Write;

use serde::de::value::{BytesDeserializer, Error};
use serde_json::json;

use super::*;
use crate::eval::test_support::{TestResult, failure, success};

const ARRAY_SCHEMA: &str = r#"{"type":"array"}"#;

#[test]
fn loads_multiple_records_within_the_file_cap() -> TestResult {
    // Arrange
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(b"[1]\n[2]\n")?;

    // Act
    let rows = success(load(file.path(), ARRAY_SCHEMA))?;

    // Assert
    assert_eq!(rows, [json!([1]), json!([2])]);
    Ok(())
}

#[test]
fn inspects_the_first_record_when_file_size_equals_the_cap() -> TestResult {
    // Arrange
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(b"!\n")?;
    file.as_file().set_len(67_108_864)?;

    // Act
    let error = failure(load(file.path(), ARRAY_SCHEMA))?;

    // Assert
    assert_eq!(error["message"], "Invalid fixture at line 1");
    Ok(())
}

#[test]
fn rejects_oversized_file_before_reading_records() -> TestResult {
    // Arrange
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(b"!\n")?;
    file.as_file().set_len(67_108_865)?;

    // Act
    let error = failure(load(file.path(), ARRAY_SCHEMA))?;

    // Assert
    assert_eq!(
        error["message"],
        "Evaluation fixture exceeds its size limit"
    );
    Ok(())
}

#[test]
fn rejects_a_stream_that_grows_past_the_file_cap() -> TestResult {
    // Arrange
    let input = b"[1]\n[2]\n".as_slice();
    let cap = 4;

    // Act
    let error = failure(load_bounded(input, cap, ARRAY_SCHEMA))?;

    // Assert
    assert_eq!(
        error["message"],
        "Evaluation fixture exceeds its size limit"
    );
    Ok(())
}

#[test]
fn reports_the_size_limit_when_growth_cuts_a_record() -> TestResult {
    // Arrange
    let input = b"[123]\n".as_slice();
    let cap = 4;

    // Act
    let error = failure(load_bounded(input, cap, ARRAY_SCHEMA))?;

    // Assert
    assert_eq!(
        error["message"],
        "Evaluation fixture exceeds its size limit"
    );
    Ok(())
}

#[test]
fn rejects_unrepresentable_numbers_inside_an_object_and_array() -> TestResult {
    // Arrange
    let source = br#"{"samples":[1e400]}"#;

    // Act
    let error = strict_value(source)
        .err()
        .ok_or("Number should have been rejected")?;

    // Assert
    assert_eq!(error.to_string(), "Nonfinite number in fixture");
    Ok(())
}

#[test]
fn invalid_visitor_input_reports_the_unique_json_value_contract() -> TestResult {
    // Arrange
    let deserializer = BytesDeserializer::<Error>::new(b"fixture");

    // Act
    let error = Unique
        .deserialize(deserializer)
        .err()
        .ok_or("Bytes should have been rejected")?;

    // Assert
    assert_eq!(
        error.to_string(),
        "invalid type: byte array, expected a JSON value with unique object keys"
    );
    Ok(())
}

#[test]
fn verification_reports_a_mismatched_fixture_digest() -> TestResult {
    // Arrange
    let digest = json!(hash("original text"));

    // Act
    let error = failure(verify("edited text", &digest))?;

    // Assert
    assert_eq!(error["code"], "FINGERPRINT_MISMATCH");
    Ok(())
}
