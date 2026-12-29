use super::*;
use skill_issue_application::ports::{
    ChoiceGroupRequest, DoctorProbeRequest, PermitAdmission, ScorerPhaseDriver, ScorerPost,
    SystemOneScorerPort, drive_serial_phase,
};

struct BetweenChoiceAdmissions<'a> {
    base: &'a MockScorer,
    intervene: &'a dyn Fn(),
}

impl SystemOneScorerPort for BetweenChoiceAdmissions<'_> {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        self.base.score_noul_chunk(req)
    }

    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.base.score_choice_group(req)
    }

    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome {
        self.base.probe_endpoint(req)
    }

    fn drive_phase(&self, driver: &mut dyn ScorerPhaseDriver, parallelism: usize) {
        let first = driver.next_post();
        let second = first
            .as_ref()
            .filter(|post| matches!(post, ScorerPost::Choice(_)))
            .and_then(|_| {
                (self.intervene)();
                driver.next_post()
            });
        first
            .into_iter()
            .chain(second)
            .for_each(|post| driver.observe(post.permit_id(), post.dispatch(self)));
        drive_serial_phase(self, driver, parallelism);
    }
}

fn with_first_reply(id: &str, reply: ScorerWireOutcome) -> Result<PushHarness, String> {
    let h = PushHarness::with_records(id, 1_000, make_many_records(31))?;
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    h.scorer.set_choice(0, (0..15).collect(), reply);
    Ok(h)
}

fn send_with_intervention(
    h: &PushHarness,
    cfg: &dyn ConfigPort,
    intervene: &dyn Fn(),
) -> PushOutcome {
    let scorer = BetweenChoiceAdmissions {
        base: &h.scorer,
        intervene,
    };
    handle_user_prompt(
        &PushDeps {
            store: &h.store,
            cache: &h.cache,
            scorer: &scorer,
            config: cfg,
            clock: &h.clock,
        },
        &prompt_req(h.sref.clone(), "p1", "skill description", 1_000),
    )
}

fn open_on_admission(h: &PushHarness, endpoint: &SystemOneEndpointConfig, origin: TripOrigin) {
    h.store.admission_breaker_override.borrow_mut().insert(
        endpoint.canonical_identity().into(),
        BreakerState {
            mode: BreakerMode::Open,
            epoch: 1,
            trip_origin: Some(origin),
            open_until_ms: 10_000,
            ..BreakerState::closed()
        },
    );
}

#[test]
fn auth_admission_denial_outranks_a_drained_timeout() -> Result<(), String> {
    let h = with_first_reply("auth-timeout", ScorerWireOutcome::Timeout)?;
    let endpoint = h.endpoint()?;
    let intervene = || open_on_admission(&h, &endpoint, TripOrigin::Auth);

    let outcome = send_with_intervention(&h, &h.cfg, &intervene);

    assert_degraded(&h, outcome, "auth", "auth-origin breaker denial");
    Ok(())
}

#[test]
fn privacy_revocation_outranks_a_drained_unsupported_reply() -> Result<(), String> {
    let h = with_first_reply(
        "preflight-unsupported",
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "unsupported choice".into(),
        },
    )?;
    let revoked = Cell::new(false);
    let policy = LivePolicy {
        base: &h.cfg,
        revoked: &revoked,
    };
    let intervene = || revoked.set(true);

    let outcome = send_with_intervention(&h, &policy, &intervene);

    assert_eq!(outcome, PushOutcome::Skipped(SkipReason::PreflightDenied));
    assert_eq!(h.scorer.total_posts(), 2);
    Ok(())
}

#[test]
fn nonhalting_server_reply_does_not_hide_admission_denial() -> Result<(), String> {
    let h = with_first_reply(
        "breaker-server",
        ScorerWireOutcome::Http5xx {
            status: 503,
            detail: "busy".into(),
        },
    )?;
    let endpoint = h.endpoint()?;
    let intervene = || open_on_admission(&h, &endpoint, TripOrigin::Transport);

    let outcome = send_with_intervention(&h, &h.cfg, &intervene);

    assert_eq!(outcome, PushOutcome::Skipped(SkipReason::BreakerDenied));
    assert_eq!(h.scorer.total_posts(), 2);
    Ok(())
}

#[test]
fn drained_timeout_outranks_a_budget_denial() -> Result<(), String> {
    let h = with_first_reply("timeout-budget", ScorerWireOutcome::Timeout)?;
    let intervene = || {
        *h.store.deny_admit.borrow_mut() = Some(PermitAdmission::Denied(SkipReason::Budget));
    };

    let outcome = send_with_intervention(&h, &h.cfg, &intervene);

    assert_degraded(&h, outcome, "transport", "scorer timeout");
    Ok(())
}

#[test]
fn drained_timeout_does_not_hide_a_store_failure() -> Result<(), String> {
    let h = with_first_reply("timeout-store", ScorerWireOutcome::Timeout)?;
    let intervene = || {
        *h.store.fail_admit.borrow_mut() =
            Some(ApplicationError::StoreUnavailable("write failed".into()));
    };

    let outcome = send_with_intervention(&h, &h.cfg, &intervene);

    assert_degraded(
        &h,
        outcome,
        "store_unavailable",
        "store unavailable: write failed",
    );
    Ok(())
}

#[test]
fn equal_rank_auth_reply_does_not_hide_the_live_auth_admission_denial() -> Result<(), String> {
    let h = with_first_reply(
        "auth-auth",
        ScorerWireOutcome::AuthError {
            status: 401,
            detail: "in-flight auth denial".into(),
        },
    )?;
    let endpoint = h.endpoint()?;
    let intervene = || open_on_admission(&h, &endpoint, TripOrigin::Auth);

    let outcome = send_with_intervention(&h, &h.cfg, &intervene);

    assert_degraded(&h, outcome, "auth", "auth-origin breaker denial");
    Ok(())
}

fn assert_degraded(h: &PushHarness, outcome: PushOutcome, reason: &'static str, detail: &str) {
    assert_eq!(
        outcome,
        PushOutcome::Degraded {
            reason,
            detail: detail.into()
        }
    );
    assert_eq!(h.scorer.total_posts(), 2);
}
