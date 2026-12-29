mod policy;
mod retrieval;
mod scoring;

use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_application::admin::replay::{ReplayAnchor, anchor_shortlist};

use super::data::Engine;
use crate::output::Failure;

use super::super::{super::fixtures::field, validation::optional_array};

pub(super) fn observe(
    row: &Value,
    event: &Value,
    prior: &[Value],
    result: &mut Value,
    engine: &Engine<'_>,
) -> Result<(), Failure> {
    if event["type"] != "hook_event" {
        return Ok(());
    }
    let turn = field(event, "turn_id")?;
    let responses: Vec<_> = optional_array(&row["scorer_stub"], "responses")
        .iter()
        .filter(|response| response["turn_id"] == turn)
        .collect();
    scoring::observe_scores(row, event, &responses, prior, result)?;
    if row["runtime_config"]["retrieval_fixture_boundary"] == "fts5_alias_rank" {
        retrieval::observe(row, event, result, engine)?;
    }
    if responses.iter().any(|response| {
        response["http_status"]
            .as_u64()
            .is_some_and(|status| (500..=599).contains(&status))
    }) {
        result["E1"]["degraded_reason"] = json!("bad_response");
        result["E1"]["breaker_open"] = json!(false);
        result["E1"]["scorer_calls_delta"] = json!(responses.len());
    }
    if event["payload"].get("rrf_ranked_keys").is_some() {
        reserve(row, event, result)?;
    }
    policy::observe(row, event, prior, result, &responses)?;
    observe_negative_control(row, result);
    Ok(())
}

fn observe_negative_control(row: &Value, result: &mut Value) {
    if optional_array(row, "tags")
        .iter()
        .any(|tag| tag == "negative-control")
    {
        let recommended = !optional_array(result, "recommended").is_empty();
        result["E1"]["false_activation_rate"] = json!(f64::from(recommended));
    }
}

fn reserve(row: &Value, event: &Value, result: &mut Value) -> Result<(), Failure> {
    let catalog = optional_array(row, "skill_catalog");
    let versions = catalog
        .iter()
        .filter(|skill| skill["valid"] == true)
        .map(|skill| Ok((field(skill, "skill_id")?, field(skill, "version_hash")?)))
        .collect::<Result<BTreeMap<_, _>, Failure>>()?;
    let anchors = optional_array(row, "initial_anchors")
        .iter()
        .map(anchor)
        .collect::<Result<Vec<_>, _>>()?;
    let options = &row["runtime_config"];
    let limit = options["shortlist_m"].as_u64().unwrap_or(64) as usize;
    let cap = options["anchor_cap_a_max"].as_u64().unwrap_or(6) as usize;
    let ranks: Vec<_> = optional_array(&event["payload"], "rrf_ranked_keys")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let result_set = anchor_shortlist(anchors, &versions, &ranks, limit, cap);
    let order: Vec<_> = result_set
        .reserved
        .iter()
        .chain(&result_set.fill)
        .copied()
        .collect();
    let full: Vec<_> = versions.keys().copied().collect();
    result["E1"]["full_catalog_passed_no_shortlist"] = json!(true);
    result["E1"]["scorer_request_chunks_exact"] = json!(full.chunks(64).collect::<Vec<_>>());
    result["E3"] = json!({
        "reserved_anchors_exact":result_set.reserved,"stale_anchor_evicted":result_set.stale,
        "anchor_overflow_evicted_exact":result_set.overflow,"shortlist_size_exact":order.len(),
        "rrf_fill_keys_exact":result_set.fill,"scorer_request_chunks_exact":order.chunks(64).collect::<Vec<_>>(),
    });
    Ok(())
}

fn anchor(value: &Value) -> Result<ReplayAnchor<'_>, Failure> {
    Ok(ReplayAnchor {
        skill_id: field(value, "skill_id")?,
        version: field(value, "version_hash")?,
        last_active_turn: value["last_active_turn_seq"].as_u64().unwrap_or_default(),
        score: value["last_score"].as_f64().unwrap_or_default(),
    })
}
