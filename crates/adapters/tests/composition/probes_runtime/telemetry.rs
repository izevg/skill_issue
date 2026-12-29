use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use serde_json::json;
use skill_issue_adapters::{clock::SystemClock, sqlite_store::LatencyPercentiles};
use skill_issue_application::ports::ClockPort;

use crate::{CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_mcp_text};

#[test]
fn repeated_mcp_search_records_one_wire_call_and_a_real_cache_hit() -> TestResult {
    // Arrange
    let wire_bytes = Arc::new(AtomicU64::new(0));
    let observed_bytes = Arc::clone(&wire_bytes);
    let reply = Arc::new(move |_: usize, body: &str| {
        observed_bytes.store(body.len() as u64, Ordering::SeqCst);
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.95}}}"#)
    });
    let server = LoopbackServer::start(reply)?;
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
