mod actions;
mod context;
mod data;
mod experiments;
mod runner;
mod stub;
mod wal;

use serde_json::{Value, json};

use crate::{args::ReplayMode, output::Failure, runtime::Local};

use super::super::fixtures::array;

pub(super) struct Replay {
    pub events: Vec<Value>,
    pub metrics: Value,
}

pub(super) fn replay(
    row: &Value,
    local: &Local,
    mode: ReplayMode,
    offline: bool,
) -> Result<Replay, Failure> {
    let events = array(row, "events")?;
    let mut engine = data::Engine::new(local, row, offline)?;
    if let Some(schedule) = row.get("concurrency_plan") {
        return wal::replay(&mut engine, schedule, events);
    }
    let mut observations = Vec::with_capacity(events.len());
    let mut context = context::ContextReplay::new(engine.dir.path());
    let mut delivery = super::delivery::DeliveryReplay::default();
    for event in events {
        let mut observed = match engine.event(event, mode) {
            Ok(value) => value,
            Err(error) => json!({"event_error":error.envelope["error"]}),
        };
        if offline {
            experiments::observe(row, event, &observations, &mut observed, &engine)?;
            context.observe(&engine, event, &mut observed)?;
            delivery.observe(row, event, &mut observed)?;
        }
        observations.push(observed);
    }
    let metrics = metrics(&observations, row);
    Ok(Replay {
        events: observations,
        metrics,
    })
}

fn metrics(observations: &[Value], row: &Value) -> Value {
    let responses = observations
        .iter()
        .filter(|value| value.get("recommended").is_some())
        .count();
    let abstain = observations
        .iter()
        .filter(|value| value["abstain_recorded"] == true)
        .count();
    let mut latency: Vec<_> = observations
        .iter()
        .filter_map(|value| value["latency_ms"].as_f64())
        .collect();
    latency.sort_by(f64::total_cmp);
    let quantile = |p: usize| {
        (latency.len() * p)
            .div_ceil(100)
            .checked_sub(1)
            .and_then(|index| latency.get(index))
            .copied()
    };
    let count = |key: &str| {
        observations
            .iter()
            .filter_map(|value| value[key].as_u64())
            .sum::<u64>()
    };
    let baseline = row["skill_catalog"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|skill| skill["raw_markdown"].as_str())
        .map(|doc| doc.len().div_ceil(4) as u64)
        .sum::<u64>();
    let frame = count("frame_tokens");
    let loaded = count("loaded_tokens");
    let scored = count("scorer_tokens");
    json!({
        "abstention_rate":(responses > 0).then_some(abstain as f64 / responses as f64),
        "latency_p50_ms":quantile(50),"latency_p95_ms":quantile(95),
        "static_baseline_est":baseline,"runtime_recommendations_est":frame,
        "loaded_skills_est":loaded,"scorer_tokens_est":scored,
        "net_tokens_saved_est":baseline as i128 - i128::from(frame) - i128::from(loaded) - i128::from(scored),
    })
}
