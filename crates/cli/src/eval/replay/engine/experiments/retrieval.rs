use std::collections::BTreeSet;

use serde_json::{Value, json};
use skill_issue_application::ports::StateStorePort;

use crate::output::Failure;

use super::{Engine, field, optional_array};

pub(super) fn observe(
    row: &Value,
    event: &Value,
    result: &mut Value,
    engine: &Engine<'_>,
) -> Result<(), Failure> {
    let token = field(&event["payload"], "lexical_query_token")?;
    let canonical = canonical_term(row, token);
    let cap = row["runtime_config"]["shortlist_m"].as_u64().unwrap_or(64) as usize;
    let (full, shortlist) = query(engine, canonical, cap)?;
    let partition = &result["E1"]["raw_partition"];
    let recommendations = [
        optional_array(partition, "required"),
        optional_array(partition, "optional"),
    ]
    .concat();
    let filtered: Vec<_> = recommendations
        .iter()
        .filter(|skill| shortlist.iter().any(|id| *skill == id))
        .cloned()
        .collect();
    result["E1"]["scorer_request_chunks_exact"] = json!(full.chunks(64).collect::<Vec<_>>());
    result["E1"]["recommended_exact"] = json!(recommendations);
    result["E3"]["scorer_request_chunks_exact"] = json!(shortlist.chunks(64).collect::<Vec<_>>());
    result["E3"]["recommended_exact"] = json!(filtered);
    let gold = optional_array(&event["payload"], "gold_skill_ids");
    let found = gold
        .iter()
        .filter(|skill| filtered.iter().take(5).any(|id| id == *skill))
        .count();
    result["E3"]["gold_recall_at_5"] =
        json!((!gold.is_empty()).then_some(found as f64 / gold.len() as f64));
    Ok(())
}

fn canonical_term<'a>(row: &'a Value, token: &'a str) -> &'a str {
    row["runtime_config"]["fts5_aliases"]
        .as_object()
        .into_iter()
        .flatten()
        .find(|(key, values)| {
            key.as_str() == token
                || values
                    .as_array()
                    .is_some_and(|values| values.iter().any(|name| name == token))
        })
        .map_or(token, |(key, _)| key.as_str())
}

fn query(
    engine: &Engine<'_>,
    term: &str,
    max: usize,
) -> Result<(Vec<String>, Vec<String>), Failure> {
    let project = engine.dir.path().to_string_lossy();
    let mut full: Vec<_> = engine
        .store
        .list_eligible_skills(&project)?
        .into_iter()
        .map(|record| record.key.skill_id)
        .collect();
    full.sort_unstable();
    let hits = engine
        .store
        .query_lexical_candidates(&project, term)?
        .into_iter()
        .map(|hit| hit.record.key.skill_id);
    let mut seen = BTreeSet::new();
    let shortlist = hits
        .chain(full.iter().cloned())
        .filter(|id| seen.insert(id.clone()))
        .take(max)
        .collect();
    Ok((full, shortlist))
}
