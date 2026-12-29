use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_application::admin::replay::{repeated_inside_cooldown, resolve_conflicts};
use skill_issue_harness::{HarnessId, SessionHint, SkillEvent, SkillOutcome, adapter_for};

use crate::output::Failure;

use super::{field, optional_array};

pub(super) fn observe(
    row: &Value,
    event: &Value,
    prior: &[Value],
    result: &mut Value,
    responses: &[&Value],
) -> Result<(), Failure> {
    if let Some(frame) = result["frame"].as_str() {
        result["stdout_valid_protocol_json"] = json!(protocol_json(event, frame)?);
    }
    let current = result["primary_recommended"].as_str();
    if prior
        .last()
        .and_then(|value| value["primary_recommended"].as_str())
        .zip(current)
        .is_some_and(|(before, current)| before != current)
    {
        result["drift_latency_turns_max"] = json!(1);
    }
    let scores = noul_scores(responses);
    let repeated = continuity(event, prior, result, &scores);
    let suppressed = conflicts(row, result, &scores);
    let recommended: Vec<_> = optional_array(result, "recommended")
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| !suppressed.contains(id) && !repeated.contains(id))
        .collect();
    let recommended = json!(recommended);
    let count = suppressed.len();
    let suppressed = json!(suppressed);
    result["noul_replay_scores"] = json!(scores);
    result["E5"]["conflict_suppressed_count"] = json!(count);
    result["E5"]["conflict_suppressed_ids"] = suppressed;
    result["E5"]["recommended_exact"] = recommended.clone();
    result["E5"]["recommended_contains"] = recommended.clone();
    result["E5"]["refresh_notice_once"] = recommended;
    result["E5"]["repeat_suppressed_by_cooldown"] = json!(repeated);
    Ok(())
}

fn conflicts<'a>(row: &Value, result: &'a Value, scores: &BTreeMap<&str, f64>) -> Vec<&'a str> {
    let ranked: Vec<_> = optional_array(result, "recommended")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let conflicts = optional_array(row, "skill_catalog")
        .iter()
        .filter_map(|skill| {
            let id = skill["skill_id"].as_str()?;
            let links = optional_array(skill, "conflicts")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            Some((id, links))
        })
        .collect();
    resolve_conflicts(&ranked, &conflicts, scores)
}

fn continuity<'a>(
    event: &Value,
    prior: &'a [Value],
    result: &mut Value,
    scores: &BTreeMap<&str, f64>,
) -> Vec<&'a str> {
    let Some(previous) = recent_turn(event, prior) else {
        return Vec::new();
    };
    let Some(top) = winning_score(scores) else {
        return Vec::new();
    };
    let anchor = optional_array(previous, "required");
    if anchor.first().and_then(Value::as_str) == Some(top) {
        result["E2"]["active_anchor_retained"] = json!(anchor);
    }
    optional_array(&previous["E5"], "recommended_exact")
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| within_cooldown(event, previous, scores, top, id))
        .collect()
}

fn recent_turn<'a>(event: &Value, prior: &'a [Value]) -> Option<&'a Value> {
    prior
        .iter()
        .rev()
        .filter(|row| row["session_id"] == event["session_id"])
        .take_while(|row| row["turn_id"].is_string())
        .take(3)
        .find(|row| !optional_array(row, "required").is_empty())
}

fn within_cooldown(
    event: &Value,
    previous: &Value,
    scores: &BTreeMap<&str, f64>,
    winner: &str,
    id: &str,
) -> bool {
    let pair = previous["noul_replay_scores"][id]
        .as_f64()
        .zip(scores.get(id));
    id == winner
        && pair.is_some_and(|(before, after)| {
            repeated_inside_cooldown(before, *after, event["payload"]["explicit_reask"] == true)
        })
}

fn noul_scores<'a>(responses: &[&'a Value]) -> BTreeMap<&'a str, f64> {
    responses
        .iter()
        .find_map(|response| response["noul"].as_object())
        .into_iter()
        .flatten()
        .filter_map(|(key, score)| Some((key.as_str(), score.as_f64()?)))
        .collect()
}

fn winning_score<'a>(scores: &BTreeMap<&'a str, f64>) -> Option<&'a str> {
    scores
        .iter()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(&id, _)| id)
}

fn protocol_json(event: &Value, frame: &str) -> Result<bool, Failure> {
    let harness = HarnessId::from_slug(field(event, "harness")?)
        .ok_or_else(|| Failure::usage("Replay harness is unsupported"))?;
    let hint = SessionHint {
        harness_id: harness,
        host_session_id: Some(field(event, "session_id")?.into()),
        child_id_opt: None,
        is_subagent: false,
        cwd: None,
        roots: Vec::new(),
        model: None,
        transcript: None,
    };
    let response = adapter_for(harness).render(
        &SkillEvent::PromptSubmit {
            hint,
            prompt: field(event, "prompt")?.into(),
            prompt_id: None,
            turn_id: None,
        },
        &SkillOutcome::Recommend {
            model_text: frame.into(),
            user_text: None,
        },
    );
    Ok(serde_json::from_str::<Value>(response.stdout.trim()).is_ok_and(|value| value.is_object()))
}
