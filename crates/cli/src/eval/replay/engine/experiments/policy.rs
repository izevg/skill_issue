use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_application::{
    admin::replay::{repeated_inside_cooldown, resolve_conflicts},
    ports::{IndexedSkillRecord, StateStorePort},
};
use skill_issue_domain::activation::render_full_frame;
use skill_issue_harness::{HarnessId, SessionHint, SkillEvent, SkillOutcome, adapter_for};

use super::super::data::project;
use super::{Engine, Failure, field, optional_array};

pub(super) fn production(
    engine: &Engine<'_>,
    event: &Value,
    prior: &[Value],
    observed: &mut Value,
) -> Result<(), Failure> {
    if event["type"] != "hook_event" || observed.get("recommended").is_none() {
        return Ok(());
    }
    let previous = recent_turn(event, prior);
    let root = project(&engine.base, event)?;
    let records = engine.store.list_eligible_skills(&root.to_string_lossy())?;
    let repeated = cooldown(previous.map(|(_, turn)| turn), observed, event);
    let (metadata, suppressed) = conflicts(&records, observed);
    observed["indexed_conflicts"] = metadata;
    observed["conflict_suppressed_count"] = json!(suppressed.len());
    observed["conflict_suppressed_ids"] = json!(suppressed);
    observed["repeat_suppressed_by_cooldown"] = json!(repeated);
    if !suppressed.is_empty() || !repeated.is_empty() {
        emit(event, &records, &suppressed, &repeated, observed)?;
    }
    let current = observed["primary_recommended"].as_str();
    if let Some((turns_since_previous, turn)) = previous
        && current.is_some_and(|current| turn["primary_recommended"] != current)
    {
        observed["drift_latency_turns_max"] = json!(turns_since_previous + 1);
    }
    Ok(())
}

fn conflicts(records: &[IndexedSkillRecord], observed: &Value) -> (Value, Vec<String>) {
    let links: BTreeMap<_, _> = records
        .iter()
        .map(|skill| {
            let ids: Vec<_> = skill
                .conflicts_with
                .iter()
                .map(|(_, id)| id.as_str())
                .collect();
            (skill.key.skill_id.as_str(), ids)
        })
        .collect();
    let scores: BTreeMap<_, _> = observed["noul_replay_scores"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, score)| Some((id.as_str(), score.as_f64()?)))
        .collect();
    let ids: Vec<_> = optional_array(observed, "recommended")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let suppressed = resolve_conflicts(&ids, &links, &scores)
        .into_iter()
        .map(str::to_owned)
        .collect();
    (json!(links), suppressed)
}

fn cooldown(previous: Option<&Value>, observed: &Value, event: &Value) -> Vec<String> {
    if observed["degraded_reason"].is_string() || event["payload"]["explicit_reask"] == true {
        return Vec::new();
    }
    let Some(previous) = previous else {
        return Vec::new();
    };
    let top = observed["primary_recommended"].as_str();
    top.filter(|&id| previous["primary_recommended"] == id)
        .filter(|&id| {
            previous["noul_replay_scores"][id]
                .as_f64()
                .zip(observed["noul_replay_scores"][id].as_f64())
                .is_some_and(|(before, after)| repeated_inside_cooldown(before, after, false))
        })
        .map(str::to_owned)
        .into_iter()
        .collect()
}

fn emit(
    event: &Value,
    records: &[IndexedSkillRecord],
    conflicts: &[String],
    repeats: &[String],
    observed: &mut Value,
) -> Result<(), Failure> {
    let filter = |tier| {
        optional_array(observed, tier)
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| !conflicts.iter().chain(repeats).any(|blocked| blocked == id))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let required = filter("required");
    let optional = filter("optional");
    let recommended: Vec<_> = required.iter().chain(&optional).collect();
    let frame = render_full_frame(
        &super::turn::frame_records(records, &required),
        &super::turn::frame_records(records, &optional),
    );
    let protocol = render(event, &frame)?;
    observed["runtime_recommended"] = observed["recommended"].take();
    observed["primary_recommended"] = json!(recommended.first());
    observed["recommended"] = json!(recommended);
    observed["required"] = json!(required);
    observed["optional"] = json!(optional);
    observed["frame"] = json!(frame);
    observed["abstain_recorded"] = json!(recommended.is_empty());
    observed
        .as_object_mut()
        .ok_or_else(|| Failure::unavailable("Invalid replay hook observation"))?
        .extend(
            protocol
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
    Ok(())
}

fn recent_turn<'a>(event: &Value, prior: &'a [Value]) -> Option<(usize, &'a Value)> {
    prior
        .iter()
        .rev()
        .filter(|row| row["session_id"] == event["session_id"])
        .take_while(|row| row["turn_id"].is_string())
        .take(3)
        .enumerate()
        .find(|(_, row)| !optional_array(row, "required").is_empty())
}

pub(super) fn render(event: &Value, frame: &str) -> Result<Value, Failure> {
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
    let outcome = if frame.is_empty() {
        SkillOutcome::Silent
    } else {
        SkillOutcome::Recommend {
            model_text: frame.into(),
            user_text: None,
        }
    };
    let response = adapter_for(harness).render(
        &SkillEvent::PromptSubmit {
            hint,
            prompt: field(event, "prompt")?.into(),
            prompt_id: None,
            turn_id: None,
        },
        &outcome,
    );
    Ok(json!({
        "hook_stdout":response.stdout,
        "stdout_valid_protocol_json":serde_json::from_str::<Value>(response.stdout.trim()).is_ok_and(|value| value.is_object()),
        "injected_chars":frame.chars().count(),
        "frame_tokens":frame.len().div_ceil(4),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_reask_bypasses_cooldown_for_an_unchanged_top_skill() {
        // Arrange
        let turn = json!({"primary_recommended":"review","noul_replay_scores":{"review":0.9}});
        let reask = json!({"payload":{"explicit_reask":true}});

        // Act
        let repeats = cooldown(Some(&turn), &turn, &reask);

        // Assert
        assert_eq!(repeats, Vec::<String>::new());
    }
}
