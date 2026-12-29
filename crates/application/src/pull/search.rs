//! Unified pull-mode semantic search (MCP `search_skills` and CLI `skills lookup`).

use std::collections::BTreeMap;

use skill_issue_domain::activation::Tier;
use skill_issue_domain::governor::{OperationScope, SkipReason};
use skill_issue_domain::retrieval::{ShortlistOutcome, Stage1Mode, select_shortlist};
use skill_issue_domain::session::{BindingStatus, SessionRef};

use crate::ApplicationError;
use crate::ports::{GlobalConfig, IndexedSkillRecord, SessionSnapshot};
use crate::scoring::{
    BatchRequest, BatchRunError, BatchRunOutput, ScoringDeps, load_scoped_config,
    pack_approved_state, redact_and_build_candidates, run_scored_batch, scope_digest_for_bound,
    scope_digest_unbound, score_lexical_candidates,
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

fn tier_for_bps(cfg: &GlobalConfig, score_bps: u16, none_bps: Option<u16>) -> Tier {
    if none_bps.is_some_and(|n| score_bps <= n) {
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

fn build_operation_scope(req: &SearchRequest) -> OperationScope {
    match &req.session {
        Some(sref) => OperationScope::BoundSearch {
            session_id: format!("{:?}:{:?}", sref.key.harness, sref.key.host),
            operation_id: req.operation_id.clone(),
            turn_seq: req.turn_seq,
        },
        None => OperationScope::UnboundSearch {
            operation_id: req.operation_id.clone(),
        },
    }
}

fn lexical_fallback(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    eligible: &[IndexedSkillRecord],
    reason: &'static str,
) -> Result<SearchResponse, ApplicationError> {
    let scored = score_lexical_candidates(deps.store, &req.project_root, &req.query, eligible)?;
    let rec_map: BTreeMap<_, _> = eligible.iter().map(|r| (r.key.slot_id(), r)).collect();
    let selected = match select_shortlist(
        &req.query,
        &scored,
        req.limit,
        Stage1Mode::LexicalPull { limit: req.limit },
    ) {
        ShortlistOutcome::LexicalHits(v)
        | ShortlistOutcome::FullPassThrough(v)
        | ShortlistOutcome::Shortlisted(v) => v,
        ShortlistOutcome::EmptyLexical => Vec::new(),
    };
    let results = selected
        .into_iter()
        .filter_map(|item| {
            let rec = rec_map.get(&(item.scope_root_id, item.skill_id))?;
            Some(SearchHit {
                scope_root_id: rec.key.scope_root_id.clone(),
                skill_id: rec.key.skill_id.clone(),
                name: rec.name.clone(),
                description: rec.description.clone(),
                score_bps: item.lex_score_bps,
                tier: Tier::None,
                content_fingerprint: rec.key.version_hash.clone(),
                delivery_state: binding_state_for(snapshot, rec),
            })
        })
        .collect();
    Ok(SearchResponse {
        query: req.query.clone(),
        ranker: "fts5",
        method: "fts5",
        degraded_reason: Some(reason),
        bound: snapshot.is_some(),
        results,
    })
}

fn select_semantic_records(
    deps: &SearchDeps<'_>,
    cfg: &GlobalConfig,
    req: &SearchRequest,
    eligible: Vec<IndexedSkillRecord>,
) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
    if eligible.len() <= 64 {
        return Ok(eligible);
    }
    let mut by_slot: BTreeMap<_, _> = eligible
        .iter()
        .map(|rec| (rec.key.slot_id(), rec.clone()))
        .collect();
    let scored = score_lexical_candidates(deps.store, &req.project_root, &req.query, &eligible)?;
    let chosen = match select_shortlist(
        &req.query,
        &scored,
        cfg.shortlist_max,
        Stage1Mode::OnlineSemantic,
    ) {
        ShortlistOutcome::FullPassThrough(v)
        | ShortlistOutcome::Shortlisted(v)
        | ShortlistOutcome::LexicalHits(v) => v,
        ShortlistOutcome::EmptyLexical => Vec::new(),
    };
    Ok(chosen
        .into_iter()
        .filter_map(|item| by_slot.remove(&(item.scope_root_id, item.skill_id)))
        .collect())
}

fn filter_eligible(
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    raw: Vec<IndexedSkillRecord>,
) -> Vec<IndexedSkillRecord> {
    if req.include_delivered {
        return raw;
    }
    let Some(snap) = snapshot else {
        return raw;
    };
    raw.into_iter()
        .filter(|rec| {
            !snap
                .bindings
                .iter()
                .any(|b| b.key == rec.key && b.status == BindingStatus::Delivered)
        })
        .collect()
}

fn build_search_results(
    cfg: &GlobalConfig,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    selected: &[IndexedSkillRecord],
    out: BatchRunOutput,
) -> SearchResponse {
    let mut results: Vec<SearchHit> = out
        .observations
        .into_iter()
        .filter_map(|obs| {
            let rec = selected.get(usize::try_from(obs.handle).unwrap_or(usize::MAX))?;
            Some(SearchHit {
                scope_root_id: rec.key.scope_root_id.clone(),
                skill_id: rec.key.skill_id.clone(),
                name: rec.name.clone(),
                description: rec.description.clone(),
                score_bps: obs.score_bps,
                tier: tier_for_bps(cfg, obs.score_bps, obs.none_bps),
                content_fingerprint: rec.key.version_hash.clone(),
                delivery_state: binding_state_for(snapshot, rec),
            })
        })
        .collect();
    results.sort_by(|a, b| {
        b.score_bps
            .cmp(&a.score_bps)
            .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
            .then_with(|| a.skill_id.cmp(&b.skill_id))
    });
    results.truncate(req.limit);
    SearchResponse {
        query: req.query.clone(),
        ranker: "systemone",
        method: out.mode,
        degraded_reason: out.partial_batch.then_some("partial_batch"),
        bound: snapshot.is_some(),
        results,
    }
}

fn map_skipped_search_error(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    eligible: &[IndexedSkillRecord],
    reason: SkipReason,
) -> Result<SearchResponse, ApplicationError> {
    match reason {
        SkipReason::Budget => Err(ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: "invocation governor budget denied search".into(),
        }),
        SkipReason::BreakerDenied | SkipReason::RetryAfter => {
            lexical_fallback(deps, snapshot, req, eligible, "breaker_open")
        }
        SkipReason::PreflightDenied => Err(ApplicationError::PrivacyPolicyBlocked(
            "privacy_policy_blocked".into(),
        )),
        SkipReason::DeadlineExpired => Err(ApplicationError::ScorerUnavailable {
            reason: "deadline_expired".into(),
            detail: "search deadline expired".into(),
        }),
        other => Err(ApplicationError::ScorerUnavailable {
            reason: format!("{other:?}"),
            detail: "search skipped by governor".into(),
        }),
    }
}

fn map_search_error(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    eligible: &[IndexedSkillRecord],
    err: BatchRunError,
) -> Result<SearchResponse, ApplicationError> {
    match err {
        BatchRunError::Skipped(reason) => {
            map_skipped_search_error(deps, snapshot, req, eligible, reason)
        }
        BatchRunError::Transport(_) => lexical_fallback(deps, snapshot, req, eligible, "transport"),
        BatchRunError::AuthFailed(detail) => Err(ApplicationError::ScorerAuthFailed(detail)),
        BatchRunError::TransportPolicyDenied(detail) => {
            Err(ApplicationError::ScorerTransportPolicyDenied(detail))
        }
        BatchRunError::BadResponse(detail) => Err(ApplicationError::ScorerUnavailable {
            reason: "bad_response".into(),
            detail,
        }),
        BatchRunError::StaleFence => Err(ApplicationError::ScorerUnavailable {
            reason: "stale_fence".into(),
            detail: "breaker fence invalidated during search".into(),
        }),
        BatchRunError::StoreError(e) => Err(e),
    }
}

fn execute_semantic_search(
    deps: &SearchDeps<'_>,
    cfg: &GlobalConfig,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    eligible: Vec<IndexedSkillRecord>,
) -> Result<SearchResponse, ApplicationError> {
    let endpoint = deps.config.load_endpoint_config()?;
    let privacy = deps
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())?;
    let selected = select_semantic_records(deps, cfg, req, eligible.clone())?;
    if selected.is_empty() {
        return Ok(SearchResponse {
            query: req.query.clone(),
            ranker: "systemone",
            method: "none",
            degraded_reason: None,
            bound: snapshot.is_some(),
            results: Vec::new(),
        });
    }
    let candidates = redact_and_build_candidates(&selected, &privacy)?;
    let state = pack_approved_state(&req.query, None, &[], 0, &privacy, cfg.state_max_chars)
        .map_err(|_| ApplicationError::PrivacyPolicyBlocked("privacy_policy_blocked".into()))?;
    let scope_digest = snapshot.map_or_else(
        || scope_digest_unbound().to_string(),
        |s| scope_digest_for_bound(&s.session),
    );
    let rev = snapshot.map_or_else(
        || deps.store.health_check().map_or(0, |h| h.catalog_revision),
        |s| s.catalog_revision,
    );
    let catalog_fp = format!("rev:{rev}");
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
            endpoint: &endpoint,
            privacy: &privacy,
            invocation: &cfg.invocation,
            breaker_params: cfg.breaker,
            scope: build_operation_scope(req),
            is_push: false,
            scope_digest: &scope_digest,
            catalog_fingerprint: &catalog_fp,
            rendered_state: &state,
            candidates: &candidates,
            deadline_ms: deps.clock.now_ms().saturating_add(cfg.timeout_pull_ms),
            debounced: false,
        },
    );
    match outcome {
        Ok(out) => Ok(build_search_results(cfg, snapshot, req, &selected, out)),
        Err(err) => map_search_error(deps, snapshot, req, &eligible, err),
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
    let cfg = load_scoped_config(deps.config, &req.project_root)?;
    let snapshot = match req.session.as_ref() {
        Some(sref) => Some(
            deps.store
                .load_session_snapshot(sref, deps.clock.now_ms())?
                .ok_or_else(|| {
                    ApplicationError::SessionBindingConflict(
                        "session scope or generation mismatch".into(),
                    )
                })?,
        ),
        None => None,
    };
    let eligible = filter_eligible(
        snapshot.as_ref(),
        req,
        deps.store.list_eligible_skills(&req.project_root)?,
    );
    if req.offline || !cfg.scorer_enabled {
        return lexical_fallback(deps, snapshot.as_ref(), req, &eligible, "scorer_disabled");
    }
    execute_semantic_search(deps, &cfg, snapshot.as_ref(), req, eligible)
}
