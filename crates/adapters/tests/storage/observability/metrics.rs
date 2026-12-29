use rusqlite::Connection;
use serde_json::json;
use skill_issue_adapters::sqlite_store::LatencyPercentiles;
use skill_issue_application::ports::{
    FenceResult, PromptReservationOutcome, ReservePromptRequest, RuntimeTelemetry,
    SkippedTurnCommit, StateStorePort,
};
use skill_issue_domain::governor::SkipReason;

use crate::{TestResult, database, session, start};

fn observations() -> [RuntimeTelemetry; 11] {
    use RuntimeTelemetry::*;
    [
        CacheLookup { hit: true },
        CacheLookup { hit: false },
        ScorerCall {
            latency_ms: 12,
            tokens_est: 5,
        },
        ScorerCall {
            latency_ms: 48,
            tokens_est: 10,
        },
        OperationLatency { latency_ms: 25 },
        OperationLatency { latency_ms: 91 },
        Abstention { abstained: true },
        Abstention { abstained: false },
        StaticBaseline { tokens_est: 100 },
        Recommendation { tokens_est: 11 },
        LoadedSkill { tokens_est: 28 },
    ]
}

#[test]
fn populated_window_uses_observed_telemetry_and_persisted_verdict_latency() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let prompt = ReservePromptRequest {
        session: target.clone(),
        prompt_id: "metrics-prompt".into(),
        host_turn_id: None,
        owner_token: "metrics-owner".into(),
        request_digest: "metrics-digest".into(),
        event_ts_ms: 3_610_010,
        substantive: true,
        reset_pending: false,
    };
    let skip = SkippedTurnCommit {
        session: target.clone(),
        prompt_id: prompt.prompt_id.clone(),
        turn_seq: 1,
        owner_token: None,
        event_ts_ms: prompt.event_ts_ms,
        reason: SkipReason::Empty,
        invalidate_anchor: false,
        reset_pending: false,
    };
    store.record_telemetry(None, RuntimeTelemetry::OperationLatency { latency_ms: 500 })?;
    clock.set(3_610_020);

    // Act
    store.reserve_and_claim_prompt(&prompt)?;
    let duplicate = store.reserve_and_claim_prompt(&prompt)?;
    let skipped = store.commit_skipped_turn(&skip)?;
    observations()
        .into_iter()
        .try_for_each(|sample| store.record_telemetry(Some(&target), sample))?;
    let metrics = store.ui_metrics(1)?;
    let health = store.ui_scorer_latency(1)?;
    let latency: f64 = Connection::open(store.path())?.query_row(
        "SELECT latency_ms FROM verdict_ledger",
        [],
        |row| row.get(0),
    )?;

    // Assert
    assert!(matches!(duplicate, PromptReservationOutcome::Duplicate));
    assert_eq!(skipped, FenceResult::Accepted(()));
    assert_eq!(latency, 10.0);
    assert_eq!(
        health,
        LatencyPercentiles {
            p50_ms: Some(12.0),
            p95_ms: Some(48.0)
        }
    );
    assert_eq!(
        metrics,
        json!({
            "window_hours": 1, "cache_hit_rate": 0.5, "duplicate_suppressions": 1,
            "scorer_calls": 2, "abstention_rate": 0.5,
            "latency_p50_ms": 25.0, "latency_p95_ms": 91.0,
            "static_baseline_est": 100, "runtime_recommendations_est": 11,
            "loaded_skills_est": 28, "scorer_tokens_est": 15, "net_tokens_saved_est": 46,
        })
    );
    Ok(())
}

#[test]
fn empty_window_keeps_unsampled_rates_costs_and_latencies_absent() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;

    // Act
    let metrics = store.ui_metrics(24)?;
    let health = store.ui_scorer_latency(24)?;

    // Assert
    assert_eq!(
        health,
        LatencyPercentiles {
            p50_ms: None,
            p95_ms: None
        }
    );
    assert_eq!(
        metrics,
        json!({
            "window_hours": 24, "cache_hit_rate": null, "duplicate_suppressions": 0,
            "scorer_calls": 0, "abstention_rate": null,
            "latency_p50_ms": null, "latency_p95_ms": null,
            "static_baseline_est": null, "runtime_recommendations_est": null,
            "loaded_skills_est": null, "scorer_tokens_est": null, "net_tokens_saved_est": null,
        })
    );
    Ok(())
}
