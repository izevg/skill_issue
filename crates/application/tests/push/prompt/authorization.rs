use super::*;

use std::cell::Cell;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{ConfigPort, GlobalConfig, NoulChunkRequest};
use skill_issue_domain::governor::ProjectInvocationOverride;

use crate::fixtures::mock_scorer::NoulCallback;

mod privacy;
mod races;

struct LivePolicy<'a> {
    base: &'a StaticConfig,
    revoked: &'a Cell<bool>,
}

impl ConfigPort for LivePolicy<'_> {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        self.base.load_global_config()
    }

    fn load_project_override(
        &self,
        root: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        self.base.load_project_override(root)
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        self.base.load_endpoint_config()
    }

    fn load_endpoint_privacy(&self, key: &str) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        Ok(EndpointPrivacyPolicy {
            allow_catalog_metadata: !self.revoked.get(),
            ..self.base.load_endpoint_privacy(key)?
        })
    }
}

#[test]
fn audit_choice_cache_requires_fresh_policy_check() -> Result<(), String> {
    let h = PushHarness::new("choice-policy", 1_000)?;
    let revoked = Cell::new(false);
    let config = LivePolicy {
        base: &h.cfg,
        revoked: &revoked,
    };
    let scorer = NoulCallback {
        scorer: &h.scorer,
        before_reply: &|_| revoked.set(true),
    };
    let ep = h.endpoint()?;
    let records = vec![make_skill_record("sql-opt", "SQL tuning")];
    let candidates =
        redact_and_build_candidates(&records, &h.cfg.privacy).map_err(|e| e.to_string())?;
    let state = pack_approved_state(
        "Tune query",
        None,
        &[],
        0,
        &h.cfg.privacy,
        h.cfg.global.state_max_chars,
    )
    .map_err(|e| format!("{e:?}"))?;
    let key = build_mode_key(&KeyBuildParams {
        endpoint_key: ep.canonical_identity(),
        model_pin: ep.model_pin(),
        policy_revision: h.cfg.privacy.policy_revision,
        scope_digest: &scope_digest_for_bound(&h.sref),
        catalog_fingerprint: "rev:1",
        mode: "choice",
        rendered_state: &state,
        candidates: &candidates,
    });
    h.cache.entries.borrow_mut().push(CacheBatch {
        key,
        created_ms: 1_000,
        ttl_ms: 300_000,
        observations: vec![CachedObservation {
            handle: 0,
            score_bps: 9_000,
            group_id: 0,
            none_bps: Some(1_000),
        }],
    });
    h.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    let deps = PushDeps {
        store: &h.store,
        cache: &h.cache,
        scorer: &scorer,
        config: &config,
        clock: &h.clock,
    };

    let outcome = handle_user_prompt(&deps, &prompt_req(h.sref, "p1", "Tune query", 1_000));

    assert_eq!(outcome, PushOutcome::Skipped(SkipReason::PreflightDenied));
    assert_eq!(*h.cache.get_calls.borrow(), 1);
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

fn seed_expired_breaker(h: &PushHarness, key: &str) {
    h.store.breakers.borrow_mut().insert(
        key.into(),
        BreakerState {
            mode: BreakerMode::Open,
            open_until_ms: 900,
            trip_origin: Some(TripOrigin::Transport),
            ..BreakerState::closed()
        },
    );
}

#[test]
fn half_open_dispatch_clamps_deadline_and_takeover_discards_completion() -> Result<(), String> {
    use skill_issue_application::ports::{ClaimProbeRequest, StateStorePort};

    let mut h = PushHarness::new("probe-takeover", 1_000)?;
    h.cfg.global.breaker.probe_lease_ms = 100;
    let endpoint = h.endpoint()?;
    let key = endpoint.canonical_identity();
    seed_expired_breaker(&h, key);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 7_500));
    let takeover = Cell::new(Ok(None));
    let before_reply = |_: &NoulChunkRequest| {
        h.clock.set(1_101);
        takeover.set(
            h.store
                .claim_breaker_probe(&ClaimProbeRequest {
                    endpoint_key: key.into(),
                    params: h.cfg.global.breaker,
                    owner: "second-owner".into(),
                    now_ms: 1_101,
                })
                .map(|claimed| claimed.map(|probe| probe.epoch)),
        );
    };
    let scorer = NoulCallback {
        scorer: &h.scorer,
        before_reply: &before_reply,
    };
    let deps = PushDeps {
        store: &h.store,
        cache: &h.cache,
        scorer: &scorer,
        config: &h.cfg,
        clock: &h.clock,
    };

    let outcome = handle_user_prompt(
        &deps,
        &prompt_req(h.sref.clone(), "p1", "Tune query", 1_000),
    );

    assert!(matches!(
        outcome,
        PushOutcome::Degraded {
            reason: "stale_fence",
            ..
        }
    ));
    let call = &h.scorer.noul_calls.borrow()[0];
    assert_eq!(call.deadline_ms, 1_100);
    assert_eq!(call.fence.lease_until_ms, Some(1_100));
    assert_eq!(takeover.into_inner(), Ok(Some(2)));
    assert_eq!(*h.cache.put_calls.borrow(), 0);
    Ok(())
}

#[test]
fn stale_closed_epoch_refuses_dispatch() -> Result<(), String> {
    let h = PushHarness::new("closed-epoch", 1_000)?;
    let endpoint = h.endpoint()?;
    h.store.admission_breaker_override.borrow_mut().insert(
        endpoint.canonical_identity().into(),
        BreakerState {
            epoch: 2,
            ..BreakerState::closed()
        },
    );

    let outcome = h.send("p1", "Tune query", 1_000);

    assert!(matches!(
        outcome,
        PushOutcome::Degraded {
            reason: "stale_fence",
            ..
        }
    ));
    assert_eq!(h.scorer.total_posts(), 0);
    assert_eq!(*h.cache.put_calls.borrow(), 0);
    Ok(())
}

#[test]
fn half_open_admission_store_error_releases_the_owned_lease() -> Result<(), String> {
    let h = PushHarness::new("probe-debit-failure", 1_000)?;
    let endpoint = h.endpoint()?;
    let key = endpoint.canonical_identity();
    seed_expired_breaker(&h, key);
    *h.store.fail_admit.borrow_mut() =
        Some(ApplicationError::StoreUnavailable("debit failed".into()));

    let outcome = h.send("p1", "Tune query", 1_000);

    assert!(matches!(
        outcome,
        PushOutcome::Degraded {
            reason: "store_unavailable",
            ..
        }
    ));
    assert_eq!(h.store.breakers.borrow()[key].mode, BreakerMode::Open);
    assert_eq!(h.store.breakers.borrow()[key].epoch, 2);
    assert_eq!(h.scorer.total_posts(), 0);
    assert_eq!(*h.cache.put_calls.borrow(), 0);
    assert!(h.store.inflight_owners.borrow().is_empty());
    Ok(())
}
