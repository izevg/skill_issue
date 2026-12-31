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
