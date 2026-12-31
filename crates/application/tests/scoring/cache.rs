use skill_issue_application::ports::{DebounceMark, RuntimeTelemetry, ScorerCachePort};
use skill_issue_application::scoring::{
    BatchRunError, KeyBuildParams, PreflightOutcome, build_mode_key, preflight_and_check_cache,
    run_scored_batch,
};
use skill_issue_domain::governor::{CacheBatch, CachedObservation, InvocationProfile, SkipReason};

use super::*;

pub(super) fn key(fixture: &BatchFixture) -> skill_issue_domain::governor::AbstractCacheKey {
    build_mode_key(&KeyBuildParams {
        endpoint_key: fixture.endpoint.canonical_identity(),
        model_pin: fixture.endpoint.model_pin(),
        policy_revision: fixture.config.privacy.policy_revision,
        scope_digest: &fixture.scope,
        catalog_fingerprint: "rev:1",
        mode: "noul",
        rendered_state: &fixture.state,
        candidates: &fixture.candidates,
    })
}

fn observation() -> CachedObservation {
    CachedObservation {
        handle: 0,
        score_bps: 8_200,
        group_id: 0,
        none_bps: None,
    }
}

macro_rules! cache_miss {
    ($test:ident, $ttl:literal, $observations:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let fixture = BatchFixture::new()?;
            fixture.cache.entries.borrow_mut().push(CacheBatch {
                key: key(&fixture),
                created_ms: 1_000,
                ttl_ms: $ttl,
                observations: $observations,
            });

            // Act
            let outcome = preflight_and_check_cache(&fixture.deps(), &fixture.request());

            // Assert
            assert!(matches!(outcome, Ok(PreflightOutcome::Ready { .. })));
            Ok(())
        }
    };
}

cache_miss!(rejects_expired_complete_batch, 1_000, vec![observation()]);
cache_miss!(rejects_fresh_batch_with_missing_observations, 1_001, vec![]);

#[test]
fn live_batch_with_zero_ttl_does_not_access_cache() -> Result<(), String> {
    // Arrange
    let mut fixture = BatchFixture::new()?;
    fixture.config.global.invocation.cache_ttl_ms = 0;

    // Act
    let outcome = run_scored_batch(&fixture.deps(), &fixture.request())
        .map_err(|error| format!("{error:?}"))?;
    let telemetry = fixture.store.telemetry.borrow();

    // Assert
    assert!(outcome.complete_coverage);
    assert!(!outcome.cache_write_degraded);
    assert_eq!(*fixture.cache.get_calls.borrow(), 0);
    assert_eq!(*fixture.cache.put_calls.borrow(), 0);
    assert_eq!(
        *telemetry,
        [(
            Some(fixture.session.clone()),
            RuntimeTelemetry::ScorerCall {
                latency_ms: 0,
                tokens_est: 73,
            }
        )]
    );
    Ok(())
}

#[test]
fn live_batch_reports_cache_lookup_and_persists_valid_scores() -> Result<(), String> {
    // Arrange
    let fixture = BatchFixture::new()?;

    // Act
    let output = run_scored_batch(&fixture.deps(), &fixture.request())
        .map_err(|error| format!("{error:?}"))?;
    let telemetry = fixture.store.telemetry.borrow();
    let writes = fixture.cache.writes.borrow();
    let completions = fixture.store.finalized.borrow();

    // Assert
    assert_eq!(
        telemetry.first(),
        Some(&(
            Some(fixture.session.clone()),
            RuntimeTelemetry::CacheLookup { hit: false }
        ))
    );
    assert_eq!(output.posts_sent, 1);
    assert_eq!(
        completions[0].permit.as_ref().map(|permit| permit.id),
        Some(1)
    );
    assert!(!output.partial_batch);
    assert!(!output.cache_write_degraded);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].observations, output.observations);
    Ok(())
}

macro_rules! debounce {
    ($test:ident, $profile:ident, $window:literal, $admitted:literal, $suppressed:literal, $read:literal) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let mut fixture = BatchFixture::new()?;
            fixture.config.global.invocation.profile = InvocationProfile::$profile;
            fixture.config.global.invocation.debounce_ms = $window;
            let batch_digest = fixture.cache.batch_key_digest(&key(&fixture));
            fixture.store.debounce.set(
                fixture.session.clone(),
                Ok(Some(DebounceMark {
                    generation: fixture.session.generation,
                    batch_digest,
                    admitted_ms: $admitted,
                })),
            );
            let request = BatchRequest {
                debounce_session: Some(&fixture.session),
                ..fixture.request()
            };

            // Act
            let result = preflight_and_check_cache(&fixture.deps(), &request);
            let debounce_reads = fixture.store.debounce_calls.borrow().len();

            // Assert
            assert_eq!(
                result == Err(BatchRunError::Skipped(SkipReason::Debounced)),
                $suppressed
            );
            assert_eq!(
                matches!(result, Ok(PreflightOutcome::Ready { .. })),
                !$suppressed
            );
            assert_eq!(debounce_reads, $read);
            Ok(())
        }
    };
}

debounce!(
    matching_recent_admission_suppresses_batch,
    Adaptive,
    500,
    1_501,
    true,
    1
);
debounce!(
    admits_batch_at_exact_end_of_debounce_window,
    Adaptive,
    500,
    1_500,
    false,
    1
);
debounce!(
    zero_debounce_does_not_read_marks,
    Adaptive,
    0,
    2_000,
    false,
    0
);
debounce!(
    every_turn_profile_does_not_read_debounce_marks,
    EveryTurn,
    500,
    1_600,
    false,
    0
);
