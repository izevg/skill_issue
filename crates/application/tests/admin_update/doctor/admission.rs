use super::*;
use crate::fixtures::{MODEL_PIN, nonzero};
use skill_issue_application::ports::{FenceResult, PermitAdmission};
use skill_issue_domain::governor::{PostLimit, SkipReason};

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
    use skill_issue_application::ports::ClaimedProbe;
    use skill_issue_domain::breaker::ProbeLease;

    let mut h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 8_000))?;
    h.cfg.global.breaker.probe_lease_ms = 75;
    let endpoint = h.cfg.endpoint.clone().map_err(|error| error.to_string())?;
    let open = BreakerState {
        mode: BreakerMode::Open,
        open_until_ms: 900,
        trip_origin: Some(TripOrigin::Transport),
        ..BreakerState::closed()
    };
    h.store
        .breakers
        .set(endpoint.canonical_identity().into(), open.clone());
    h.store.permit(FIRST, doctor("lease"), 1, 1, 1_000);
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

    let report = h
        .run("lease", false, None)
        .map_err(|error| error.to_string())?;

    let calls = h.scorer.probe_calls.borrow();
    assert_eq!(report.posts_sent, 1);
    assert_eq!(calls[0].deadline_ms, 1_075);
    assert_eq!(calls[0].fence.lease_until_ms, Some(1_075));
    assert_eq!(
        h.store.finalized.borrow()[0].permit.as_ref(),
        Some(&calls[0].permit)
    );
    Ok(())
}
