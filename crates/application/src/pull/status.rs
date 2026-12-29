//! Pull-mode session status, breaker inspection, and compact catalog listing.

use skill_issue_domain::breaker::{BreakerMode, TripOrigin};
use skill_issue_domain::governor::InvocationConfig;
use skill_issue_domain::session::{BindingStatus, DeliveryChannel, SessionRef};

use crate::ApplicationError;
use crate::ports::{ClockPort, ConfigPort, IndexedSkillRecord, SessionSnapshot, StateStorePort};
use crate::scoring::{load_scoped_config, load_status_config};

/// Injected ports for status and catalog inspection.
pub struct StatusDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Centralized config provider.
    pub config: &'a dyn ConfigPort,
    /// Clock source.
    pub clock: &'a dyn ClockPort,
}

/// Request for `get_skill_status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillStatusRequest {
    /// Canonical project root for tightening-only limit inspection.
    pub project_root: String,
    /// Optional verified bound session reference.
    pub session: Option<SessionRef>,
}

/// Compact summary of one active binding inside a verified current generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingStatusEntry {
    /// Scope root ID.
    pub scope_root_id: String,
    /// Skill ID.
    pub skill_id: String,
    /// Delivery status label.
    pub state: &'static str,
    /// Channel if delivered.
    pub delivered_via: Option<DeliveryChannel>,
}

/// Complete status snapshot returned by MCP `skill_status` and CLI `session status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillStatusOutput {
    /// True when SQLite WAL and FTS5 are healthy.
    pub store_healthy: bool,
    /// Current catalog revision.
    pub catalog_revision: u64,
    /// Indexed active skill count.
    pub indexed_skills: usize,
    /// Recorded validation issue count.
    pub issue_count: usize,
    /// Effective invocation governor config for the active scope.
    pub effective_invocation: InvocationConfig,
    /// Circuit breaker state label (`"closed"`, `"open"`, `"half_open"`).
    pub breaker_state: &'static str,
    /// Circuit breaker trip origin if open/half-open.
    pub trip_origin: Option<TripOrigin>,
    /// Active HTTP 429 embargo timestamp in milliseconds.
    pub retry_until_ms: i64,
    /// Active bindings for the verified current generation (empty when unbound).
    pub bindings: Vec<BindingStatusEntry>,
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

pub(super) fn verified_pull_scope(
    store: &dyn StateStorePort,
    session: Option<&SessionRef>,
    project_root: &str,
    now_ms: u64,
) -> Result<Option<SessionSnapshot>, ApplicationError> {
    let Some(sref) = session else {
        return Ok(None);
    };
    let snapshot = store
        .load_session_snapshot(sref, now_ms)?
        .filter(|snap| snap.session == *sref && snap.session.scope.project_root == project_root)
        .ok_or_else(|| {
            ApplicationError::SessionBindingConflict(
                "session project, scope, or generation mismatch".into(),
            )
        })?;
    Ok(Some(snapshot))
}

fn binding_entries(snapshot: SessionSnapshot) -> Vec<BindingStatusEntry> {
    snapshot
        .bindings
        .into_iter()
        .map(|b| BindingStatusEntry {
            scope_root_id: b.key.scope_root_id,
            skill_id: b.key.skill_id,
            state: binding_label(&b.status),
            delivered_via: b.delivered_via,
        })
        .collect()
}

/// Inspects store health, effective limits, breaker state, and verified current-generation bindings.
pub fn get_skill_status(
    deps: &StatusDeps<'_>,
    req: &SkillStatusRequest,
) -> Result<SkillStatusOutput, ApplicationError> {
    let scope = verified_pull_scope(
        deps.store,
        req.session.as_ref(),
        &req.project_root,
        deps.clock.now_ms(),
    )?;
    let project = scope.as_ref().map_or(req.project_root.as_str(), |snap| {
        snap.session.scope.project_root.as_str()
    });
    let (_, endpoint) = load_status_config(deps.config)?;
    let cfg = load_scoped_config(deps.config, project)?;
    let health = deps.store.health_check()?;
    let (breaker_state, trip_origin, retry_until_ms) = match endpoint.as_ref() {
        Some(endpoint) => {
            let breaker = deps.store.load_breaker(endpoint.canonical_identity())?;
            let state = match breaker.mode {
                BreakerMode::Closed => "closed",
                BreakerMode::Open => "open",
                BreakerMode::HalfOpen(_) => "half_open",
            };
            (state, breaker.trip_origin, breaker.retry_until_ms)
        }
        None => ("closed", None, 0),
    };
    let revision = scope
        .as_ref()
        .map_or(health.catalog_revision, |snap| snap.catalog_revision);
    if revision != health.catalog_revision {
        return Err(ApplicationError::SessionBindingConflict(
            "active catalog changed during status read".into(),
        ));
    }
    let bindings = scope.map(binding_entries).unwrap_or_default();
    Ok(SkillStatusOutput {
        store_healthy: health.wal_and_fts_ok,
        catalog_revision: revision,
        indexed_skills: health.indexed_skills,
        issue_count: health.issue_count,
        effective_invocation: cfg.invocation,
        breaker_state,
        trip_origin,
        retry_until_ms,
        bindings,
    })
}

/// Lists all eligible skill catalog entries visible to `project_root`.
pub fn list_skills(
    store: &dyn StateStorePort,
    project_root: &str,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    store.list_eligible_skills(project_root)
}
