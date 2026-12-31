mod decode;

use serde_json::Value;
use skill_issue_application::push::{McpLoadPayload, McpLoadSkillObservation};

use self::decode::{DecodeOutcome, ResponseFlags, decode_carrier};
use super::tool::merge_flag;

pub(super) struct OuterFlags {
    pub extra: Value,
    pub call: Value,
    pub is_error: bool,
    pub truncated: Option<bool>,
    pub ranged_or_partial: Option<bool>,
}

struct NormalizedInput {
    requested_skill: Option<String>,
    expected_fingerprint: Option<String>,
    input_conflict: bool,
    has_range: bool,
    diagnostic: Option<&'static str>,
}

fn strip_load_skill_suffix(name: &str) -> Option<(&str, &'static str)> {
    for sep in ["__", ".", ":", "/"] {
        if let Some(prefix) = name.strip_suffix(&format!("{sep}load_skill"))
            && !prefix.is_empty()
        {
            return Some((prefix, sep));
        }
    }
    None
}

fn is_exact_server_segment(segment: &str) -> bool {
    segment == "skill_issue" || segment == "skill-issue"
}

pub(super) fn is_explicit_load_skill(name: &str) -> bool {
    if matches!(
        name,
        "load_skill" | "mcp_skill_issue_load_skill" | "mcp_skill-issue_load_skill"
    ) {
        return true;
    }
    let Some((prefix, sep)) = strip_load_skill_suffix(name) else {
        return false;
    };
    if sep == "__" {
        prefix.split("__").any(is_exact_server_segment)
    } else {
        is_exact_server_segment(prefix)
    }
}

pub(super) fn is_gateway_load_skill(name: &str) -> bool {
    strip_load_skill_suffix(name).is_some()
}

pub(super) fn try_parse(
    name: &str,
    input: &Value,
    results: [&Value; 2],
    flags: OuterFlags,
) -> Option<McpLoadSkillObservation> {
    let explicit = is_explicit_load_skill(name);
    if !explicit && !is_gateway_load_skill(name) {
        return None;
    }
    let (obs, recognized) = extract(input, results, flags);
    if explicit || recognized {
        Some(obs)
    } else {
        None
    }
}

fn extract(
    input: &Value,
    results: [&Value; 2],
    flags: OuterFlags,
) -> (McpLoadSkillObservation, bool) {
    let norm = normalize_input(input);
    let mut state = ResponseFlags {
        is_error: flags.is_error,
        truncated: flags.truncated,
        ranged_or_partial: flags.ranged_or_partial,
        diagnostic: norm.diagnostic,
    };
    decode::inspect_flags(&flags.extra, &mut state);
    decode::inspect_flags(&flags.call, &mut state);
    let results = [
        results[0],
        results[1],
        &flags.extra["result"],
        &flags.extra["output"],
        &flags.call["result"],
        &flags.call["output"],
    ];
    let (has_raw, response, recognized) = decode_carriers(results, &mut state);
    let obs = McpLoadSkillObservation {
        requested_skill: norm.requested_skill,
        expected_fingerprint: norm.expected_fingerprint,
        input_conflict: norm.input_conflict,
        has_range: norm.has_range,
        is_error: state.is_error,
        truncated: state.truncated,
        ranged_or_partial: state.ranged_or_partial,
        has_raw_response: has_raw,
        response,
        diagnostic: state.diagnostic,
    };
    (obs, recognized)
}

fn decode_carriers(
    results: [&Value; 6],
    state: &mut ResponseFlags,
) -> (bool, Option<McpLoadPayload>, bool) {
    let mut carriers = results.into_iter().filter(|v| !v.is_null());
    let Some(first) = carriers.next() else {
        return (false, None, false);
    };
    let first = decode_carrier(first, state);
    let Some(second) = carriers.next() else {
        return single_carrier(first);
    };
    let second = decode_carrier(second, state);
    let merged = merge_two_carriers(first, second, state);
    if let Some(third) = carriers.next() {
        for carrier in std::iter::once(third).chain(carriers) {
            decode::inspect_flags(carrier, state);
        }
        state.diagnostic = Some("ambiguous_tool_carriers");
        return (true, None, merged.2);
    }
    merged
}

fn single_carrier(outcome: DecodeOutcome) -> (bool, Option<McpLoadPayload>, bool) {
    match outcome {
        DecodeOutcome::Payload(payload) => {
            let ok = payload.schema_version == "1";
            (true, Some(*payload), ok)
        }
        DecodeOutcome::ErrorEnvelope => (true, None, true),
        DecodeOutcome::Malformed(_) | DecodeOutcome::NotLoadSkill => (true, None, false),
    }
}

fn merge_two_carriers(
    first: DecodeOutcome,
    second: DecodeOutcome,
    state: &mut ResponseFlags,
) -> (bool, Option<McpLoadPayload>, bool) {
    match (first, second) {
        (DecodeOutcome::Payload(left), DecodeOutcome::Payload(right)) if left == right => {
            let ok = left.schema_version == "1";
            (true, Some(*left), ok)
        }
        (DecodeOutcome::ErrorEnvelope, DecodeOutcome::ErrorEnvelope) => (true, None, true),
        (left, right) => {
            state.ranged_or_partial = merge_flag(state.ranged_or_partial, Some(true));
            if state.diagnostic.is_none() {
                state.diagnostic = Some("conflicting_tool_carriers");
            }
            let recognized = matches!(
                left,
                DecodeOutcome::Payload(_) | DecodeOutcome::ErrorEnvelope
            ) || matches!(
                right,
                DecodeOutcome::Payload(_) | DecodeOutcome::ErrorEnvelope
            );
            (true, None, recognized)
        }
    }
}

fn invalid_input(diag: &'static str) -> NormalizedInput {
    NormalizedInput {
        requested_skill: None,
        expected_fingerprint: None,
        input_conflict: true,
        has_range: false,
        diagnostic: Some(diag),
    }
}

fn normalize_input(input: &Value) -> NormalizedInput {
    let value = match input {
        Value::String(text) => match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => return invalid_input("malformed_tool_input"),
        },
        other => other.clone(),
    };
    match crate::mcp::observed_selector(value) {
        Ok(selector) => NormalizedInput {
            requested_skill: Some(selector.id),
            expected_fingerprint: selector.expected_fingerprint,
            has_range: selector.has_range,
            input_conflict: false,
            diagnostic: None,
        },
        Err(_) => invalid_input("invalid_tool_input_field"),
    }
}
