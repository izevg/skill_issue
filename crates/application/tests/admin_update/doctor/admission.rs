use super::*;
use crate::fixtures::{MODEL_PIN, nonzero};
use skill_issue_application::ports::{
    ClaimedProbe, ConfigPort, EndpointPrivacyPolicy, FenceResult, GlobalConfig, PermitAdmission,
};
use skill_issue_domain::breaker::{CompletionOutcome, ProbeLease};
use skill_issue_domain::governor::{PostLimit, ProjectInvocationOverride, SkipReason};

#[test]
fn endpoint_switch_refreshes_minute_room_and_preserves_doctor_operation_cap() -> Result<(), String>
{
    // Arrange
    let mut h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 8_000))?;
    h.cfg.global.invocation.max_posts_per_minute = PostLimit::AtMost(nonzero(1));
    h.store.permit(FIRST, doctor("original"), 1, 1, 1_000);
    h.store.admissions.set(
        (SECOND.into(), doctor("original"), 1),
        Ok(PermitAdmission::Denied(SkipReason::Budget)),
    );
    h.store.breakers.set(SECOND.into(), BreakerState::closed());
    h.store.permit(SECOND, doctor("fresh"), 1, 2, 1_000);
    // Act
    let first = h.run("original", false, None).map_err(|e| e.to_string())?;
    h.cfg.endpoint =
        SystemOneEndpointConfig::validate_new("https://second.example", MODEL_PIN, None);
    let repeated = h.run("original", false, None).map_err(|e| e.to_string())?;
    let fresh = h.run("fresh", false, None).map_err(|e| e.to_string())?;
    let attempted = h
        .store
        .admit_calls
        .borrow()
        .iter()
        .map(|r| {
            (
                r.endpoint_key.clone(),
                r.grant.scope.clone(),
                r.required_posts,
            )
        })
        .collect::<Vec<_>>();
    let charged = h
        .scorer
        .probe_calls
        .borrow()
        .iter()
        .map(|r| {
            (
                r.endpoint.canonical_identity().to_owned(),
                r.permit.scope.clone(),
                r.permit.id,
                r.permit.consumed,
            )
        })
        .collect::<Vec<_>>();
    // Assert
    assert_eq!(
        attempted,
        [
            (FIRST.into(), doctor("original"), 1),
            (SECOND.into(), doctor("original"), 1),
            (SECOND.into(), doctor("fresh"), 1)
        ]
    );
    assert_eq!(
        charged,
        [
            (FIRST.into(), doctor("original"), 1, true),
            (SECOND.into(), doctor("fresh"), 2, true)
        ]
    );
    assert_eq!(
        [first.posts_sent, repeated.posts_sent, fresh.posts_sent],
        [1, 0, 1]
    );
    assert!(matches!(
        repeated.probe_status,
        ProbeStatus::Degraded {
            reason: "invocation_budget",
            ..
        }
    ));
    Ok(())
}

#[test]
fn doctor_half_open_request_carries_lease_and_consumed_permit() -> Result<(), String> {
    // Arrange
    let mut h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 8_000))?;
    h.cfg.global.breaker.probe_lease_ms = 75;
    claim_half_open(&h);
    h.store.permit(FIRST, doctor("lease"), 1, 1, 1_000);

    // Act
    let report = h
        .run("lease", false, None)
        .map_err(|error| error.to_string())?;

    // Assert
    let calls = h.scorer.probe_calls.borrow();
    let finalized = h.store.finalized.borrow();
    assert_eq!(report.posts_sent, 1);
    assert_eq!(calls[0].deadline_ms, 1_075);
    assert_eq!(calls[0].fence.lease_until_ms, Some(1_075));
    assert_eq!(finalized.len(), 1);
    assert_eq!(finalized[0].permit.as_ref(), Some(&calls[0].permit));
    Ok(())
}

fn claim_half_open(h: &DoctorHarness) {
    let open = BreakerState {
        mode: BreakerMode::Open,
        open_until_ms: 900,
        trip_origin: Some(TripOrigin::Transport),
        ..BreakerState::closed()
    };
    h.store.breakers.set(FIRST.into(), open.clone());
    h.store.completions.set(
        (FIRST.into(), 1),
        FenceResult::Accepted(BreakerState::closed()),
    );
    h.store.probe_replies.set(
        (FIRST.into(), 1_000),
        Some(ClaimedProbe {
            epoch: 1,
            breaker: BreakerState {
                mode: BreakerMode::HalfOpen(ProbeLease {
                    owner: "probe-lease".into(),
                    epoch: 1,
                    lease_until_ms: 1_075,
                }),
                epoch: 1,
                ..open
            },
            owner: "probe-lease".into(),
        }),
    );
}

struct ReloadedEndpoint<'a> {
    config: &'a StaticConfig,
    store: &'a MemoryStore,
    replacement: SystemOneEndpointConfig,
}

impl ConfigPort for ReloadedEndpoint<'_> {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        self.config.load_global_config()
    }

    fn load_project_override(
        &self,
        root: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        self.config.load_project_override(root)
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        // Simulate a configuration reload at the lease-acquisition boundary.
        let endpoints = [
            &self.replacement,
            self.config.endpoint.as_ref().map_err(Clone::clone)?,
        ];
        Ok(endpoints[usize::from(self.store.claim_probe_calls.borrow().is_empty())].clone())
    }

    fn load_endpoint_privacy(&self, key: &str) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        self.config.load_endpoint_privacy(key)
    }
}

#[test]
fn endpoint_reload_after_claim_refuses_dispatch_and_releases_probe_lease() -> Result<(), String> {
    // Arrange
    let h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 8_000))?;
    claim_half_open(&h);
    h.store.permit(FIRST, doctor("changed"), 1, 1, 1_000);
    let cfg = ReloadedEndpoint {
        config: &h.cfg,
        store: &h.store,
        replacement: SystemOneEndpointConfig::validate_new(
            "https://second.example",
            MODEL_PIN,
            None,
        )
        .map_err(|error| error.to_string())?,
    };
    let deps = DoctorDeps {
        config: &cfg,
        ..h.deps()
    };
    let req = DoctorRequest {
        project_root: PROJECT_ROOT.into(),
        operation_id: "changed".into(),
        strict: false,
        probe_scorer: true,
        probe_mode: None,
    };

    // Act
    let outcome = run_doctor(&deps, &req);

    // Assert
    assert!(matches!(
        outcome,
        Err(ApplicationError::PrivacyPolicyBlocked(_))
    ));
    assert!(h.store.admit_calls.borrow().is_empty());
    assert_eq!(h.scorer.total_posts(), 0);
    let finalized = h.store.finalized.borrow();
    assert_eq!(finalized.len(), 1);
    assert_eq!(finalized[0].outcome, CompletionOutcome::LocalPolicyDenied);
    assert_eq!(finalized[0].fence.owner.as_deref(), Some("probe-lease"));
    assert_eq!(finalized[0].permit, None);
    Ok(())
}
