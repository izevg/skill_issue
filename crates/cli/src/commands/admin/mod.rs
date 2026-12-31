mod doctor;
#[cfg(test)]
mod tests;

use std::{fs, io, path::Path};

use serde_json::{Value, json};
use skill_issue_adapters::sqlite_store::{
    SessionSkillSettings, UiSessionSummary, UiSkillMetadata, UiSnapshot, session_primary_key,
};
use skill_issue_application::{
    library::index_library_with_overlay,
    ports::{AliasOverlayStorePort, StateStorePort},
};
use skill_issue_domain::{
    breaker::BreakerMode,
    session::{BindingStatus, HostIdentity, SessionState},
};

use crate::{
    args::{Cache, Index, Session},
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime},
};

pub(crate) use doctor::doctor;
pub(super) use doctor::doctor_command;

pub(super) fn index(action: Index) -> Result<ResultOutput, Failure> {
    let runtime = Runtime::open(Local::discover()?)?;
    let result = match action {
        Index::Refresh { full, .. } => {
            let mut report = index_refresh(&runtime, full)?;
            report["issues"] = json!(super::skills::collect_issues(&runtime)?);
            report
        }
        Index::Status { .. } => index_status(&runtime)?,
    };
    Ok(result.into())
}

pub(crate) fn index_refresh(runtime: &Runtime, full: bool) -> Result<Value, Failure> {
    let overlay_file = runtime
        .enabled_overlay()?
        .map(|store| store.read_overlay().map(|s| s.parsed))
        .transpose()?;
    let attestation = runtime.store.load_local_replay_attestation()?;
    let result = index_library_with_overlay(
        &runtime.index(),
        &runtime.roots,
        overlay_file.as_ref(),
        attestation.as_ref(),
    )?;
    Ok(json!({
        "schema_version":"1", "full":full, "indexed_skills":result.indexed_skills,
        "issue_count":result.issue_count, "rejected_paths":result.rejected_paths,
        "catalog_revision":result.catalog_revision,
        "alias_set_digest":result.alias_set_digest,
        "active_aliases":result.active_aliases,
        "quarantined_aliases":result.quarantined_aliases.len(),
    }))
}

pub(crate) fn index_status(runtime: &Runtime) -> Result<Value, Failure> {
    let health = runtime.store.health_check()?;
    let roots = runtime.store.list_skill_roots()?;
    Ok(json!({
        "schema_version":"1", "indexed_skills":health.indexed_skills, "issue_count":health.issue_count,
        "catalog_revision":health.catalog_revision, "alias_set_digest":health.alias_set_digest,
        "root_count":roots.len(),
        "wal_and_fts_ok":health.wal_and_fts_ok,
        "db_size_bytes":fs::metadata(runtime.store.path())?.len(),
    }))
}

pub(super) fn cache(action: Cache) -> Result<ResultOutput, Failure> {
    let cache = Local::discover()?.paths.cache_dir;
    clear_cache(&cache, action)
}

fn clear_cache(cache: &Path, action: Cache) -> Result<ResultOutput, Failure> {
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
                .map(|state| session_status(state, &snapshot))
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

pub(crate) fn session_status(state: &SessionState, snapshot: &UiSnapshot) -> Value {
    let session = state.session_ref();
    let session_pk = session_primary_key(&session.key);
    let (host, child) = host_tuple(state);
    let settings = snapshot.skill_settings.get(&session_pk);
    let metadata = snapshot.skill_metadata.get(&session_pk);
    let summary = snapshot.session_summaries.get(&session_pk);
    let baseline = summary.and_then(|row| row.static_baseline_est);
    let savings = summary.and_then(|row| row.net_tokens_saved_est);
    let bindings: Vec<_> = state
        .bindings
        .values()
        .map(|binding| binding_status(binding, settings, metadata))
        .collect();
    json!({
        "session_pk":session_pk,"harness_id":session.key.harness.canonical_id(),
        "host_session_id":host,"child_id_opt":child,"project_key":session.scope.project_root,
        "worktree_path":session.scope.worktree_id,"context_generation":session.generation,
        "parent_session_pk":summary.and_then(|row| row.parent_session_pk.as_deref()),
        "active_phase":summary.map(|row| row.active_phase.as_str()),
        "counts":summary.map(delivery_counts),
        "static_baseline_est":baseline,"net_tokens_saved_est":savings,"tokens_saved_est":savings,
        "last_event_at_ms":summary.and_then(|row| row.last_event_at_ms),
        "is_pinned":state.pinned,"skills":bindings,
        "updated_at_ms":summary.map_or(state.last_activity_ms, |row| row.updated_at_ms),
        "pinned_skills":settings.map(|row| &row.pinned),
        "muted_skills":settings.map(|row| &row.muted),
    })
}

fn delivery_counts(row: &UiSessionSummary) -> Value {
    json!({
        "recommended":row.recommended_count,"load_requested":row.load_requested_count,
        "delivered":row.delivered_count,"unknown":row.unknown_count,"stale":row.deactivated_count,
    })
}

pub(crate) fn breaker_label(mode: BreakerMode) -> &'static str {
    match mode {
        BreakerMode::Closed => "closed",
        BreakerMode::Open => "open",
        BreakerMode::HalfOpen(_) => "half_open",
    }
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

fn binding_status(
    binding: &skill_issue_domain::session::BindingRecord,
    settings: Option<&SessionSkillSettings>,
    metadata: Option<&UiSkillMetadata>,
) -> Value {
    let slot = binding.key.slot_id();
    let projected = metadata.and_then(|metadata| metadata.get(&slot));
    json!({
        "scope_root_id":binding.key.scope_root_id,"skill_id":binding.key.skill_id,
        "delivery_state":binding_label(&binding.status),
        "delivered_via":binding.delivered_via.map(|value| format!("{value:?}").to_ascii_lowercase()),
        "content_fingerprint":binding.key.version_hash,
        "last_probability_bps":binding.score.map(|score| score.score_bps),
        "ema_probability_bps":binding.score.map(|score| score.ema_bps),
        "last_tier":binding.score.map(|score| tier_name(score.tier)),
        "last_reason":projected.and_then(|value| value.last_reason.as_deref()),
        "recommended_count":binding.rec_count,
        "updated_at_ms":projected.map(|value| value.updated_at_ms),
        "pinned":settings.is_some_and(|settings| settings.pinned.contains(&slot)),
        "muted":settings.is_some_and(|settings| settings.muted.contains(&slot)),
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

fn tier_name(tier: skill_issue_domain::activation::Tier) -> &'static str {
    use skill_issue_domain::activation::Tier;
    match tier {
        Tier::None => "none",
        Tier::Optional => "optional",
        Tier::Required => "required",
    }
}
