use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use serde_json::json;
use skill_issue_adapters::{
    clock::SystemClock,
    sqlite_store::{LatencyPercentiles, session_primary_key},
};
use skill_issue_application::ports::{
    ClockPort, LoadStageOutcome, ScoredTurnCommit, StateStorePort,
};
use skill_issue_domain::session::{CommittedTurnDecision, TransitionOutcome};

use crate::{
    CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_mcp_text, full_terminal,
    stage_commit,
};

#[path = "../../support/scored_turn.rs"]
mod scored_turn;

fn observe_transport(observed_bytes: Arc<AtomicU64>) -> TestResult<LoopbackServer> {
    let reply = Arc::new(move |_: usize, body: &str| {
        observed_bytes.store(body.len() as u64, Ordering::SeqCst);
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.95}}}"#)
    });
    LoopbackServer::start(reply)
}

#[test]
fn repeated_mcp_search_records_one_wire_call_and_a_real_cache_hit() -> TestResult {
    // Arrange
    let wire_bytes = Arc::new(AtomicU64::new(0));
    let server = observe_transport(Arc::clone(&wire_bytes))?;
    let env = CompositionEnv::build(
        SystemClock.now_ms(),
        &[("format", "spreadsheet formatting")],
        server.endpoint.clone(),
    )?;
    let query = json!({"query": "formatting", "limit": 1});

    // Act
    let first = decode_mcp_text(&env.mcp_call("search_skills", query.clone(), true)?)?;
    let cached = decode_mcp_text(&env.mcp_call("search_skills", query, true)?)?;
    let posts = server.finish()?;
    let metrics = env.store.ui_metrics(1)?;
    let latency = env.store.ui_scorer_latency(1)?;
    let tokens = wire_bytes.load(Ordering::SeqCst).div_ceil(4);

    // Assert
    assert_eq!(first["method"], "noul");
    assert_eq!(cached["method"], "noul");
    assert_eq!(posts, 1);
    assert_eq!(metrics["scorer_calls"], posts);
    assert_eq!(metrics["cache_hit_rate"], 0.5);
    assert_eq!(metrics["scorer_tokens_est"], tokens);
    assert_eq!(
        latency,
        LatencyPercentiles {
            p50_ms: Some(0.0),
            p95_ms: Some(0.0)
        }
    );
    Ok(())
}

fn persist_turn(
    env: &CompositionEnv,
    commit: &ScoredTurnCommit,
    latency_ms: u64,
) -> TestResult<(CommittedTurnDecision, Option<String>)> {
    let accepted_at = u64::try_from(commit.event_ts_ms)?;
    env.clock.set(accepted_at);
    scored_turn::claim(&env.store, commit)?;
    env.clock.set(accepted_at + latency_ms);
    let decision = scored_turn::accepted(&env.store, commit)?;
    let reason = read_reason(env, "global", "format")?;
    Ok((decision, reason))
}

fn read_reason(env: &CompositionEnv, root: &str, skill: &str) -> TestResult<Option<String>> {
    let snapshot = env.store.read_ui_snapshot()?;
    let pk = session_primary_key(&env.session.key);
    Ok(snapshot
        .skill_metadata
        .get(&pk)
        .and_then(|rows| rows.get(&(root.to_owned(), skill.to_owned())))
        .and_then(|meta| meta.last_reason.clone()))
}

#[test]
fn stored_metrics_aggregate_production_cache_scoring_and_delivery_observations() -> TestResult {
    // Arrange
    let wire_bytes = Arc::new(AtomicU64::new(0));
    let server = observe_transport(Arc::clone(&wire_bytes))?;
    let now = SystemClock.now_ms();
    let at = i64::try_from(now)?;
    let env = CompositionEnv::build(
        now,
        &[("format", "spreadsheet formatting")],
        server.endpoint.clone(),
    )?;
    let row = env
        .store
        .load_skill_record("/project", "format")?
        .ok_or("Missing indexed skill")?;
    let query = json!({"query": "formatting", "limit": 1});
    let turns = [
        (
            scored_turn::request(&env.session, &row, 1, at + 100, true),
            10,
        ),
        (
            scored_turn::request(&env.session, &row, 2, at + 200, true),
            30,
        ),
        (
            scored_turn::request(&env.session, &row, 3, at + 300, false),
            60,
        ),
    ];
    let stage = stage_commit(&env.session, &env.root, &row, 1, at + 370, at + 500);
    let terminal = full_terminal(&env.session, &row, 1, at + 375, at + 380);
    let baseline = 3 * ("format".len() + "spreadsheet formatting".len()).div_ceil(4) as i64;
    let loaded = row.bytes.div_ceil(4) as i64;

    // Act
    let live = decode_mcp_text(&env.mcp_call("search_skills", query.clone(), true)?)?;
    let cached = decode_mcp_text(&env.mcp_call("search_skills", query, true)?)?;
    let [
        (recommended, rec_reason),
        (suppressed, sup_reason),
        (abstained, abs_reason),
    ] = [
        persist_turn(&env, &turns[0].0, turns[0].1)?,
        persist_turn(&env, &turns[1].0, turns[1].1)?,
        persist_turn(&env, &turns[2].0, turns[2].1)?,
    ];
    env.clock.set(now + 370);
    let staged = env.store.stage_load_request(&stage)?;
    let staged_reason = read_reason(&env, "global", "format")?;
    env.clock.set(now + 380);
    let delivered = env.store.apply_load_terminal_report(&terminal)?;
    let delivered_reason = read_reason(&env, "global", "format")?;
    let posts = server.finish()?;
    let metrics = env.store.ui_metrics(1)?;
    let scorer = wire_bytes.load(Ordering::SeqCst).div_ceil(4) as i64;
    let frame = recommended.frame.len().div_ceil(4) as i64;

    // Assert
    assert_eq!(live["method"], "noul");
    assert_eq!(cached["method"], "noul");
    assert_eq!(posts, 1);
    assert_eq!(recommended.required, [row.key]);
    assert!(suppressed.frame.is_empty());
    assert!(abstained.frame.is_empty());
    assert_eq!(rec_reason.as_deref(), Some("required_match"));
    assert_eq!(sup_reason.as_deref(), Some("cooldown_suppressed"));
    assert_eq!(abs_reason.as_deref(), Some("abstain"));
    assert_eq!(staged_reason.as_deref(), Some("abstain"));
    assert_eq!(delivered_reason.as_deref(), Some("abstain"));
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert_eq!(delivered, TransitionOutcome::Applied);
    assert_eq!(
        metrics,
        json!({
            "window_hours": 1, "cache_hit_rate": 0.5, "duplicate_suppressions": 1,
            "scorer_calls": 1, "abstention_rate": 2.0 / 3.0,
            "latency_p50_ms": 30.0, "latency_p95_ms": 60.0,
            "static_baseline_est": baseline, "runtime_recommendations_est": frame,
            "loaded_skills_est": loaded, "scorer_tokens_est": scorer,
            "net_tokens_saved_est": baseline - frame - loaded - scorer,
        })
    );
    Ok(())
}
