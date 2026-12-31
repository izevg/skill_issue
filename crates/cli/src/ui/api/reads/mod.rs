mod catalog;
mod governance;
#[cfg(test)]
mod tests;

use serde_json::{Value, json};
use skill_issue_adapters::sqlite_store::LatencyPercentiles;
use skill_issue_application::ports::{ConfigPort, StateStorePort};

use crate::{
    args::{Doctor, Window},
    commands::{breaker_label, doctor, index_status, load_from, session_status},
    output::Failure,
    runtime::Runtime,
};

use super::{
    super::{
        Server,
        http::{Request, Response},
    },
    missing,
};

pub(super) fn read(server: &Server, request: &Request) -> Result<Response, Failure> {
    let runtime = &server.runtime;
    if let Some(value) = governance::try_read(runtime, request) {
        return value.map(|value| Response::json(200, value));
    }
    let value = match request.path.as_str() {
        "/api/v1/health" => health(runtime),
        "/api/v1/sessions" => sessions(runtime, request),
        "/api/v1/snapshot" => {
            snapshot(runtime, request.query.get("session_pk").map(String::as_str))
        }
        "/api/v1/skills" => catalog::read(&runtime.refresh()?, request),
        "/api/v1/doctor" => doctor(&runtime.refresh()?, Doctor::default()),
        _ => return targeted(server, request),
    };
    value.map(|value| Response::json(200, value))
}

fn targeted(server: &Server, request: &Request) -> Result<Response, Failure> {
    let runtime = &server.runtime;
    if request.path == "/api/v1/setup/t3" {
        return t3_config().map(|value| Response::json(200, value));
    }
    if request.path == "/api/v1/metrics/summary" {
        return metrics(runtime, request).map(|value| Response::json(200, value));
    }
    let parts: Vec<_> = request.path.split('/').collect();
    let value = match parts.as_slice() {
        ["", "api", "v1", "sessions", id] => session_detail(runtime, id),
        ["", "api", "v1", "skills", root, skill, "preview"] => {
            preview(&runtime.refresh()?, request, root, skill)
        }
        ["", "api", "v1", "operations", id] => Ok(runtime
            .store
            .ui_operation(&server.operations.principal, id)?),
        _ => Ok(None),
    };
    Ok(value?.map_or_else(missing, |value| Response::json(200, value)))
}

fn session_detail(runtime: &Runtime, id: &str) -> Result<Option<Value>, Failure> {
    let snapshot = snapshot(runtime, Some(id))?;
    let first = snapshot["sessions"]
        .as_array()
        .and_then(|items| items.first());
    Ok(first.map(|session| {
        let mut result = session.clone();
        result["snapshot_event_seq"] = snapshot["snapshot_event_seq"].clone();
        result
    }))
}

fn t3_config() -> Result<Value, Failure> {
    let snippet = skill_issue_setup::print_t3_json(skill_issue_setup::DEFAULT_T3_PORT)?;
    Ok(json!({"snippet":snippet}))
}

fn preview(
    runtime: &Runtime,
    request: &Request,
    root: &str,
    skill: &str,
) -> Result<Option<Value>, Failure> {
    let project = request
        .query
        .get("project_key")
        .map(|value| crate::project::normalize_project_key(value))
        .unwrap_or_else(|| runtime.project().to_owned());
    let resolved = runtime.root_for(&project, skill)?;
    if resolved.scope_root_id != root {
        return Ok(None);
    }
    let window = Window {
        offset_bytes: query_number(request, "offset_bytes")?.unwrap_or_default(),
        max_bytes: query_number(request, "max_bytes")?,
        expected_fingerprint: request.query.get("expected_fingerprint").cloned(),
    };
    let mut value = load_from(runtime, &project, resolved, skill, window)?;
    value["read_only"] = json!(true);
    Ok(Some(value))
}

fn query_number<T: std::str::FromStr>(request: &Request, key: &str) -> Result<Option<T>, Failure> {
    request
        .query
        .get(key)
        .map(|value| {
            value
                .parse()
                .map_err(|_| Failure::usage("Invalid dashboard query value"))
        })
        .transpose()
}

fn health(runtime: &Runtime) -> Result<Value, Failure> {
    let mut value = index_status(runtime)?;
    value["version"] = json!(crate::VERSION);
    let latency = runtime.store.ui_scorer_latency(24)?;
    value["p50_ms"] = json!(latency.p50_ms);
    value["p95_ms"] = json!(latency.p95_ms);
    value["latency_p50_ms"] = value["p50_ms"].clone();
    value["latency_p95_ms"] = value["p95_ms"].clone();
    let endpoint = match runtime.local.config.load_endpoint_config() {
        Ok(endpoint) => endpoint,
        Err(error) => {
            let failure = Failure::from(error);
            value["degraded_reasons"] = json!([failure.envelope["error"]["code"]]);
            return Ok(value);
        }
    };
    let breaker = runtime.store.load_breaker(endpoint.canonical_identity())?;
    value["model_pin"] = json!(endpoint.model_pin());
    value["scorer_host"] = json!(
        endpoint
            .base_url()
            .split_once("://")
            .and_then(|(_, authority)| authority.split('/').next())
    );
    value["probe_epoch"] = json!(breaker.epoch);
    value["circuit_breaker"] = json!(breaker_label(breaker.mode));
    value["degraded_reasons"] = json!([]);
    Ok(value)
}

fn snapshot(runtime: &Runtime, pk: Option<&str>) -> Result<Value, Failure> {
    let dashboard = runtime.store.read_ui_dashboard(runtime.project(), pk)?;
    let snapshot = dashboard.snapshot;
    let sessions: Vec<_> = snapshot
        .sessions
        .iter()
        .map(|state| session_status(state, &snapshot))
        .collect();
    let catalog: Vec<_> = dashboard
        .records
        .iter()
        .map(|record| {
            governance::attach_governance(
                json!({
                    "scope_root_id":record.key.scope_root_id,"skill_id":record.key.skill_id,"name":record.name,
                    "description":record.description,"content_fingerprint":record.key.version_hash,
                }),
                record,
            )
        })
        .collect();
    Ok(json!({
        "sessions":sessions,"snapshot_event_seq":snapshot.snapshot_event_seq,
        "pruned_through":snapshot.pruned_through,"catalog_revision":snapshot.catalog_revision,
        "library":catalog,"metrics":metric_latency(dashboard.metrics, dashboard.scorer_latency),"health":{
            "p50_ms":dashboard.scorer_latency.p50_ms,"p95_ms":dashboard.scorer_latency.p95_ms,
            "wal_and_fts_ok":dashboard.health.wal_and_fts_ok,
            "indexed_skills":dashboard.health.indexed_skills,"issue_count":dashboard.health.issue_count,
        },
    }))
}

fn sessions(runtime: &Runtime, request: &Request) -> Result<Value, Failure> {
    let snapshot = runtime.store.read_ui_snapshot()?;
    let mut states: Vec<_> = snapshot.sessions.iter().collect();
    states.sort_by_key(|state| std::cmp::Reverse(state.last_activity_ms));
    let project = request
        .query
        .get("project_key")
        .map(|value| crate::project::normalize_project_key(value));
    let limit = bounded(request, "limit", 50, 250)?;
    let sessions: Vec<_> = states
        .iter()
        .filter(|state| {
            project
                .as_ref()
                .is_none_or(|key| state.session_ref().scope.project_root == *key)
        })
        .take(limit)
        .map(|state| session_status(state, &snapshot))
        .collect();
    Ok(json!({"sessions":sessions,"snapshot_event_seq":snapshot.snapshot_event_seq}))
}

fn bounded(request: &Request, key: &str, default: usize, max: usize) -> Result<usize, Failure> {
    let number = query_number(request, key)?.unwrap_or(default);
    (1..=max)
        .contains(&number)
        .then_some(number)
        .ok_or_else(|| Failure::usage("Invalid dashboard query value"))
}

fn metrics(runtime: &Runtime, request: &Request) -> Result<Value, Failure> {
    let hours = bounded(request, "window_hours", 24, 24 * 30)? as u64;
    Ok(metric_latency(
        runtime.store.ui_metrics(hours)?,
        runtime.store.ui_scorer_latency(hours)?,
    ))
}

fn metric_latency(mut metrics: Value, scorer: LatencyPercentiles) -> Value {
    let p50 = metrics["latency_p50_ms"].as_f64().or(scorer.p50_ms);
    let p95 = metrics["latency_p95_ms"].as_f64().or(scorer.p95_ms);
    metrics["p50_ms"] = json!(p50);
    metrics["latency_p50_ms"] = json!(p50);
    metrics["p95_ms"] = json!(p95);
    metrics["latency_p95_ms"] = json!(p95);
    metrics
}
