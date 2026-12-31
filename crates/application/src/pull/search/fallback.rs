//! Lexical fallback and error mapping for pull-mode search.

use skill_issue_domain::activation::Tier;
use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::retrieval::{ShortlistOutcome, Stage1Mode, select_shortlist};

use super::{SearchDeps, SearchRequest, SearchResponse, filter_pull_eligible, hit_from_record};
use crate::ApplicationError;
use crate::ports::{RetrievalSkill, SessionSnapshot};
use crate::scoring::{BatchRunError, key_builder::score_lexical_candidates_at_revision};

pub(super) fn lexical_fallback_direct(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    reason: &'static str,
) -> Result<SearchResponse, ApplicationError> {
    let project = snapshot.map_or(req.project_root.as_str(), |snap| {
        snap.session.scope.project_root.as_str()
    });
    let (catalog_rev, pull_visible) = match snapshot {
        Some(snap) => (
            snap.catalog_revision,
            deps.store
                .list_session_skills_at_revision(&snap.session, snap.catalog_revision)?,
        ),
        None => deps.store.list_pull_skills_with_revision(project)?,
    };
    run_lexical_pull(deps, snapshot, req, catalog_rev, pull_visible, reason)
}

pub(super) fn lexical_fallback(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    catalog_rev: u64,
    reason: &'static str,
) -> Result<SearchResponse, ApplicationError> {
    let project = snapshot.map_or(req.project_root.as_str(), |snap| {
        snap.session.scope.project_root.as_str()
    });
    let pull_visible = match snapshot {
        Some(snap) => deps
            .store
            .list_session_skills_at_revision(&snap.session, catalog_rev)?,
        None => deps
            .store
            .list_pull_skills_at_revision(project, catalog_rev)?,
    };
    run_lexical_pull(deps, snapshot, req, catalog_rev, pull_visible, reason)
}

fn run_lexical_pull(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    catalog_rev: u64,
    pull_visible: Vec<RetrievalSkill>,
    reason: &'static str,
) -> Result<SearchResponse, ApplicationError> {
    let project = snapshot.map_or(req.project_root.as_str(), |snap| {
        snap.session.scope.project_root.as_str()
    });
    let eligible = filter_pull_eligible(snapshot, req, pull_visible);
    let scored = score_lexical_candidates_at_revision(
        deps.store,
        project,
        &req.query,
        &eligible,
        catalog_rev,
        true,
    )?;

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
    let payloads = crate::scoring::key_builder::hydrate_selection(
        deps.store,
        project,
        catalog_rev,
        eligible,
        &selected,
    )?;
    let results = payloads
        .iter()
        .zip(selected)
        .map(|(rec, item)| hit_from_record(rec, item.lex_score_bps, Tier::None, snapshot))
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

fn map_skipped_search_error(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    catalog_rev: u64,
    reason: SkipReason,
) -> Result<SearchResponse, ApplicationError> {
    match reason {
        SkipReason::Budget => Err(ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: "invocation governor budget denied search".into(),
        }),
        SkipReason::BreakerDenied | SkipReason::RetryAfter => {
            lexical_fallback(deps, snapshot, req, catalog_rev, "breaker_open")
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

pub(super) fn map_search_error(
    deps: &SearchDeps<'_>,
    snapshot: Option<&SessionSnapshot>,
    req: &SearchRequest,
    catalog_rev: u64,
    err: BatchRunError,
) -> Result<SearchResponse, ApplicationError> {
    match err {
        BatchRunError::Skipped(reason) => {
            map_skipped_search_error(deps, snapshot, req, catalog_rev, reason)
        }
        BatchRunError::Transport(detail) => {
            let reason =
                crate::scoring::public_transport_diagnostic(&detail).unwrap_or("transport");
            lexical_fallback(deps, snapshot, req, catalog_rev, reason)
        }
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
