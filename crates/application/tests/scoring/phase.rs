use skill_issue_application::ports::{
    ChoiceGroupRequest, DoctorProbeRequest, NoulChunkRequest, RuntimeTelemetry, ScorerChunkResult,
    ScorerPhaseDriver, ScorerWireOutcome, SystemOneScorerPort, TransportDenial,
};
use skill_issue_application::scoring::{BatchRunError, run_scored_batch};
use skill_issue_domain::breaker::CompletionOutcome;

use super::*;

struct TwoInFlight<'a>(&'a MockScorer);

impl SystemOneScorerPort for TwoInFlight<'_> {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        self.0.score_noul_chunk(req)
    }
    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.0.score_choice_group(req)
    }
    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome {
        self.0.probe_endpoint(req)
    }
    fn drive_phase(&self, driver: &mut dyn ScorerPhaseDriver, parallelism: usize) {
        let window: Vec<_> = std::iter::from_fn(|| driver.next_post())
            .take(parallelism)
            .collect();
        window
            .into_iter()
            .for_each(|post| driver.observe(post.permit_id(), post.dispatch(self)));
    }
}

fn auth() -> ScorerWireOutcome {
    ScorerWireOutcome::AuthError {
        status: 401,
        detail: "invalid key".into(),
    }
}

fn rate_limit() -> ScorerWireOutcome {
    ScorerWireOutcome::Http429 {
        retry_after_raw: Some("120".into()),
    }
}

fn paired(first: ScorerWireOutcome, last: ScorerWireOutcome) -> Result<BatchFixture, String> {
    let mut fixture = BatchFixture::new()?;
    fixture.candidates =
        redact_and_build_candidates(&fixtures::make_many_records(65), &fixture.config.privacy)
            .map_err(|error| error.to_string())?;
    fixture.scorer.set_noul((0..64).collect(), first);
    fixture.scorer.set_noul(vec![64], last);
    fixture
        .store
        .permit(FIRST, bound(&fixture.session, "scoring"), 2, 2, 2_000);
    Ok(fixture)
}

#[test]
fn auth_then_rate_limit_commits_both_permits_in_one_completion() -> Result<(), String> {
    // Arrange
    let fixture = paired(auth(), rate_limit())?;
    let scorer = TwoInFlight(&fixture.scorer);
    let deps = ScoringDeps {
        scorer: &scorer,
        ..fixture.deps()
    };

    // Act
    let outcome = run_scored_batch(&deps, &fixture.request());
    let finalizations = fixture.store.finalized.borrow();

    // Assert
    assert_eq!(
        outcome,
        Err(BatchRunError::AuthFailed("HTTP 401: invalid key".into()))
    );
    assert_eq!(finalizations.len(), 1);
    assert_eq!(
        finalizations[0].outcome,
        CompletionOutcome::Http429 {
            retry_after_ms: Some(120_000)
        }
    );
    assert_eq!(
        finalizations[0].permit.as_ref().map(|permit| permit.id),
        Some(1)
    );
    assert_eq!(
        finalizations[0]
            .paired_auth
            .as_ref()
            .map(|permit| permit.id),
        Some(2)
    );
    Ok(())
}

#[test]
fn rate_limit_then_auth_binds_auth_completion_to_recorded_embargo() -> Result<(), String> {
    // Arrange
    let fixture = paired(rate_limit(), auth())?;
    let scorer = TwoInFlight(&fixture.scorer);
    let deps = ScoringDeps {
        scorer: &scorer,
        ..fixture.deps()
    };

    // Act
    let outcome = run_scored_batch(&deps, &fixture.request());
    let finalizations = fixture.store.finalized.borrow();

    // Assert
    assert_eq!(
        outcome,
        Err(BatchRunError::AuthFailed("HTTP 401: invalid key".into()))
    );
    assert_eq!(finalizations.len(), 2);
    let auth = &finalizations[1];
    assert_eq!(auth.outcome, CompletionOutcome::Auth);
    assert_eq!(auth.permit.as_ref().map(|permit| permit.id), Some(1));
    assert_eq!(auth.after_embargo.as_ref().map(|permit| permit.id), Some(2));
    Ok(())
}

#[test]
fn empty_score_map_is_rejected_as_bad_response() -> Result<(), String> {
    // Arrange
    let fixture = BatchFixture::new()?;
    fixture.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![],
        }),
    );

    // Act
    let outcome = run_scored_batch(&fixture.deps(), &fixture.request());

    // Assert
    assert_eq!(
        outcome,
        Err(BatchRunError::BadResponse("empty usable score map".into()))
    );
    assert_eq!(*fixture.cache.put_calls.borrow(), 0);
    Ok(())
}

#[test]
fn pre_send_denial_does_not_record_a_scorer_call() -> Result<(), String> {
    // Arrange
    let fixture = BatchFixture::new()?;
    fixture.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::TransportPolicyDenied(TransportDenial::BeforeSend(
            "endpoint refused".into(),
        )),
    );

    // Act
    let outcome = run_scored_batch(&fixture.deps(), &fixture.request());
    let observations = fixture.store.telemetry.borrow();

    // Assert
    assert_eq!(
        outcome,
        Err(BatchRunError::TransportPolicyDenied(
            "endpoint refused".into()
        ))
    );
    assert_eq!(
        *observations,
        [(
            Some(fixture.session.clone()),
            RuntimeTelemetry::CacheLookup { hit: false }
        )]
    );
    Ok(())
}

#[test]
fn valid_reply_for_only_one_requested_candidate_is_not_cacheable() -> Result<(), String> {
    // Arrange
    let mut fixture = BatchFixture::new()?;
    let mut second = fixture.candidates[0].clone();
    second.handle = 1;
    second.skill_id = "other-skill".into();
    fixture.candidates.push(second);
    fixture
        .scorer
        .set_noul(vec![0, 1], MockScorer::score_single(0, 8_900));

    // Act
    let result = run_scored_batch(&fixture.deps(), &fixture.request())
        .map_err(|error| format!("{error:?}"))?;

    // Assert
    assert!(result.partial_batch);
    assert!(!result.complete_coverage);
    assert_eq!(*fixture.cache.put_calls.borrow(), 0);
    Ok(())
}
