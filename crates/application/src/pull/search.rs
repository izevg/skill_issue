//! Unified pull-mode semantic search (MCP `search_skills` and CLI `skills lookup`).

use std::collections::BTreeMap;

use skill_issue_domain::activation::Tier;
use skill_issue_domain::governor::{OperationScope, SkipReason};
use skill_issue_domain::retrieval::{ShortlistOutcome, Stage1Mode, select_shortlist};
use skill_issue_domain::session::{
    BindingStatus, SessionRef, SessionRegistry, SuppressionDecision, SuppressionReason,
    should_suppress_reentry,
};

use crate::ApplicationError;
use crate::ports::{GlobalConfig, IndexedSkillRecord};
use crate::scoring::{
    BatchRequest, BatchRunError, BatchRunOutput, ScoringDeps, build_scored_candidates,
    load_scoped_config, pack_approved_state, run_scored_batch, scope_digest_for_bound,
    scope_digest_unbound, score_lexical_candidates,
};

pub use crate::scoring::ScorerRuntimeDeps as SearchDeps;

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
    /// Optional degradation reason (`"scorer_disabled"`, `"transport"`, `"breaker_open"`, etc.).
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
    registry: &SessionRegistry,
    session: Option<&SessionRef>,
    rec: &IndexedSkillRecord,
) -> Option<String> {
    let sref = session?;
    let state = registry.sessions.get(&sref.key)?;
    let binding = state.bindings.get(&rec.key.slot_id())?;
    (binding.generation == sref.generation && binding.key == rec.key)
        .then(|| delivery_label(&binding.status).to_string())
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
    registry: &SessionRegistry,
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
                delivery_state: binding_state_for(registry, req.session.as_ref(), rec),
            })
        })
        .collect();
    Ok(SearchResponse {
        query: req.query.clone(),
        ranker: "fts5",
        method: "fts5",
        degraded_reason: Some(reason),
        bound: req.session.is_some(),
        results,
    })
}

fn filter_eligible(
    registry: &SessionRegistry,
    req: &SearchRequest,
    raw: Vec<IndexedSkillRecord>,
) -> Vec<IndexedSkillRecord> {
    if req.include_delivered {
        return raw;
    }
    let Some(session) = req
        .session
        .as_ref()
        .and_then(|s| registry.sessions.get(&s.key))
    else {
        return raw;
    };
    raw.into_iter()
        .filter(|rec| {
            should_suppress_reentry(session, &rec.key, 0, false)
                != SuppressionDecision::Suppress(SuppressionReason::AlreadyDelivered)
        })
        .collect()
}

fn build_search_results(
    cfg: &GlobalConfig,
    registry: &SessionRegistry,
    req: &SearchRequest,
    eligible: &[IndexedSkillRecord],
    out: BatchRunOutput,
) -> SearchResponse {
    let mut results: Vec<SearchHit> = out
        .observations
        .into_iter()
        .filter_map(|obs| {
            let rec = eligible.get(usize::try_from(obs.handle).unwrap_or(usize::MAX))?;
            Some(SearchHit {
                scope_root_id: rec.key.scope_root_id.clone(),
                skill_id: rec.key.skill_id.clone(),
                name: rec.name.clone(),
                description: rec.description.clone(),
                score_bps: obs.score_bps,
                tier: tier_for_bps(cfg, obs.score_bps, obs.none_bps),
                content_fingerprint: rec.key.version_hash.clone(),
                delivery_state: binding_state_for(registry, req.session.as_ref(), rec),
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
        degraded_reason: None,
        bound: req.session.is_some(),
        results,
    }
}

fn map_search_error(
    deps: &SearchDeps<'_>,
    registry: &SessionRegistry,
    req: &SearchRequest,
    eligible: &[IndexedSkillRecord],
    err: BatchRunError,
) -> Result<SearchResponse, ApplicationError> {
    match err {
        BatchRunError::Skipped(SkipReason::Budget) => Err(ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: "invocation governor budget denied search".into(),
        }),
        BatchRunError::Skipped(SkipReason::BreakerDenied | SkipReason::RetryAfter) => {
            lexical_fallback(deps, registry, req, eligible, "breaker_open")
        }
        BatchRunError::Skipped(SkipReason::PreflightDenied) => Err(
            ApplicationError::PrivacyPolicyBlocked("privacy_policy_blocked".into()),
        ),
        BatchRunError::AuthFailed(detail) => Err(ApplicationError::ScorerAuthFailed(detail)),
        BatchRunError::TransportPolicyDenied(detail) => {
            Err(ApplicationError::ScorerTransportPolicyDenied(detail))
        }
        BatchRunError::Transport(_) => lexical_fallback(deps, registry, req, eligible, "transport"),
        BatchRunError::BadResponse(detail) => Err(ApplicationError::ScorerUnavailable {
            reason: "bad_response".into(),
            detail,
        }),
        BatchRunError::Skipped(_) => lexical_fallback(deps, registry, req, eligible, "unavailable"),
        BatchRunError::StoreError(e) => Err(e),
    }
}

fn execute_semantic_search(
    deps: &SearchDeps<'_>,
    cfg: &GlobalConfig,
    registry: &SessionRegistry,
    req: &SearchRequest,
    eligible: &[IndexedSkillRecord],
) -> Result<SearchResponse, ApplicationError> {
    let endpoint = deps.config.load_endpoint_config()?;
    let privacy = deps
        .config
        .load_endpoint_privacy(&endpoint.canonical_identity())?;
    let state = pack_approved_state(
        &req.query,
        None,
        &[],
        (false, 0),
        &privacy.extra_secrets,
        cfg.state_max_chars,
    )
    .map_err(|_| ApplicationError::PrivacyPolicyBlocked("privacy_policy_blocked".into()))?;
    let candidates = build_scored_candidates(eligible);
    let scope_digest = req.session.as_ref().map_or_else(
        || scope_digest_unbound().to_string(),
        scope_digest_for_bound,
    );
    let catalog_fp = format!("rev:{}", registry.catalog.revision);
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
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
        Ok(out) => Ok(build_search_results(cfg, registry, req, eligible, out)),
        Err(err) => map_search_error(deps, registry, req, eligible, err),
    }
}

/// Runs unified semantic pull search (never mutates session EMA, topic, or delivery state).
pub fn search_skills(
    deps: &SearchDeps<'_>,
    req: &SearchRequest,
) -> Result<SearchResponse, ApplicationError> {
    if req.query.trim().is_empty() {
        return Err(ApplicationError::InvalidArgs(
            "query must not be empty".into(),
        ));
    }
    let cfg = load_scoped_config(deps.config, &req.project_root)?;
    let registry = deps.store.load_registry()?;
    let eligible = filter_eligible(
        &registry,
        req,
        deps.store.list_eligible_skills(&req.project_root)?,
    );
    if req.offline || !cfg.scorer_enabled {
        return lexical_fallback(deps, &registry, req, &eligible, "scorer_disabled");
    }
    if eligible.is_empty() {
        return Ok(SearchResponse {
            query: req.query.clone(),
            ranker: "systemone",
            method: "none",
            degraded_reason: None,
            bound: req.session.is_some(),
            results: Vec::new(),
        });
    }
    execute_semantic_search(deps, &cfg, &registry, req, &eligible)
}
