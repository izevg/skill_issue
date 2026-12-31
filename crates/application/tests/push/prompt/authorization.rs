use super::*;

use std::cell::Cell;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{ConfigPort, GlobalConfig};
use skill_issue_domain::governor::ProjectInvocationOverride;

use crate::fixtures::mock_scorer::NoulCallback;

mod privacy;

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
fn config_port_without_root_probe_reports_no_global_root() -> Result<(), String> {
    // Arrange
    let config = StaticConfig::valid()?;
    let revoked = Cell::new(false);
    let runtime = LivePolicy {
        base: &config,
        revoked: &revoked,
    };

    // Act
    let present = runtime.global_skill_root_present();

    // Assert
    assert_eq!(present, Ok(false));
    Ok(())
}

#[test]
fn audit_choice_cache_requires_fresh_policy_check() -> Result<(), String> {
    let h = PushHarness::new(1_000)?;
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
    let batch = CacheBatch {
        key,
        created_ms: 1_000,
        ttl_ms: 300_000,
        observations: vec![CachedObservation {
            handle: 0,
            score_bps: 9_000,
            group_id: 0,
            none_bps: Some(1_000),
        }],
    };
    h.cache.entries.borrow_mut().push(batch);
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
    h.store.breakers.set(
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
    use skill_issue_application::ports::{ClaimedProbe, FenceResult};
    use skill_issue_domain::breaker::ProbeLease;

    let mut h = PushHarness::new(1_000)?;
    h.cfg.global.breaker.probe_lease_ms = 100;
    let endpoint = h.endpoint()?;
    let key = endpoint.canonical_identity();
    seed_expired_breaker(&h, key);
    let half_open = BreakerState {
        mode: BreakerMode::HalfOpen(ProbeLease {
            owner: "op-1000-0".into(),
            epoch: 1,
            lease_until_ms: 1_100,
        }),
        epoch: 1,
        open_until_ms: 900,
        trip_origin: Some(TripOrigin::Transport),
        ..BreakerState::closed()
    };
    h.store.probe_replies.set(
        (FIRST.into(), 1_000),
        Some(ClaimedProbe {
            epoch: 1,
            breaker: half_open,
            owner: "op-1000-0".into(),
        }),
    );
    h.store
        .completions
        .set((FIRST.into(), 1), FenceResult::StaleFence);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 7_500));

    let outcome = h.send("p1", "Tune query", 1_000);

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
    assert_eq!(*h.cache.put_calls.borrow(), 0);
    Ok(())
}

#[test]
fn stale_closed_epoch_refuses_dispatch() -> Result<(), String> {
    let h = PushHarness::new(1_000)?;
    h.store.admissions.set(
        (FIRST.into(), prompt(&h.sref, 1), 1),
        Ok(skill_issue_application::ports::PermitAdmission::Denied(
            SkipReason::BreakerDenied,
        )),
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
    use skill_issue_application::ports::ClaimedProbe;
    use skill_issue_domain::breaker::{CompletionOutcome, ProbeLease};

    let h = PushHarness::new(1_000)?;
    let endpoint = h.endpoint()?;
    let key = endpoint.canonical_identity();
    seed_expired_breaker(&h, key);
    let half_open = BreakerState {
        mode: BreakerMode::HalfOpen(ProbeLease {
            owner: "op-1000-0".into(),
            epoch: 1,
            lease_until_ms: 11_000,
        }),
        epoch: 1,
        open_until_ms: 900,
        trip_origin: Some(TripOrigin::Transport),
        ..BreakerState::closed()
    };
    h.store.probe_replies.set(
        (FIRST.into(), 1_000),
        Some(ClaimedProbe {
            epoch: 1,
            breaker: half_open,
            owner: "op-1000-0".into(),
        }),
    );
    h.store.completions.set(
        (FIRST.into(), 1),
        skill_issue_application::ports::FenceResult::Accepted(BreakerState::closed()),
    );
    h.store.admissions.set(
        (FIRST.into(), prompt(&h.sref, 1), 1),
        Err(ApplicationError::StoreUnavailable("debit failed".into())),
    );

    let outcome = h.send("p1", "Tune query", 1_000);

    assert!(matches!(
        outcome,
        PushOutcome::Degraded {
            reason: "store_unavailable",
            ..
        }
    ));
    let finalized = h.store.finalized.borrow();
    assert_eq!(finalized.len(), 1);
    assert_eq!(finalized[0].outcome, CompletionOutcome::LocalPolicyDenied);
    assert_eq!(h.scorer.total_posts(), 0);
    assert_eq!(*h.cache.put_calls.borrow(), 0);
    Ok(())
}
