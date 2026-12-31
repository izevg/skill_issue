use serde_json::{Value, json};

use crate::{args::ReplayMode, output::Failure};

use super::{super::fixtures::field, engine::Replay, validation::optional_array};

pub(super) const ARMS: [&str; 5] = ["E1", "E2", "E3", "E4", "E5"];

pub(super) fn enabled(row: &Value, mode: ReplayMode, arm: &str) -> bool {
    let selected = match mode {
        ReplayMode::Hybrid => true,
        ReplayMode::BaselinePush => arm == "E1",
        ReplayMode::BaselineSearch => arm == "E3",
    };
    selected
        && match arm {
            "E1" => optional_array(&row["arm_expectations"], arm)
                .iter()
                .any(|check| check["check"] != "applicability"),
            _ => row["experimental_arm_coverage"][arm]["status"] != "inapplicable",
        }
}

pub(super) fn report(row: &Value, mode: ReplayMode, result: &Replay) -> Result<Value, Failure> {
    let scenario = field(row, "scenario_id")?;
    let mut evaluated = serde_json::Map::new();
    let mut checks = Vec::new();
    for arm in ARMS {
        let coverage = &row["experimental_arm_coverage"][arm];
        let start = checks.len();
        if enabled(row, mode, arm) {
            for check in checks_for(row, scenario, arm, coverage)? {
                checks.push(evaluate(arm, check, result)?);
            }
            additional_checks(row, result, arm, &mut checks);
        }
        evaluated.insert(
            arm.into(),
            json!({
                "coverage":coverage, "assertions_checked":checks.len() - start,
                "checks":&checks[start..],
            }),
        );
    }
    let failures: Vec<_> = checks
        .iter()
        .filter(|check| check["passed"] == false)
        .collect();
    Ok(json!({
        "schema_version":"1","type":"case","scenario_id":scenario,"passed":failures.is_empty() && !checks.is_empty(),
        "skipped":checks.is_empty(),"assertions_checked":checks.len(),"failures":failures,
        "arms":evaluated,"events":result.events,"metrics":result.metrics,
    }))
}

fn checks_for<'a>(
    row: &'a Value,
    scenario: &str,
    arm: &str,
    coverage: &Value,
) -> Result<Vec<&'a Value>, Failure> {
    let source = if coverage["status"] == "inherits" {
        let valid = matches!(
            (scenario, coverage["invariant"].as_str()),
            ("R05b", Some("raw_threshold_partition"))
                | ("R08", Some("loaded_prefilter"))
                | ("R14a", Some("http_failure_breaker"))
                | ("R14b", Some("transport_failure_breaker"))
        );
        if !valid {
            return Err(Failure::usage(
                "Replay arm inherits an invariant outside its scenario",
            ));
        }
        field(coverage, "arm")?
    } else {
        arm
    };
    let checks: Vec<_> = optional_array(&row["arm_expectations"], source)
        .iter()
        .filter(|check| check["check"] != "applicability")
        .filter(|check| {
            coverage["invariant"] != "raw_threshold_partition"
                || ["required_exact", "optional_exact"]
                    .into_iter()
                    .any(|key| check["check"] == key)
        })
        .collect();
    if checks.is_empty() {
        return Err(Failure::usage("Replay arm checks are missing"));
    }
    Ok(checks)
}

fn evaluate(arm: &str, check: &Value, result: &Replay) -> Result<Value, Failure> {
    let seq = check["at_seq"]
        .as_u64()
        .ok_or_else(|| Failure::usage("Replay assertion has no event sequence"))?;
    let name = field(check, "check")?;
    let stage = field(check, "pipeline_stage")?;
    let expected = &check["expected"];
    let event = result
        .events
        .get(seq.saturating_sub(1) as usize)
        .map_or(&Value::Null, |event| &event[arm]);
    let actual = event
        .get(name)
        .cloned()
        .unwrap_or_else(|| observation(event, name));
    let passed = stages::registered(stage, name) && check_value(event, &actual, expected, name);
    Ok(json!({
        "arm":arm,"seq":seq,"pipeline_stage":check["pipeline_stage"],"check":name,
        "expected":expected,"actual":actual,"passed":passed,
    }))
}

fn additional_checks(row: &Value, result: &Replay, arm: &str, checks: &mut Vec<Value>) {
    for (event, observed) in optional_array(row, "events").iter().zip(&result.events) {
        if arm == "E3" && event["payload"]["lexical_query_token"].is_string() {
            let actual = &observed[arm]["lexical_query_tokens"];
            let expected = json!([event["payload"]["lexical_query_token"]]);
            checks.push(json!({
                "arm":arm,"seq":event["seq"],"pipeline_stage":"retrieval","check":"lexical_query_token",
                "expected":expected,"actual":actual,"passed":actual == &expected,
            }));
        }
    }
    if arm == "E5" {
        indexed_metadata(row, result, checks);
    }
}

fn indexed_metadata(row: &Value, result: &Replay, checks: &mut Vec<Value>) {
    let Some((seq, observed)) = result.events.iter().enumerate().find_map(|(index, event)| {
        event["E5"]
            .get("indexed_conflicts")
            .map(|value| (index + 1, value))
    }) else {
        return;
    };
    for skill in optional_array(row, "skill_catalog")
        .iter()
        .filter(|skill| skill.get("conflicts").is_some())
    {
        let Some(id) = skill["skill_id"].as_str() else {
            continue;
        };
        let actual = &observed[id];
        let expected = &skill["conflicts"];
        checks.push(json!({
            "arm":"E5","seq":seq,"pipeline_stage":"policy","check":"indexed_conflicts","skill_id":id,
            "expected":expected,"actual":actual,"passed":actual == expected,
        }));
    }
}

fn check_value(event: &Value, actual: &Value, expected: &Value, name: &str) -> bool {
    if ["raw_partition", "keyed_partition", "storage_rows_by_scope"].contains(&name) {
        return actual == expected;
    }
    if name == "delivery_state_by_session" {
        return delivery_subset(actual, expected);
    }
    if let (Some(text), Some(marker)) = (event["context_text"].as_str(), expected.as_str()) {
        match name {
            "context_contains_marker" => return text.contains(marker),
            "context_excludes_marker" => return !text.contains(marker),
            _ => {}
        }
    }
    matches(actual, expected, name)
}

fn delivery_subset(actual: &Value, expected: &Value) -> bool {
    match (actual.as_object(), expected.as_object()) {
        (Some(actual), Some(expected)) => expected.iter().all(|(key, value)| {
            actual
                .get(key)
                .is_some_and(|actual| delivery_subset(actual, value))
        }),
        _ => actual == expected,
    }
}

fn observation(event: &Value, check: &str) -> Value {
    let key = match check {
        "recommended_contains" | "recommended_exact" | "refresh_notice_once" => "recommended",
        "required_contains" | "required_exact" => "required",
        "optional_contains" | "optional_exact" => "optional",
        "lookup_contains" | "lookup_excludes" | "healthy_searchable" | "index_contains" => "skills",
        "hook_payload_max_tokens" => "frame_tokens",
        "asked_keys_exact" => "asked_keys",
        "not_delivered" => "delivered",
        _ => check,
    };
    event[key].clone()
}

fn matches(actual: &Value, expected: &Value, name: &str) -> bool {
    if let (Some(actual), Some(expected)) = (actual.as_f64(), expected.as_f64()) {
        return if name.ends_with("_max") || name == "hook_payload_max_tokens" {
            actual <= expected
        } else {
            actual == expected
        };
    }
    if let (Some(actual), Some(expected)) = (actual.as_object(), expected.as_object()) {
        return expected
            .iter()
            .all(|(key, value)| actual.get(key) == Some(value));
    }
    match name {
        "healthy_searchable" | "index_contains" => subset(actual, expected),
        "not_delivered" | "lookup_excludes" => nonoverlap(actual, expected),
        name if name.ends_with("_contains") || name.ends_with("_include") => {
            subset(actual, expected)
        }
        _ => actual == expected,
    }
}

fn subset(actual: &Value, expected: &Value) -> bool {
    actual
        .as_array()
        .zip(expected.as_array())
        .is_some_and(|(actual, expected)| expected.iter().all(|value| actual.contains(value)))
}

fn nonoverlap(actual: &Value, expected: &Value) -> bool {
    actual
        .as_array()
        .zip(expected.as_array())
        .is_some_and(|(actual, expected)| expected.iter().all(|value| !actual.contains(value)))
}
mod stages;

#[cfg(test)]
mod tests;
