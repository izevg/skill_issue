use serde_json::{Value, json};

use crate::{args::ReplayMode, output::Failure};

use super::{super::fixtures::field, engine::Replay};

pub(super) fn report(row: &Value, mode: ReplayMode, result: &Replay) -> Result<Value, Failure> {
    let scenario = field(row, "scenario_id")?;
    let mut failures = Vec::new();
    let mut checked = 0;
    let arms = row["arm_expectations"]
        .as_object()
        .ok_or_else(|| Failure::usage("Replay arms are missing"))?;
    for (arm, checks) in arms {
        if should_check(arm, mode) {
            check_arm(arm, checks, result, &mut failures, &mut checked)?;
        }
    }
    Ok(json!({
        "schema_version":"1","type":"case","scenario_id":scenario,"passed":failures.is_empty() && checked > 0,
        "skipped":checked == 0,"assertions_checked":checked,"failures":failures,
        "events":result.events,"metrics":result.metrics,
    }))
}

fn should_check(arm: &str, mode: ReplayMode) -> bool {
    match mode {
        ReplayMode::Hybrid => true,
        ReplayMode::BaselinePush => arm == "E1",
        ReplayMode::BaselineSearch => arm == "E3",
    }
}

fn check_arm(
    arm: &str,
    checks: &Value,
    result: &Replay,
    failures: &mut Vec<Value>,
    checked: &mut usize,
) -> Result<(), Failure> {
    let checks = checks
        .as_array()
        .ok_or_else(|| Failure::usage("Replay checks are missing"))?;
    for check in checks {
        let seq = check["at_seq"]
            .as_u64()
            .ok_or_else(|| Failure::usage("Replay assertion has no event sequence"))?;
        let name = field(check, "check")?;
        let expected = &check["expected"];
        if name == "applicability" && expected == "not_applicable" {
            continue;
        }
        *checked += 1;
        let event = &result
            .events
            .get(seq.saturating_sub(1) as usize)
            .map_or(Value::Null, Clone::clone);
        let actual = event[arm]
            .get(name)
            .cloned()
            .unwrap_or_else(|| observation(event, name));
        if !check_value(event, &actual, expected, name) {
            failures.push(
                json!({"arm":arm,"seq":seq,"check":name,"expected":expected,"actual":actual}),
            );
        }
    }
    Ok(())
}

fn check_value(event: &Value, actual: &Value, expected: &Value, name: &str) -> bool {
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
