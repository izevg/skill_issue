mod catalog;

use serde_json::{Value, json};
use skill_issue_application::ports::{ConfigPort, StateStorePort};
use skill_issue_domain::breaker::BreakerMode;

use crate::{
    args::{Doctor, Window},
    commands::{doctor, index_status, load, session_status},
    output::Failure,
    runtime::Runtime,
};

use super::{
    super::{
        Server,
        http::{Request, Response},
    },
    PRINCIPAL, missing,
};

pub(super) fn read(server: &Server, request: &Request) -> Result<Response, Failure> {
    let runtime = &server.runtime;
    let value = match request.path.as_str() {
        "/api/v1/health" => health(runtime),
        "/api/v1/sessions" => sessions(runtime, request),
        "/api/v1/snapshot" => {
            snapshot(runtime, request.query.get("session_pk").map(String::as_str))
        }
        "/api/v1/skills" => catalog::read(runtime, request),
        "/api/v1/doctor" => doctor(runtime, Doctor::default()),
        "/api/v1/metrics/summary" => metrics(runtime, request),
        _ => return targeted(runtime, &request.path),
    };
    value.map(|value| Response::json(200, value))
}

fn targeted(runtime: &Runtime, path: &str) -> Result<Response, Failure> {
    let parts: Vec<_> = path.split('/').collect();
    let value = match parts.as_slice() {
        ["", "api", "v1", "sessions", id] => session_detail(runtime, id),
        ["", "api", "v1", "skills", root, skill, "preview"] => preview(runtime, root, skill),
        ["", "api", "v1", "operations", id] => Ok(runtime.store.ui_operation(PRINCIPAL, id)?),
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

fn preview(runtime: &Runtime, root: &str, skill: &str) -> Result<Option<Value>, Failure> {
    if runtime.root_for(skill)?.scope_root_id != root {
        return Ok(None);
    }
    let mut value = load(runtime, skill, Window::default())?;
    value["read_only"] = json!(true);
    Ok(Some(value))
}

fn health(runtime: &Runtime) -> Result<Value, Failure> {
    let mut value = index_status(runtime)?;
    value["version"] = json!(crate::VERSION);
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
    value["circuit_breaker"] = json!(match breaker.mode {
        BreakerMode::Closed => "closed",
        BreakerMode::Open => "open",
        BreakerMode::HalfOpen(_) => "half_open",
    });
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
    let catalog: Vec<_> = dashboard.records.iter().map(|record| json!({
        "scope_root_id":record.key.scope_root_id,"skill_id":record.key.skill_id,"name":record.name,
        "description":record.description,"content_fingerprint":record.key.version_hash,
    })).collect();
    Ok(json!({
        "sessions":sessions,"snapshot_event_seq":snapshot.snapshot_event_seq,
        "pruned_through":snapshot.pruned_through,"catalog_revision":snapshot.catalog_revision,
        "library":catalog,"metrics":dashboard.metrics,"health":{
            "wal_and_fts_ok":dashboard.health.wal_and_fts_ok,
            "indexed_skills":dashboard.health.indexed_skills,"issue_count":dashboard.health.issue_count,
        },
    }))
}

fn sessions(runtime: &Runtime, request: &Request) -> Result<Value, Failure> {
    let snapshot = runtime.store.read_ui_snapshot()?;
    let mut states: Vec<_> = snapshot.sessions.iter().collect();
    states.sort_by_key(|state| std::cmp::Reverse(state.last_activity_ms));
    let project = request.query.get("project_key");
    let limit = bounded(request, "limit", 50, 250)?;
    let sessions: Vec<_> = states
        .iter()
        .filter(|state| project.is_none_or(|key| state.session_ref().scope.project_root == *key))
        .take(limit)
        .map(|state| session_status(state, &snapshot))
        .collect();
    Ok(json!({"sessions":sessions,"snapshot_event_seq":snapshot.snapshot_event_seq}))
}

fn bounded(request: &Request, key: &str, default: usize, max: usize) -> Result<usize, Failure> {
    request.query.get(key).map_or(Ok(default), |value| {
        let error = || Failure::usage("Invalid dashboard query value");
        let number = value.parse::<usize>().map_err(|_| error())?;
        (1..=max)
            .contains(&number)
            .then_some(number)
            .ok_or_else(error)
    })
}

fn metrics(runtime: &Runtime, request: &Request) -> Result<Value, Failure> {
    let hours = bounded(request, "window_hours", 24, 24 * 30)?;
    Ok(runtime.store.ui_metrics(hours as u64)?)
}
