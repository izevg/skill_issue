//! Lexical fallback and error mapping for pull-mode search.

use std::collections::BTreeMap;

use skill_issue_domain::activation::Tier;
use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::retrieval::{ShortlistOutcome, Stage1Mode, select_shortlist};

use super::{SearchDeps, SearchRequest, SearchResponse, hit_from_record};
use crate::ApplicationError;
use crate::ports::{IndexedSkillRecord, SessionSnapshot};
use crate::scoring::{BatchRunError, score_lexical_candidates};

pub(super) fn lexical_fallback(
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
            Some(hit_from_record(
                rec,
                item.lex_score_bps,
                Tier::None,
                snapshot,
            ))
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

pub(super) fn map_search_error(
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
        BatchRunError::Transport(detail) => {
            let reason =
                crate::scoring::public_transport_diagnostic(&detail).unwrap_or("transport");
            lexical_fallback(deps, snapshot, req, eligible, reason)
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
