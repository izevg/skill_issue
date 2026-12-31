use super::*;
use crate::eval::{
    parity::tests::arguments,
    test_support::{TestResult, success},
};

#[test]
fn counts_only_the_requested_primitives_in_holdout() -> TestResult {
    // Arrange
    let args = arguments("fixtures.jsonl".into());
    let rows = [
        json!({"split": "smoke", "mode": "noul", "candidates": [0]}),
        json!({"split": "holdout", "mode": "choice", "candidates": [0]}),
        json!({"split": "holdout", "mode": "noul", "candidates": vec![0; 65]}),
    ];

    // Act
    let posts = success(plan(&args, &rows))?;

    // Assert
    assert_eq!(posts, (7, 2));
    Ok(())
}

#[test]
fn named_arms_with_the_same_url_and_pin_share_an_endpoint() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let revision_map = dir.path().join("revisions.json");
    fs::write(&revision_map, br#"{"fixture-v1":"revision-v1"}"#)?;
    let mut args = arguments(dir.path().join("fixtures.jsonl"));
    args.offline_stub = false;
    args.endpoint_a = Some("name=control,url=https://scorer.invalid,pin=fixture-v1".into());
    args.endpoint_b = Some("name=variant,url=https://scorer.invalid,pin=fixture-v1".into());
    args.revision_map = Some(revision_map);

    // Act
    let same_endpoint = success(validate_arguments(&args))?;

    // Assert
    assert!(same_endpoint);
    Ok(())
}
