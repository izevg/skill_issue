//! Active endpoint authorization shared by cache reads and physical POST admission.

use skill_issue_domain::breaker::{BreakerState, TripOrigin, allow_request};
use skill_issue_domain::governor::SkipReason;

use super::{BatchRequest, BatchRunError, ScoringDeps};
use crate::ports::BreakerFence;

pub(in crate::scoring) fn authorize_batch(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    owned: Option<&BreakerFence>,
) -> Result<BreakerState, BatchRunError> {
    let deny = BatchRunError::Skipped(SkipReason::PreflightDenied);
    let endpoint = deps
        .config
        .load_endpoint_config()
        .map_err(|_| deny.clone())?;
    let live = deps
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())
        .map_err(|_| deny.clone())?;
    if endpoint != *req.endpoint || live != *req.privacy || !payload_allowed(req) {
        return Err(deny);
    }
    let now = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    load_checked_breaker(deps, endpoint.canonical_identity(), now, owned)
}

fn payload_allowed(req: &BatchRequest<'_>) -> bool {
    let privacy = req.privacy;
    privacy.allow_current_request
        && privacy.allow_catalog_metadata
        && !req.rendered_state.is_empty()
        && req.rendered_state.authorized_by(privacy)
        && !has_residual_material(req)
}

fn has_residual_material(req: &BatchRequest<'_>) -> bool {
    let mut secrets: Vec<_> = req
        .privacy
        .extra_secrets
        .iter()
        .map(String::as_str)
        .collect();
    secrets.extend(
        req.endpoint
            .api_key()
            .map(crate::ports::SecretApiKey::expose),
    );
    let denied = |text: &str| {
        let normalized = text
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n");
        text.contains("PRIVATE KEY")
            || skill_issue_domain::retrieval::redact_secrets(text, &secrets) != normalized
    };
    denied(req.rendered_state)
        || denied(req.endpoint.model_pin())
        || req
            .candidates
            .iter()
            .any(|c| denied(&c.name) || denied(&c.description))
}

pub(super) fn load_checked_breaker(
    deps: &ScoringDeps<'_>,
    endpoint_key: &str,
    now_i64: i64,
    owned: Option<&BreakerFence>,
) -> Result<BreakerState, BatchRunError> {
    let breaker = deps
        .store
        .load_breaker(endpoint_key)
        .map_err(BatchRunError::StoreError)?;
    if breaker.trip_origin == Some(TripOrigin::Auth)
        && !allow_request(&breaker, now_i64)
        && !owned
            .is_some_and(|fence| fence.owner.is_some() && BreakerFence::capture(&breaker) == *fence)
    {
        return Err(BatchRunError::AuthFailed(
            "auth-origin breaker denial".into(),
        ));
    }
    Ok(breaker)
}
