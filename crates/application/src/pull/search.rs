//! Unified pull-mode semantic search (MCP `search_skills` and CLI `skills lookup`).

mod fallback;

use fallback::{lexical_fallback_direct, map_search_error};
use skill_issue_domain::activation::Tier;
use skill_issue_domain::governor::OperationScope;
use skill_issue_domain::session::{BindingStatus, SessionRef};

use crate::ApplicationError;
use crate::ports::{
    DebitSessionFence, GlobalConfig, IndexedSkillRecord, RetrievalSkill, SessionSnapshot,
    SystemOneEndpointConfig,
};
use crate::scoring::{
    BatchRequest, BatchRunOutput, ScoringDeps, load_scoped_config, pack_approved_state,
    redact_and_build_candidates, resolve_scored_handles, run_scored_batch, scope_digest_for_bound,
    scope_digest_unbound, validate_startup_config,
};

pub use crate::scoring::ScorerRuntimeDeps as SearchDeps;

/// Maximum allowed pull search limit matching the MCP schema contract.
pub const MAX_SEARCH_LIMIT: usize = 25;

/// Pull search request shared by MCP and CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    /// Query text to score.
    pub query: String,
    /// Maximum results returned (`1..=25`).
    pub limit: usize,
    /// Include already-delivered skills (default true).
    pub include_delivered: bool,
    /// Explicit `--offline` request bypassing `/v1/systemone`.
    pub offline: bool,
    /// Optional verified bound session (never fabricated from claims/CWD).
    pub session: Option<SessionRef>,
    /// Canonical repository root for scoped catalog lookup.
    pub project_root: String,
    /// Unique operation identifier for permit accounting.
    pub operation_id: String,
    /// Optional verified originating turn sequence when bound.
    pub turn_seq: Option<u64>,
}

/// Compact ranked skill hit returned by pull search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Winning catalog root ID.
    pub scope_root_id: String,
    /// Stable skill ID.
    pub skill_id: String,
    /// Display name.
    pub name: String,
    /// Concise description.
    pub description: String,
    /// Score in basis points `[0..=10_000]`.
    pub score_bps: u16,
    /// Assigned tier label (`"required"`, `"optional"`, `"none"`).
    pub tier: Tier,
    /// Content fingerprint.
    pub content_fingerprint: String,
    /// Present only in verified bound mode.
    pub delivery_state: Option<String>,
}

/// Pull search response envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResponse {
    /// Echoed query string.
    pub query: String,
    /// Ranker used (`"systemone"` or `"fts5"`).
    pub ranker: &'static str,
    /// Scoring method (`"noul"`, `"choice"`, `"fts5"`, or `"none"`).
    pub method: &'static str,
    /// Optional degradation reason (`"scorer_disabled"`, `"transport"`, `"breaker_open"`, `"partial_batch"`).
    pub degraded_reason: Option<&'static str>,
    /// True when bound to a verified session.
    pub bound: bool,
    /// Ranked hits truncated to caller `limit`.
    pub results: Vec<SearchHit>,
}

fn delivery_label(status: &BindingStatus) -> &'static str {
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

fn binding_state_for(
    snapshot: Option<&SessionSnapshot>,
    rec: &IndexedSkillRecord,
) -> Option<String> {
    let snap = snapshot?;
    let binding = snap.bindings.iter().find(|b| b.key == rec.key)?;
    Some(delivery_label(&binding.status).to_string())
}

fn tier_for_bps(cfg: &GlobalConfig, score_bps: u16) -> Tier {
    if score_bps == 0 {
        return Tier::None;
    }
    if score_bps >= cfg.policy.req_enter_bps {
        Tier::Required
    } else if score_bps >= cfg.policy.opt_enter_bps {
        Tier::Optional
    } else {
        Tier::None
    }
}

fn build_operation_scope(req: &SearchRequest) -> (OperationScope, DebitSessionFence) {
    match &req.session {
        Some(sref) => (
            OperationScope::BoundSearch {
                session_id: sref.key.canonical_session_id(),
                operation_id: req.operation_id.clone(),
                turn_seq: req.turn_seq,
            },
            DebitSessionFence::BoundSearch {
                session: sref.clone(),
                turn_seq: req.turn_seq,
            },
        ),
        None => (
            OperationScope::UnboundSearch {
                operation_id: req.operation_id.clone(),
            },
            DebitSessionFence::Unbound,
        ),
    }
}

pub(super) fn hit_from_record(
    rec: &IndexedSkillRecord,
    score_bps: u16,
    tier: Tier,
    snapshot: Option<&SessionSnapshot>,
) -> SearchHit {
    SearchHit {
        scope_root_id: rec.key.scope_root_id.clone(),
        skill_id: rec.key.skill_id.clone(),
        name: rec.name.clone(),
        description: rec.description.clone(),
        score_bps,
        tier,
        content_fingerprint: rec.key.version_hash.clone(),
        delivery_state: binding_state_for(snapshot, rec),
    }
}

fn is_delivered(snapshot: Option<&SessionSnapshot>, rec: &RetrievalSkill) -> bool {
    snapshot.is_some_and(|snap| {
        snap.bindings
            .iter()
            .any(|b| b.key == rec.key && b.status == BindingStatus::Delivered)
    })
}

pub(super) fn filter_semantic_eligible(
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    raw: Vec<RetrievalSkill>,
) -> Vec<RetrievalSkill> {
    raw.into_iter()
        .filter(|rec| {
            crate::scoring::key_builder::is_semantic_eligible(rec)
                && (req.include_delivered || !is_delivered(snapshot, rec))
        })
        .collect()
}

pub(super) fn filter_pull_eligible(
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    raw: Vec<RetrievalSkill>,
) -> Vec<RetrievalSkill> {
    raw.into_iter()
        .filter(|rec| {
            crate::scoring::key_builder::is_lexical_pull_eligible(rec)
                && (req.include_delivered || !is_delivered(snapshot, rec))
        })
        .collect()
}

fn collect_ranked_hits(
    cfg: &GlobalConfig,
    snapshot: Option<&SessionSnapshot>,
    selected: &[IndexedSkillRecord],
    pairs: Vec<(u32, u16)>,
) -> Vec<SearchHit> {
    let mut results: Vec<SearchHit> = pairs
        .into_iter()
        .filter_map(|(handle, score_bps)| {
            let rec = selected.get(usize::try_from(handle).unwrap_or(usize::MAX))?;
            Some(hit_from_record(
                rec,
                score_bps,
                tier_for_bps(cfg, score_bps),
                snapshot,
            ))
        })
        .collect();
    results.sort_by(|a, b| {
        b.score_bps
            .cmp(&a.score_bps)
            .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
            .then_with(|| a.skill_id.cmp(&b.skill_id))
    });
    results
}

fn build_search_results(
    cfg: &GlobalConfig,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    selected: &[IndexedSkillRecord],
    out: BatchRunOutput,
) -> Result<SearchResponse, ApplicationError> {
    let pairs = resolve_scored_handles(out.mode, &out.observations)?;
    let mut results = collect_ranked_hits(cfg, snapshot, selected, pairs);
    results.truncate(req.limit);
    Ok(SearchResponse {
        query: req.query.clone(),
        ranker: "systemone",
        method: out.mode,
        degraded_reason: out.partial_batch.then_some("partial_batch"),
        bound: snapshot.is_some(),
        results,
    })
}

struct SemanticSearchInput<'a> {
    cfg: &'a GlobalConfig,
    endpoint: &'a SystemOneEndpointConfig,
    snapshot: Option<&'a SessionSnapshot>,
    catalog_rev: u64,
    req: &'a SearchRequest,
    eligible: Vec<RetrievalSkill>,
}

fn execute_semantic_search(
    deps: &SearchDeps<'_>,
    input: SemanticSearchInput<'_>,
) -> Result<SearchResponse, ApplicationError> {
    let privacy = deps
        .config
        .load_endpoint_privacy(input.endpoint.canonical_identity())?;
    let selected = crate::scoring::key_builder::select_semantic_shortlist(
        deps.store,
        &input.req.project_root,
        &input.req.query,
        input.cfg.shortlist_max,
        input.catalog_rev,
        input.eligible,
    )?;
    if selected.is_empty() {
        return Ok(SearchResponse {
            query: input.req.query.clone(),
            ranker: "systemone",
            method: "none",
            degraded_reason: None,
            bound: input.snapshot.is_some(),
            results: Vec::new(),
        });
    }
    let candidates = redact_and_build_candidates(&selected, &privacy)?;
    let state = pack_approved_state(
        &input.req.query,
        None,
        &[],
        0,
        &privacy,
        input.cfg.state_max_chars,
    )
    .map_err(|_| ApplicationError::PrivacyPolicyBlocked("privacy_policy_blocked".into()))?;
    let scope_digest = input.snapshot.map_or_else(
        || scope_digest_unbound().to_string(),
        |s| scope_digest_for_bound(&s.session),
    );
    let catalog_fp = format!("rev:{}", input.catalog_rev);
    let (scope, session_fence) = build_operation_scope(input.req);
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
        config: deps.config,
        clock: deps.clock,
    };
    let outcome = run_scored_batch(
        &sdeps,
        &BatchRequest {
            endpoint: input.endpoint,
            privacy: &privacy,
            invocation: &input.cfg.invocation,
            breaker_params: input.cfg.breaker,
            scope,
            session_fence,
            scope_digest: &scope_digest,
            catalog_fingerprint: &catalog_fp,
            rendered_state: &state,
            candidates: &candidates,
            deadline_ms: deps
                .clock
                .now_ms()
                .saturating_add(input.cfg.timeout_pull_ms),
            debounce_session: None,
        },
    );
    match outcome {
        Ok(out) => build_search_results(input.cfg, input.snapshot, input.req, &selected, out),
        Err(err) => map_search_error(deps, input.snapshot, input.req, input.catalog_rev, err),
    }
}

fn validate_search_req(req: &SearchRequest) -> Result<(), ApplicationError> {
    if req.query.trim().is_empty() {
        return Err(ApplicationError::InvalidArgs(
            "query must not be empty".into(),
        ));
    }
    if req.limit == 0 || req.limit > MAX_SEARCH_LIMIT {
        return Err(ApplicationError::InvalidArgs(format!(
            "limit must be in 1..={MAX_SEARCH_LIMIT}"
        )));
    }
    Ok(())
}

/// Runs unified semantic pull search (never mutates session EMA, topic, or delivery state).
pub fn search_skills(
    deps: &SearchDeps<'_>,
    req: &SearchRequest,
) -> Result<SearchResponse, ApplicationError> {
    validate_search_req(req)?;
    let snapshot = super::status::verified_pull_scope(
        deps.store,
        req.session.as_ref(),
        &req.project_root,
        deps.clock.now_ms(),
    )?;
    let (_, endpoint) = validate_startup_config(deps.config)?;
    let project = snapshot.as_ref().map_or(req.project_root.as_str(), |snap| {
        snap.session.scope.project_root.as_str()
    });
    let cfg = load_scoped_config(deps.config, project)?;
    if req.offline || !cfg.scorer_enabled {
        return lexical_fallback_direct(deps, snapshot.as_ref(), req, "scorer_disabled");
    }
    let (catalog_rev, visible) = match snapshot.as_ref() {
        Some(snap) => (
            snap.catalog_revision,
            deps.store
                .list_session_skills_at_revision(&snap.session, snap.catalog_revision)?,
        ),
        None => deps.store.list_eligible_skills_with_revision(project)?,
    };
    let eligible = filter_semantic_eligible(snapshot.as_ref(), req, visible);
    execute_semantic_search(
        deps,
        SemanticSearchInput {
            cfg: &cfg,
            endpoint: &endpoint,
            snapshot: snapshot.as_ref(),
            catalog_rev,
            req,
            eligible,
        },
    )
}
