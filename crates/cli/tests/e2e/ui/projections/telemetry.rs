use serde_json::{Value, json};
use skill_issue_adapters::{
    clock::SystemClock,
    sqlite_store::{FeedReplay, SqliteStore, StateEvent, session_primary_key},
};
use skill_issue_application::ports::{
    ClockPort, LifecycleTransition, RuntimeTelemetry, StateStorePort,
};
use skill_issue_domain::session::{HarnessNamespace, SessionRef};

use crate::support::json_response;

use super::super::{Dashboard, Sandbox, TestResult, controls::tracked_session};

#[test]
fn dashboard_projects_real_token_totals_and_latency_percentiles() -> TestResult {
    // Arrange
    use RuntimeTelemetry::*;
    let sandbox = Sandbox::new()?;
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let observations = [
        StaticBaseline { tokens_est: 140 },
        Recommendation { tokens_est: 15 },
        LoadedSkill { tokens_est: 30 },
        ScorerCall {
            latency_ms: 12,
            tokens_est: 8,
        },
        ScorerCall {
            latency_ms: 38,
            tokens_est: 3,
        },
        OperationLatency { latency_ms: 9 },
        OperationLatency { latency_ms: 28 },
        CacheLookup { hit: true },
        CacheLookup { hit: false },
        DuplicateSuppression { count: 2 },
    ];
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let empty = dashboard.get("/api/v1/health")?.json()?;
    observations
        .into_iter()
        .try_for_each(|item| store.record_telemetry(None, item))?;
    let health = dashboard.get("/api/v1/health")?.json()?;
    let metrics = dashboard.get("/api/v1/metrics/summary")?.json()?;
    let snapshot = dashboard.get("/api/v1/snapshot")?.json()?;

    // Assert
    assert_eq!([&empty["p50_ms"], &empty["p95_ms"]], [&Value::Null; 2]);
    assert_eq!(health["p50_ms"], 12.0);
    assert_eq!(health["p95_ms"], 38.0);
    let expected = json!({
        "window_hours":24,"static_baseline_est":140,"runtime_recommendations_est":15,
        "loaded_skills_est":30,"scorer_tokens_est":11,"net_tokens_saved_est":125,
        "cache_hit_rate":0.5,"duplicate_suppressions":2,"scorer_calls":2,
        "p50_ms":9.0,"p95_ms":28.0,"latency_p50_ms":9.0,"latency_p95_ms":28.0,"abstention_rate":null,
    });
    assert_eq!(snapshot["metrics"], expected);
    assert_eq!(metrics.as_object().map(|row| row.len()), Some(16));
    assert!(
        expected
            .as_object()
            .ok_or("Expected metrics object")?
            .iter()
            .all(|(key, value)| metrics[key] == *value)
    );
    Ok(())
}

#[test]
fn dashboard_latency_aliases_match_when_only_scorer_samples_exist() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    store.record_telemetry(
        None,
        RuntimeTelemetry::ScorerCall {
            latency_ms: 12,
            tokens_est: 1,
        },
    )?;
    store.record_telemetry(
        None,
        RuntimeTelemetry::ScorerCall {
            latency_ms: 38,
            tokens_est: 1,
        },
    )?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let health = dashboard.get("/api/v1/health")?.json()?;
    let metrics = dashboard.get("/api/v1/metrics/summary")?.json()?;
    let snapshot = dashboard.get("/api/v1/snapshot")?.json()?;

    // Assert
    assert!(
        [&health, &metrics, &snapshot["metrics"]]
            .into_iter()
            .all(|document| {
                [
                    &document["p50_ms"],
                    &document["latency_p50_ms"],
                    &document["p95_ms"],
                    &document["latency_p95_ms"],
                ] == [&json!(12.0), &json!(12.0), &json!(38.0), &json!(38.0)]
            })
    );
    Ok(())
}

fn session_events(store: &SqliteStore) -> TestResult<Vec<StateEvent>> {
    match store.replay_state_events(Some(0))? {
        FeedReplay::Events(events) => Ok(events),
        FeedReplay::Resync => Err("Expected fixture events in the replay window".into()),
    }
}

fn last_event(events: &[StateEvent], pk: &str) -> TestResult<u64> {
    events
        .iter()
        .rfind(|event| event.session_pk.as_deref() == Some(pk))
        .map(|event| event.created_at_ms)
        .ok_or_else(|| "Missing session event".into())
}

fn session_row<'a>(projection: &'a Value, pk: &str) -> TestResult<&'a Value> {
    projection["sessions"]
        .as_array()
        .ok_or("Session rows")?
        .iter()
        .find(|row| row["session_pk"] == pk)
        .ok_or_else(|| "Missing session row".into())
}

fn fork(store: &SqliteStore, parent: &SessionRef) -> TestResult<SessionRef> {
    let child = SessionRef::try_child(HarnessNamespace::Codex, parent.scope.clone(), "test-child")?;
    store.apply_lifecycle(&LifecycleTransition::Fork {
        parent: parent.clone(),
        child: child.clone(),
        event_ts_ms: i64::try_from(SystemClock.now_ms())?,
    })?;
    Ok(child)
}

#[test]
fn parent_and_child_summaries_agree_across_cli_sessions_and_snapshot() -> TestResult {
    // Arrange
    use RuntimeTelemetry::{LoadedSkill, Recommendation, ScorerCall, StaticBaseline};
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.run(&["index", "refresh"])?;
    let (store, parent) = tracked_session(&sandbox)?;
    let child = fork(&store, &parent)?;
    store.record_telemetry(Some(&parent), StaticBaseline { tokens_est: 90 })?;
    store.record_telemetry(Some(&parent), Recommendation { tokens_est: 20 })?;
    store.record_telemetry(Some(&parent), LoadedSkill { tokens_est: 250 })?;
    store.record_telemetry(
        Some(&parent),
        ScorerCall {
            latency_ms: 14,
            tokens_est: 80,
        },
    )?;
    store.record_telemetry(Some(&child), StaticBaseline { tokens_est: 40 })?;
    let parent_pk = session_primary_key(&parent.key);
    let child_pk = session_primary_key(&child.key);
    let events = session_events(&store)?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let cli = json_response(&sandbox.run(&["session", "status", "--all", "--json"])?)?;
    let snapshot = dashboard.get("/api/v1/snapshot")?.json()?;
    let sessions = dashboard.get("/api/v1/sessions")?.json()?;
    let parent = session_row(&cli, &parent_pk)?;
    let child = session_row(&cli, &child_pk)?;

    // Assert
    assert_eq!(session_row(&sessions, &parent_pk)?, parent);
    assert_eq!(session_row(&sessions, &child_pk)?, child);
    assert_eq!(session_row(&snapshot, &parent_pk)?, parent);
    assert_eq!(session_row(&snapshot, &child_pk)?, child);
    assert_eq!(parent["active_phase"], "loading");
    assert_eq!(child["active_phase"], "idle");
    assert_eq!(child["parent_session_pk"], parent_pk);
    assert_eq!(child["host_session_id"], parent["host_session_id"]);
    assert_eq!(child["child_id_opt"], "test-child");
    assert_eq!(
        parent["counts"],
        json!({
            "recommended":0,"load_requested":1,"delivered":0,"unknown":0,"stale":0,
        })
    );
    assert_eq!(
        child["counts"],
        json!({
            "recommended":0,"load_requested":0,"delivered":0,"unknown":0,"stale":0,
        })
    );
    assert_eq!(parent["static_baseline_est"], 90);
    assert_eq!(child["static_baseline_est"], 40);
    assert_eq!(parent["net_tokens_saved_est"], 70);
    assert_eq!(child["net_tokens_saved_est"], 40);
    assert_eq!(parent["tokens_saved_est"], parent["net_tokens_saved_est"]);
    assert_eq!(parent["last_event_at_ms"], last_event(&events, &parent_pk)?);
    assert_eq!(child["last_event_at_ms"], last_event(&events, &child_pk)?);
    Ok(())
}
