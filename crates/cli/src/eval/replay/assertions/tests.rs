use super::*;
use crate::eval::test_support::{TestResult, success};

fn case_for(arm: &str, stage: &str, check: &str, expected: Value) -> Value {
    let mut row = json!({
        "scenario_id": "test",
        "experimental_arm_coverage": {
            "E2": {"status": "inapplicable"},
            "E3": {"status": "inapplicable"},
            "E4": {"status": "inapplicable"},
            "E5": {"status": "inapplicable"},
        },
    });
    row["experimental_arm_coverage"][arm] = json!({"status": "evaluated"});
    row["arm_expectations"][arm] = json!([{
        "at_seq": 1, "check": check, "pipeline_stage": stage, "expected": expected,
    }]);
    row
}

fn replay(events: Vec<Value>) -> Replay {
    Replay {
        events,
        metrics: json!({}),
    }
}

#[test]
fn baseline_search_enables_only_its_lexical_arm() {
    // Arrange
    let mut row = case_for("E3", "retrieval", "lookup_contains", json!(["pdf-extract"]));
    row["experimental_arm_coverage"]["E4"]["status"] = json!("evaluated");
    let mode = ReplayMode::BaselineSearch;

    // Act
    let selected = [enabled(&row, mode, "E3"), enabled(&row, mode, "E4")];

    // Assert
    assert_eq!(selected, [true, false]);
}

#[test]
fn inheriting_the_raw_partition_copies_only_required_and_optional_checks() -> TestResult {
    // Arrange
    let mut row = super::super::tests::scenario("R05b")?;
    row["arm_expectations"]["E1"]
        .as_array_mut()
        .ok_or("Source arm assertions are missing")?
        .push(json!({
            "at_seq": 1, "check": "recommended_exact", "pipeline_stage": "policy", "expected": []
        }));
    let result = replay(vec![json!({
        "E3": {"required": ["git-rebase", "docker-debug"], "optional": ["sql-migrate", "rust-refactor"]}
    })]);

    // Act
    let case = success(report(&row, ReplayMode::BaselineSearch, &result))?;

    // Assert
    assert_eq!(case["arms"]["E3"]["assertions_checked"], 2);
    assert_eq!(case["passed"], true);
    Ok(())
}

#[test]
fn lexical_arm_reports_the_observed_glossary_token() -> TestResult {
    // Arrange
    let mut row = case_for("E3", "retrieval", "lookup_contains", json!(["pdf-extract"]));
    row["events"] = json!([{"seq": 1, "payload": {"lexical_query_token": "pdf"}}]);
    let result = replay(vec![json!({
        "E3": {"skills": ["pdf-extract"], "lexical_query_tokens": ["pdf"]}
    })]);

    // Act
    let case = success(report(&row, ReplayMode::BaselineSearch, &result))?;

    // Assert
    assert_eq!(
        case["arms"]["E3"]["checks"][1],
        json!({
            "arm": "E3", "seq": 1, "pipeline_stage": "retrieval", "check": "lexical_query_token",
            "expected": ["pdf"], "actual": ["pdf"], "passed": true,
        })
    );
    Ok(())
}

#[test]
fn hybrid_arm_reports_indexed_conflicts_at_the_first_observed_event() -> TestResult {
    // Arrange
    let mut row = case_for("E5", "policy", "required_exact", json!(["pdf-extract"]));
    row["skill_catalog"] = json!([{"skill_id": "pdf-extract", "conflicts": ["other"]}]);
    let result = replay(vec![
        json!({"E5": {"required": ["pdf-extract"]}}),
        json!({"E5": {"indexed_conflicts": {"pdf-extract": []}}}),
    ]);

    // Act
    let case = success(report(&row, ReplayMode::Hybrid, &result))?;

    // Assert
    assert_eq!(
        case["failures"],
        json!([{
            "arm": "E5", "seq": 2, "pipeline_stage": "policy", "check": "indexed_conflicts",
            "skill_id": "pdf-extract", "expected": ["other"], "actual": [], "passed": false,
        }])
    );
    Ok(())
}

#[test]
fn fails_if_the_session_reports_the_wrong_delivery_state() -> TestResult {
    // Arrange
    let row = case_for(
        "E5",
        "observation",
        "delivery_state_by_session",
        json!({"session": {"pdf-extract": "delivered"}}),
    );
    let result = replay(vec![json!({
        "E5": {"delivery_state_by_session": {"session": {"pdf-extract": "unknown"}}}
    })]);

    // Act
    let case = success(report(&row, ReplayMode::Hybrid, &result))?;

    // Assert
    assert_eq!(case["failures"][0]["check"], "delivery_state_by_session");
    assert_eq!(case["failures"][0]["passed"], false);
    Ok(())
}

#[test]
fn fails_if_a_required_subset_contains_an_unobserved_skill() -> TestResult {
    // Arrange
    let row = case_for(
        "E5",
        "policy",
        "required_contains",
        json!(["pdf-extract", "sql-migrate"]),
    );
    let result = replay(vec![
        json!({"E5": {"required": ["pdf-extract", "git-rebase"]}}),
    ]);

    // Act
    let case = success(report(&row, ReplayMode::Hybrid, &result))?;

    // Assert
    assert_eq!(case["failures"][0]["check"], "required_contains");
    assert_eq!(case["failures"][0]["passed"], false);
    Ok(())
}

#[test]
fn rejects_policy_observations_at_the_context_stage() -> TestResult {
    // Arrange
    let row = case_for("E5", "context", "required_exact", json!(["pdf-extract"]));
    let result = replay(vec![json!({"E5": {"required": ["pdf-extract"]}})]);

    // Act
    let case = success(report(&row, ReplayMode::Hybrid, &result))?;

    // Assert
    assert_eq!(case["failures"][0]["pipeline_stage"], "context");
    assert_eq!(case["failures"][0]["passed"], false);
    Ok(())
}

#[test]
fn a_lookup_exclusion_fails_when_the_observations_include_the_excluded_skill() -> TestResult {
    // Arrange
    let row = case_for("E3", "retrieval", "lookup_excludes", json!(["pdf-extract"]));
    let result = replay(vec![json!({"E3":{"skills":["pdf-extract","git-rebase"]}})]);

    // Act
    let case = success(report(&row, ReplayMode::BaselineSearch, &result))?;

    // Assert
    assert_eq!(
        case["failures"],
        json!([{
            "arm":"E3", "seq":1, "pipeline_stage":"retrieval", "check":"lookup_excludes",
            "expected":["pdf-extract"], "actual":["pdf-extract","git-rebase"], "passed":false,
        }])
    );
    Ok(())
}
