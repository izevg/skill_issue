use std::collections::BTreeMap;

use serde_json::{Value, json};
use skill_issue_application::admin::parity::{Partition, Probability, Score, Thresholds, classify};

use crate::output::Failure;

use super::super::super::{super::fixtures::field, validation::optional_array};

pub(super) fn observe_scores(
    scenario: &Value,
    event: &Value,
    responses: &[&Value],
    prior: &[Value],
    observed: &mut Value,
) -> Result<(), Failure> {
    if let Some(response) = responses
        .iter()
        .find(|response| response.get("endpoint_a").is_some())
    {
        return paired(scenario, response, observed);
    }
    let Some(response) = responses.iter().rev().find(|response| has_scores(response)) else {
        return Ok(());
    };
    let raw = partition(response, false)?;
    observed["E1"]["raw_partition"] = json!({"required":raw.required,"optional":raw.optional});
    if response.get("choice_groups").is_some() || response.get("choice").is_some() {
        let adjusted = partition(response, true)?;
        observed["E4"]["required_contains"] = json!(adjusted.required);
        observed["E4"]["keyed_partition"] = json!(adjusted.classes);
        if let Some(first) = prior
            .first()
            .and_then(|first| first["E4"]["keyed_partition"].as_object())
        {
            let flipped = adjusted
                .classes
                .iter()
                .filter(|(key, value)| first.get(*key) != Some(&json!(value)))
                .count();
            let ratio = flipped as f64 / adjusted.classes.len().max(1) as f64;
            observed["E4"]["keyed_flip_rate_vs_seq1"] = json!(ratio);
        }
    }
    if let Some(gold) = event["payload"]["gold_skill_ids"].as_array() {
        ranked_metrics(response, gold, observed)?;
    }
    Ok(())
}

fn has_scores(response: &Value) -> bool {
    ["noul", "choice", "choice_groups"]
        .into_iter()
        .any(|key| response.get(key).is_some())
}

fn partition(response: &Value, relative: bool) -> Result<Partition, Failure> {
    let thresholds = Thresholds::default();
    let mut scores = BTreeMap::new();
    if let Some(values) = response.get("noul") {
        append(&mut scores, values, None)?;
    } else if let Some(values) = response.get("choice") {
        let none = relative
            .then(|| probability(&values["__none__"]))
            .transpose()?;
        append(&mut scores, values, none)?;
    } else {
        for group in optional_array(response, "choice_groups") {
            let none = relative
                .then(|| probability(&group["p_none"]))
                .transpose()?;
            append(&mut scores, &group["scores"], none)?;
        }
    }
    Ok(classify(&scores, thresholds))
}

fn append(
    scores: &mut BTreeMap<String, Score>,
    value: &Value,
    none: Option<Probability>,
) -> Result<(), Failure> {
    let values = value
        .as_object()
        .ok_or_else(|| Failure::usage("Replay response scores must be keyed"))?;
    for (key, value) in values.iter().filter(|(key, _)| *key != "__none__") {
        let score = probability(value)?;
        let score = match none {
            Some(none) => Score::choice(score, none, Thresholds::default()),
            None => Score::noul(score),
        };
        scores.insert(key.clone(), score);
    }
    Ok(())
}

fn probability(value: &Value) -> Result<Probability, Failure> {
    Ok(Probability::parse(&value.to_string())?)
}

fn paired(scenario: &Value, response: &Value, observed: &mut Value) -> Result<(), Failure> {
    let id = field(scenario, "scenario_id")?;
    let a = &response["endpoint_a"];
    let b = &response["endpoint_b"];
    let winner_a = partition(a, false)?.top3;
    let winner_b = partition(b, false)?.top3;
    let agreement = winner_a.first() == winner_b.first();
    let verified = attests(a, id, "endpoint_a", "openrouter-upstream")
        && attests(b, id, "endpoint_b", "plumb-inference-runtime");
    observed["E1"]["top1_agreement"] = json!(agreement);
    observed["E5"] = json!({
        "top1_agreement":agreement,"served_revision_verified":verified,
        "input_content_sha256_match":a["input_content_sha256"] == b["input_content_sha256"],
    });
    Ok(())
}

fn attests(arm: &Value, scenario: &str, side: &str, issuer: &str) -> bool {
    let evidence = &arm["revision_attestation"];
    evidence["upstream_request_id"] == format!("{scenario}:{side}")
        && evidence["issuer"] == issuer
        && evidence["resolved_revision"] == arm["served_revision"]
        && arm["served_revision"] == arm["pin"]
}

fn ranked_metrics(response: &Value, gold: &[Value], observed: &mut Value) -> Result<(), Failure> {
    let scores = response["noul"]
        .as_object()
        .ok_or_else(|| Failure::usage("Replay gold ranking needs Noul scores"))?;
    let mut ranked: Vec<_> = scores
        .iter()
        .filter_map(|(key, score)| Some((key, score.as_f64()?)))
        .collect();
    ranked.sort_by(|(a, score), (b, other)| other.total_cmp(score).then_with(|| a.cmp(b)));
    let mut matches = 0;
    let mut ranks = serde_json::Map::new();
    for (index, (key, _)) in ranked.iter().enumerate() {
        if gold.iter().any(|id| id == *key) {
            ranks.insert((*key).clone(), json!(index + 1));
            matches += usize::from(index < 5);
        }
    }
    observed["gold_recall_at_5"] =
        json!((!gold.is_empty()).then_some(matches as f64 / gold.len() as f64));
    observed["gold_precision_at_5"] = json!(matches as f64 / 5.0);
    observed["gold_rank_max"] = json!(ranks);
    Ok(())
}
