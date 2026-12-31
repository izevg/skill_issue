use std::{io::Write, path::PathBuf};

use super::*;
use crate::{
    args::Primitive,
    eval::test_support::{TestResult, failure, named_row, success},
};

mod wire_validation;

const SOURCE: &str =
    include_str!("../../../../../../docs/benchmarks/fixtures/parity-smoke-v1.jsonl");

pub(super) fn parity_case(id: &str) -> TestResult<Value> {
    named_row(SOURCE, "case_id", id)
}

pub(super) fn arguments(fixtures: PathBuf) -> Parity {
    Parity {
        fixtures,
        offline_stub: true,
        endpoint_a: None,
        endpoint_b: None,
        revision_map: None,
        modes: vec![Primitive::Noul],
        thresholds_a: None,
        thresholds_b: None,
        max_cost_usd_per_1k: Some(0.0),
        cost_report_only: false,
        out: None,
    }
}

#[test]
fn zero_cost_cap_writes_an_offline_report_to_a_new_output_directory() -> TestResult {
    // Arrange
    let mut fixtures = tempfile::NamedTempFile::new()?;
    writeln!(fixtures, "{}", parity_case("P01-noul-single-gold")?)?;
    let root = tempfile::tempdir()?;
    let out = root.path().join("results/report.json");
    let mut args = arguments(fixtures.path().into());
    args.out = Some(out.clone());

    // Act
    success(run(args))?;
    let report: Value = serde_json::from_slice(&fs::read(out)?)?;

    // Assert
    assert_eq!(report["cases"][0]["case_id"], "P01-noul-single-gold");
    assert_eq!(
        report["cases"][0]["observed"]["expected_winner"],
        "pdf-extract"
    );
    assert_eq!(report["passed"], 1);
    Ok(())
}

#[test]
fn negative_cost_caps_fail_before_opening_the_fixture_file() -> TestResult {
    // Arrange
    let directory = tempfile::tempdir()?;
    let mut args = arguments(directory.path().join("missing.jsonl"));
    args.max_cost_usd_per_1k = Some(-0.01);

    // Act
    let error = failure(run(args))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    assert_eq!(error["message"], "Cost cap must be finite and nonnegative");
    Ok(())
}

#[test]
fn smoke_metrics_pool_attested_valid_pairs_of_one_primitive() -> TestResult {
    // Arrange
    let rows = SOURCE
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<Value>, _>>()?;

    // Act
    let report = success(offline(&rows))?;

    // Assert
    assert_eq!(report["smoke_metrics"]["noul"]["pairs"], 7);
    assert_eq!(report["smoke_metrics"]["choice"]["pairs"], 6);
    Ok(())
}

#[test]
fn per_fixture_thresholds_override_partition_defaults() -> TestResult {
    // Arrange
    let mut row = parity_case("P24-noul-cutoff-boundaries")?;
    row["thresholds"] = json!({
        "required": 0.8, "optional": 0.6, "none_max": 0.7,
        "max_required": 3, "max_optional": 3,
    });

    // Act
    let result = success(evaluate(&row))?;

    // Assert
    assert_eq!(
        result.partitions[0].classes,
        BTreeMap::from([("git-rebase".into(), 0), ("pdf-extract".into(), 1),])
    );
    Ok(())
}

#[test]
fn one_sided_score_does_not_count_as_a_single_candidate_pair() -> TestResult {
    // Arrange
    let mut row = parity_case("P11-noul-one-candidate")?;
    row["endpoint_b"]["scores"] = json!({});
    row["endpoint_b"]["expect_invalid"] = json!(true);
    row["expected_checks"] = json!({"included_in_pooled_spearman": false});

    // Act
    let report = success(offline(&[row]))?;

    // Assert
    assert_eq!(
        report["cases"][0]["observed"]["included_in_pooled_spearman"],
        false
    );
    Ok(())
}

#[test]
fn a_control_comparison_requires_matching_candidate_keys() -> TestResult {
    // Arrange
    let control = parity_case("P01-noul-single-gold")?;
    let mut variant = parity_case("P03-noul-ru")?;
    variant["expected_checks"] = json!({"control_ref":"P01-noul-single-gold"});

    // Act
    let error = failure(offline(&[control, variant]))?;

    // Assert
    assert_eq!(error["code"], "INVALID_ARGS");
    Ok(())
}
