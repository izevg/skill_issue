use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use serde_json::Value;

use crate::output::Failure;

use super::super::fixtures::{array, field, text, verify as check_digest};

pub(super) fn verify(row: &Value) -> Result<(), Failure> {
    let skills = verify_catalog(row)?;
    verify_project_contexts(row)?;
    verify_anchors(row, &skills)?;
    let events = array(row, "events")?;
    let origins = verify_events(events, &skills)?;
    verify_assertions(row, events.len())?;
    verify_responses(row, &origins, &skills)
}

fn verify_catalog(row: &Value) -> Result<BTreeMap<&str, &str>, Failure> {
    let mut skills = BTreeMap::new();
    for skill in array(row, "skill_catalog")? {
        skill_artifacts(skill)?;
        skills.insert(field(skill, "skill_id")?, text(skill, "raw_markdown")?);
    }
    Ok(skills)
}

fn verify_project_contexts(row: &Value) -> Result<(), Failure> {
    for context in array(row, "project_contexts")? {
        check_digest(text(context, "agents_md")?, &context["agents_md_hash"])?;
        check_digest(text(context, "readme_md")?, &context["readme_md_hash"])?;
    }
    Ok(())
}

fn verify_anchors(row: &Value, skills: &BTreeMap<&str, &str>) -> Result<(), Failure> {
    for anchor in optional_array(row, "initial_anchors") {
        let id = field(anchor, "skill_id")?;
        let doc = skills.get(id).copied().ok_or_else(invalid)?;
        let markdown = anchor["prior_raw_markdown"].as_str().unwrap_or(doc);
        check_digest(markdown, &anchor["version_hash"])?;
    }
    Ok(())
}

fn skill_artifacts(skill: &Value) -> Result<(), Failure> {
    check_digest(text(skill, "raw_markdown")?, &skill["version_hash"])?;
    let path = field(skill, "path")?;
    rooted(Path::new("/fixture"), path)?;
    verify_resources(skill)
}

fn verify_resources(skill: &Value) -> Result<(), Failure> {
    let manifest = skill["resource_manifest"].as_object().ok_or_else(invalid)?;
    let contents = skill["resource_contents"].as_object();
    if manifest.len() != contents.map_or(0, serde_json::Map::len) {
        return Err(invalid());
    }
    for (path, digest) in manifest {
        relative(path)?;
        check_digest(text(&skill["resource_contents"], path)?, digest)?;
    }
    Ok(())
}

fn verify_events<'a>(
    events: &'a [Value],
    skills: &BTreeMap<&str, &str>,
) -> Result<BTreeMap<&'a str, &'a Value>, Failure> {
    let mut event_ids = BTreeSet::new();
    let mut times = BTreeMap::new();
    let mut origins = BTreeMap::new();
    for (index, event) in events.iter().enumerate() {
        verify_event_clock(event, index, &mut times)?;
        if !event_ids.insert(field(event, "event_id")?) {
            return Err(invalid());
        }
        verify_event_input(event, skills)?;
        if event["type"] == "hook_event" {
            add_origin(&mut origins, event)?;
        }
    }
    Ok(origins)
}

fn verify_event_clock<'a>(
    event: &'a Value,
    index: usize,
    times: &mut BTreeMap<&'a str, u64>,
) -> Result<(), Failure> {
    let ts = event["timestamp_ms"].as_u64().ok_or_else(invalid)?;
    let prior = times.insert(field(event, "session_id")?, ts);
    if event["seq"] != (index + 1) || prior.is_some_and(|other| ts < other) {
        return Err(invalid());
    }
    Ok(())
}

fn verify_event_input(event: &Value, skills: &BTreeMap<&str, &str>) -> Result<(), Failure> {
    if event["skill_id"]
        .as_str()
        .is_some_and(|id| !skills.contains_key(id))
    {
        return Err(invalid());
    }
    if let Some(body) = event["payload"].get("input_request_body") {
        check_digest(body.to_string(), &event["payload"]["input_content_sha256"])?;
    }
    Ok(())
}

fn add_origin<'a>(
    origins: &mut BTreeMap<&'a str, &'a Value>,
    event: &'a Value,
) -> Result<(), Failure> {
    let turn = field(event, "turn_id")?;
    if let Some(retry) = event["retry_of_event_id"].as_str() {
        let origin = origins.get(turn).ok_or_else(invalid)?;
        let same = ["session_id", "harness", "event_name", "prompt"]
            .into_iter()
            .all(|key| event[key] == origin[key]);
        if origin["event_id"] != retry || !same {
            return Err(invalid());
        }
    } else if origins.insert(turn, event).is_some() {
        return Err(invalid());
    }
    Ok(())
}

fn verify_assertions(row: &Value, len: usize) -> Result<(), Failure> {
    let assertions = row["arm_expectations"].as_object().ok_or_else(invalid)?;
    for checks in assertions.values() {
        let checks = checks.as_array().ok_or_else(invalid)?;
        if checks.iter().any(|check| {
            check["at_seq"]
                .as_u64()
                .is_none_or(|seq| seq == 0 || seq > len as u64)
        }) {
            return Err(invalid());
        }
    }
    Ok(())
}

fn verify_responses(
    row: &Value,
    origins: &BTreeMap<&str, &Value>,
    skills: &BTreeMap<&str, &str>,
) -> Result<(), Failure> {
    let mut stages = BTreeSet::new();
    for response in array(&row["scorer_stub"], "responses")? {
        let turn = field(response, "turn_id")?;
        let origin = origins.get(turn).ok_or_else(invalid)?;
        let stage = response["call_stage"].as_str();
        if response["origin_event_id"] != origin["event_id"] || !stages.insert((turn, stage)) {
            return Err(invalid());
        }
        verify_score_keys(response, skills)?;
        verify_parity_arms(response, skills)?;
    }
    Ok(())
}

fn verify_parity_arms(response: &Value, skills: &BTreeMap<&str, &str>) -> Result<(), Failure> {
    for arm in ["endpoint_a", "endpoint_b"] {
        if let Some(endpoint) = response.get(arm) {
            parity_request(endpoint, skills)?;
        }
    }
    Ok(())
}

fn parity_request(endpoint: &Value, skills: &BTreeMap<&str, &str>) -> Result<(), Failure> {
    let body = &endpoint["wire_request_body"];
    if body["model"] != endpoint["pin"] {
        return Err(invalid());
    }
    check_digest(body.to_string(), &endpoint["wire_payload_sha256"])?;
    let content = serde_json::json!({"state":body["state"],"questions":body["questions"]});
    check_digest(content.to_string(), &endpoint["input_content_sha256"])?;
    verify_score_keys(endpoint, skills)
}

fn verify_score_keys(response: &Value, skills: &BTreeMap<&str, &str>) -> Result<(), Failure> {
    let grouped = optional_array(response, "choice_groups")
        .iter()
        .map(|group| &group["scores"]);
    let mut scores = [&response["noul"], &response["choice"]]
        .into_iter()
        .chain(grouped)
        .filter_map(Value::as_object);
    if scores.any(|scores| {
        scores
            .keys()
            .any(|key| key != "__none__" && !skills.contains_key(key.as_str()))
    }) {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn optional_array<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value[name].as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn rooted(base: &Path, fixture: &str) -> Result<PathBuf, Failure> {
    let suffix = fixture.strip_prefix("/fixture/").ok_or_else(invalid)?;
    Ok(base.join(relative(suffix)?))
}

fn relative(path: &str) -> Result<&Path, Failure> {
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    Ok(path)
}

fn invalid() -> Failure {
    Failure::usage("Replay fixture reference or event sequence is inconsistent")
}

#[cfg(test)]
mod tests;
