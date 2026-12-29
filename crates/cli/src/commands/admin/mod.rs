use std::{fs, io, path::Path};

use serde_json::{Value, json};
use skill_issue_application::{
    admin::{DoctorRequest, ProbeStatus, run_doctor},
    library::index_library,
    ports::{ProbeMode, StateStorePort},
};
use skill_issue_domain::session::{BindingStatus, HostIdentity, SessionState};

use crate::{
    VERSION,
    args::{Cache, Doctor, Index, Primitive, Session},
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime, build_target, id},
};

pub(super) fn doctor_command(args: Doctor) -> Result<ResultOutput, Failure> {
    let runtime = Runtime::open(Local::gated()?)?;
    doctor(&runtime, args).map(ResultOutput::from)
}

pub(crate) fn doctor(runtime: &Runtime, args: Doctor) -> Result<Value, Failure> {
    let mode = args.probe_mode.map(|mode| match mode {
        Primitive::Noul => ProbeMode::Noul,
        Primitive::Choice => ProbeMode::Choice,
    });
    let request = DoctorRequest {
        project_root: runtime.project().into(),
        operation_id: format!("doctor:{}", id()?),
        strict: args.strict,
        probe_scorer: args.probe_scorer,
        probe_mode: mode,
    };
    let result = run_doctor(&runtime.doctor(), &request)?;
    Ok(json!({
        "schema_version": "1", "version": VERSION, "target": build_target(),
        "config_path": result.config_path, "model_pin": result.model_pin,
        "store_healthy": result.store_healthy, "indexed_skills": result.indexed_skills,
        "issue_count": result.issue_count, "posts_sent": result.posts_sent,
        "probe": probe_json(result.probe_status),
    }))
}

fn probe_json(status: ProbeStatus) -> Value {
    match status {
        ProbeStatus::NotRun => json!({"status":"not_run"}),
        ProbeStatus::SkippedUnhealthyStore => {
            json!({"status":"skipped","reason":"store_unhealthy"})
        }
        ProbeStatus::SkippedDisabled => json!({"status":"skipped","reason":"scorer_disabled"}),
        ProbeStatus::Ok(mode) => json!({
            "status":"ok", "mode": match mode { ProbeMode::Noul => "noul", ProbeMode::Choice => "choice" },
        }),
        ProbeStatus::NoulUnsupported { status } => {
            json!({"status":"degraded","reason":"noul_unsupported","http_status":status})
        }
        ProbeStatus::Degraded { reason, .. } => json!({"status":"degraded","reason":reason}),
    }
}

pub(super) fn index(action: Index) -> Result<ResultOutput, Failure> {
    let runtime = Runtime::open(Local::discover()?)?;
    let result = match action {
        Index::Refresh { full, .. } => index_refresh(&runtime, full)?,
        Index::Status { .. } => index_status(&runtime)?,
    };
    Ok(result.into())
}

pub(crate) fn index_refresh(runtime: &Runtime, full: bool) -> Result<Value, Failure> {
    let result = index_library(&runtime.index(), &runtime.roots)?;
    Ok(json!({
        "schema_version":"1", "full":full, "indexed_skills":result.indexed_skills,
        "issue_count":result.issue_count, "rejected_paths":result.rejected_paths,
        "catalog_revision":result.catalog_revision,
    }))
}

pub(crate) fn index_status(runtime: &Runtime) -> Result<Value, Failure> {
    let health = runtime.store.health_check()?;
    let roots = runtime.store.list_skill_roots()?;
    Ok(json!({
        "schema_version":"1", "indexed_skills":health.indexed_skills, "issue_count":health.issue_count,
        "catalog_revision":health.catalog_revision, "root_count":roots.len(),
        "wal_and_fts_ok":health.wal_and_fts_ok,
        "db_size_bytes":fs::metadata(runtime.store.path())?.len(),
    }))
}

pub(super) fn cache(action: Cache) -> Result<ResultOutput, Failure> {
    let cache = Local::discover()?.paths.cache_dir;
    let Cache::Clear {
        all,
        mutants,
        scorer,
        project_ctx,
    } = action;
    let selection = match (all, mutants, scorer, project_ctx) {
        (_, true, _, _) => &["mutants"][..],
        (_, _, true, _) => &["scorer"],
        (_, _, _, true) => &["project-ctx"],
        _ => &["mutants", "scorer", "project-ctx", "parsed-skills"],
    };
    for part in selection {
        clear_directory(&cache.join(part))?;
    }
    Ok(json!({"schema_version":"1","cleared":selection}).into())
}

fn clear_directory(path: &Path) -> Result<(), Failure> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn backups() -> Result<ResultOutput, Failure> {
    let local = Local::discover()?;
    let count = skill_issue_adapters::library_fs::prune_backups(
        &local.paths.backups_dir,
        &local.paths.cache_dir,
    )?;
    Ok(json!({"schema_version":"1","pruned":count}).into())
}

pub(super) fn session(action: Session) -> Result<ResultOutput, Failure> {
    let local = Local::discover()?;
    let store = skill_issue_adapters::sqlite_store::SqliteStore::open(&local.paths.state_db)?;
    match action {
        Session::Prune { older_than_days } => {
            let pruned = match older_than_days {
                Some(days) => store.prune_sessions_older_than(days)?,
                None => store.prune_sessions()?,
            };
            Ok(json!({"schema_version":"1","pruned":pruned}).into())
        }
        Session::Status { binding, .. } => {
            let snapshot = store.read_ui_snapshot()?;
            let rows: Vec<_> = snapshot
                .sessions
                .iter()
                .filter(|state| matches_selector(state, &binding))
                .map(session_status)
                .collect();
            Ok(json!({"schema_version":"1","sessions":rows}).into())
        }
    }
}

fn matches_selector(state: &SessionState, selector: &crate::args::Binding) -> bool {
    let session = state.session_ref();
    selector
        .harness
        .is_none_or(|id| session.key.harness.canonical_id() == id.as_str())
        && selector
            .session
            .as_ref()
            .is_none_or(|id| session.key.host == HostIdentity::Root(id.clone()))
}

pub(crate) fn session_status(state: &SessionState) -> Value {
    let session = state.session_ref();
    let session_pk = skill_issue_adapters::sqlite_store::session_primary_key(&session.key);
    let (host, child) = host_tuple(state);
    let bindings: Vec<_> = state.bindings.values().map(binding_status).collect();
    json!({
        "session_pk":session_pk,"harness_id":session.key.harness.canonical_id(),
        "host_session_id":host,"child_id_opt":child,"project_key":session.scope.project_root,
        "worktree_path":session.scope.worktree_id,"context_generation":session.generation,
        "parent_session_pk":state.parent_key.as_ref().map(skill_issue_adapters::sqlite_store::session_primary_key),
        "is_pinned":state.pinned,"updated_at_ms":state.last_activity_ms,"skills":bindings,
    })
}

fn host_tuple(state: &SessionState) -> (&str, Option<&str>) {
    match &state.session_ref().key.host {
        HostIdentity::Root(id) => (id, None),
        HostIdentity::Child(id) => framed_child(id)
            .map(|(host, child)| (host, Some(child)))
            .or_else(|| {
                let parent = state.parent_key.as_ref()?;
                match &parent.host {
                    HostIdentity::Root(host) => Some((host.as_str(), Some(id.as_str()))),
                    HostIdentity::Child(encoded) => {
                        framed_child(encoded).map(|(host, _)| (host, Some(id.as_str())))
                    }
                }
            })
            .unwrap_or((id, None)),
    }
}

fn framed_child(value: &str) -> Option<(&str, &str)> {
    let (length, pair) = value.split_once(':')?;
    let Ok(length) = length.parse::<usize>() else {
        return None;
    };
    let (host, child) = pair.split_at_checked(length)?;
    (!host.is_empty() && !child.is_empty()).then_some((host, child))
}

fn binding_status(binding: &skill_issue_domain::session::BindingRecord) -> Value {
    json!({
        "scope_root_id":binding.key.scope_root_id,"skill_id":binding.key.skill_id,
        "delivery_state":binding_label(&binding.status),
        "delivered_via":binding.delivered_via.map(|value| format!("{value:?}").to_ascii_lowercase()),
        "content_fingerprint":binding.key.version_hash,
        "ema_probability_bps":binding.score.map(|score| score.ema_bps),
    })
}

fn binding_label(status: &BindingStatus) -> &'static str {
    match status {
        BindingStatus::Fresh => "discovered",
        BindingStatus::Eligible => "eligible",
        BindingStatus::Recommended => "recommended",
        BindingStatus::LoadPending(_) => "load_requested",
        BindingStatus::Delivered => "delivered",
        BindingStatus::LoadUnknown => "unknown",
        BindingStatus::Deactivated => "stale",
    }
}
