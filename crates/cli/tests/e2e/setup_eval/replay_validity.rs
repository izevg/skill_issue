use std::process::Output;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::support::{Sandbox, TestResult};

fn scenario(id: &str) -> TestResult<Value> {
    let fixture = include_str!("../../../../../docs/benchmarks/fixtures/replay-v1.jsonl");
    let key = format!("\"scenario_id\":\"{id}\"");
    let row = fixture
        .lines()
        .find(|line| line.contains(&key))
        .ok_or("Replay fixture missing")?;
    Ok(serde_json::from_str(row)?)
}

fn eval(sandbox: &Sandbox, row: &Value) -> TestResult<(Output, Value)> {
    let path = sandbox.write("replay.jsonl", row.to_string())?;
    let mut command = sandbox.command();
    let output = command
        .args(["eval", "--cases"])
        .arg(path)
        .args(["--mode", "hybrid", "--offline", "--jsonl"])
        .output()?;
    let first = std::str::from_utf8(&output.stdout)?
        .lines()
        .next()
        .ok_or("Replay report missing")?;
    let case = serde_json::from_str(first)?;
    Ok((output, case))
}

fn version_hash(content: &[u8]) -> String {
    let digest: String = Sha256::digest(content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{digest}")
}

fn remove_conflicts(skill: &mut Value) -> TestResult {
    let raw = skill["raw_markdown"]
        .as_str()
        .ok_or("Replay skill document missing")?;
    let edited = raw
        .lines()
        .filter(|line| *line != "metadata:" && !line.starts_with("  conflicts:"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    skill["version_hash"] = json!(version_hash(edited.as_bytes()));
    skill["raw_markdown"] = json!(edited);
    Ok(())
}

#[test]
fn replay_rejects_conflicts_missing_from_indexed_skill_documents() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut row = scenario("R05")?;
    remove_conflicts(&mut row["skill_catalog"][0])?;
    remove_conflicts(&mut row["skill_catalog"][1])?;

    // Act
    let (output, case) = eval(&sandbox, &row)?;

    // Assert
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(
        case["events"][2]["E5"]["indexed_conflicts"]["py-ruff"],
        json!([])
    );
    assert_eq!(case["events"][2]["E5"]["conflict_suppressed_count"], 0);
    assert_eq!(case["passed"], false);
    Ok(())
}

#[test]
fn replay_rejects_glossary_aliases_missing_from_the_prompt_tokens() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut row = scenario("R06")?;
    row["events"][0]["prompt"] = json!("извлеки таблицы из суперпдф отчета");

    // Act
    let (output, case) = eval(&sandbox, &row)?;

    // Assert
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(case["events"][0]["E1"]["scorer_calls_delta"], 2);
    assert_eq!(case["events"][0]["E3"]["lexical_query_tokens"], json!([]));
    assert_eq!(case["events"][0]["E3"]["gold_recall_at_5"], 0.0);
    Ok(())
}

#[test]
fn replay_accounts_for_failed_inherited_partition_checks() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut row = scenario("R05b")?;
    row["arm_expectations"]["E1"][0]["expected"] = json!(["docker-debug", "git-rebase"]);

    // Act
    let (output, case) = eval(&sandbox, &row)?;

    // Assert
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(case["arms"]["E2"]["assertions_checked"], 2);
    assert_eq!(case["arms"]["E3"]["assertions_checked"], 2);
    assert_eq!(case["arms"]["E2"]["checks"][0]["passed"], false);
    assert_eq!(case["arms"]["E3"]["checks"][0]["passed"], false);
    assert_eq!(case["events"][0]["E2"]["scorer_calls_delta"], 1);
    assert_eq!(case["events"][0]["E3"]["scorer_calls_delta"], 1);
    Ok(())
}

#[test]
fn replay_fails_when_only_the_inherited_shortlist_arm_disagrees() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut row = scenario("R05b")?;
    row["runtime_config"]["shortlist_m"] = json!(1);

    // Act
    let (output, case) = eval(&sandbox, &row)?;
    let failures = case["failures"]
        .as_array()
        .ok_or("Replay failures missing")?;

    // Assert
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(failures.len(), 2);
    assert_eq!(failures[0]["arm"], "E3");
    assert_eq!(failures[1]["arm"], "E3");
    Ok(())
}

#[test]
fn replay_continues_http_baseline_scoring_after_production_breaker_opens() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let row = scenario("R14a")?;

    // Act
    let (output, case) = eval(&sandbox, &row)?;

    // Assert
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        case["events"][1]["E1"]["call_sequence"],
        json!(["noul_500"])
    );
    assert_eq!(case["events"][1]["E1"]["degraded_reason"], "bad_response");
    assert_eq!(case["events"][1]["E1"]["breaker_open"], false);
    assert_eq!(case["events"][0]["E5"]["breaker_open"], true);
    assert_eq!(case["events"][1]["E5"]["scorer_calls_delta"], 0);
    assert_eq!(case["events"][1]["E2"]["scorer_calls_delta"], 1);
    assert_eq!(case["events"][1]["E3"]["scorer_calls_delta"], 1);
    Ok(())
}

#[test]
fn replay_observes_native_resume_before_child_delivery() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let row = scenario("R11")?;
    let markdown = row["skill_catalog"][0]["raw_markdown"]
        .as_str()
        .ok_or("Missing document")?;
    let content = skill_issue_domain::identity::encode_skill_content_v1(markdown.as_bytes(), &[])?;
    let version = version_hash(&content);

    // Act
    let (output, case) = eval(&sandbox, &row)?;

    // Assert
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        case["events"][4]["E5"]["native_session_start_source"],
        "resume"
    );
    assert_eq!(case["events"][4]["E5"]["session_generation"], 3);
    assert_eq!(
        case["events"][4]["E5"]["resumed_bindings"],
        json!([{
            "scope_root_id": "global", "skill_id": "sql-migrate", "version_hash": version,
            "generation": 3, "status": "LoadUnknown"
        }])
    );
    assert_eq!(
        case["events"][4]["E5"]["delivery_state_by_session"],
        json!({"sess-r11":{"sql-migrate":"unknown"}})
    );
    assert_eq!(
        case["events"][5]["E5"]["native_session_start_source"],
        "fork"
    );
    assert_eq!(case["events"][5]["E5"]["session_generation"], 1);
    assert_eq!(
        case["events"][5]["E5"]["delivery_state_by_session"],
        json!({
            "sess-r11":{"sql-migrate":"unknown"},
            "sess-r11-fork":{"sql-migrate":"unknown"},
        })
    );
    assert_eq!(
        case["events"][7]["E5"]["delivery_state_by_session"],
        json!({
            "sess-r11":{"sql-migrate":"unknown"},
            "sess-r11-fork":{"sql-migrate":"delivered"},
        })
    );
    Ok(())
}

#[test]
fn replay_scores_beta_with_alpha_uncommitted() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let row = scenario("R12")?;

    // Act
    let (output, case) = eval(&sandbox, &row)?;

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let reader = &case["events"][2]["E5"];
    assert_eq!(reader["recommended"], json!(["sql-migrate"]));
    assert_eq!(reader["call_sequence"], json!(["noul_200"]));
    assert_eq!(
        case["events"][3]["E5"]["storage_rows_by_scope"],
        json!({
            "/fixture/repo-alpha/wt-main":{},
            "/fixture/repo-beta/wt-feat":{},
        })
    );
    assert_eq!(case["events"][4]["E5"]["writer_waiting_for_release"], true);
    assert_eq!(case["events"][6]["E5"]["sqlite_wal_errors"], 0);
    Ok(())
}
