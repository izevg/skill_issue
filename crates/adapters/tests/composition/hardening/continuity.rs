//! End-to-end cross-channel continuity across shared durable SQLite (`R16`).

use std::sync::Arc;

use serde_json::{Value, json};
use skill_issue_adapters::{clock::SystemClock, sqlite_store::SqliteStore};
use skill_issue_application::ports::{
    ClockPort, LifecycleCommitOutcome, LifecycleTransition, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef, TransitionOutcome};
use skill_issue_harness::protocol::HookBinding;

use crate::{
    CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_hook_context, decode_mcp_text,
    full_terminal,
};

fn validate_mcp_transcript(frames: &[Value]) -> TestResult<Value> {
    if frames.len() != 2 {
        return Err(format!("Expected 2 JSON-RPC frames, got {}", frames.len()).into());
    }
    if frames[0]["jsonrpc"] != "2.0"
        || frames[0]["id"] != 1
        || frames[0]["result"]["protocolVersion"] != "2025-06-18"
    {
        return Err(format!("Unexpected initialize frame: {}", frames[0]).into());
    }
    if frames[1]["jsonrpc"] != "2.0" || frames[1]["id"] != 2 {
        return Err(format!("Unexpected tool response frame: {}", frames[1]).into());
    }
    Ok(frames[1].clone())
}

fn fork_verified_child(
    env: &CompositionEnv,
    at_ms: i64,
) -> TestResult<(HookBinding, LifecycleCommitOutcome)> {
    let mut child = SessionRef::try_child(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project/wt"),
        "child-1",
    )?;
    child.key.host = HookBinding::child_identity("root-1", "child-1");
    let fork_res = env.store.apply_lifecycle(&LifecycleTransition::Fork {
        parent: env.session.clone(),
        child: child.clone(),
        event_ts_ms: at_ms,
    })?;
    let binding =
        HookBinding::from_verified_launcher(child, "root-1".into(), Some("child-1".into()))
            .ok_or("Invalid child binding")?;
    Ok((binding, fork_res))
}

fn deliver_via_mcp(
    env: &CompositionEnv,
    at_ms: i64,
) -> TestResult<(Value, Value, TransitionOutcome)> {
    let binding = env.binding()?;
    let sql = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing sql-opt")?;
    let search_lines = env.mcp_call_for_binding(
        &env.store,
        "/project",
        Some(binding.clone()),
        "search_skills",
        json!({"query": "sql", "limit": 5}),
    )?;
    let search = decode_mcp_text(&validate_mcp_transcript(&search_lines)?)?;
    let load_lines = env.mcp_call_for_binding(
        &env.store,
        "/project",
        Some(binding),
        "load_skill",
        json!({"skill_id": "sql-opt"}),
    )?;
    let load = decode_mcp_text(&validate_mcp_transcript(&load_lines)?)?;
    let inv_id = load["invocation_id"]
        .as_u64()
        .ok_or("Missing invocation_id in load_skill")?;
    let confirmed = env.store.apply_load_terminal_report(&full_terminal(
        &env.session,
        &sql,
        inv_id,
        at_ms,
        at_ms,
    ))?;
    Ok((search, load, confirmed))
}

#[test]
fn r16_parent_and_child_share_durable_state_across_hook_mcp_and_reopen() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_seq, _body| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.90}}}"#)
    }))?;
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let (child_binding, fork_res) = fork_verified_child(&env, t0_i64)?;
    // Act
    let parent_ctx =
        decode_hook_context(&env.run_prompt("p-parent-1", None, "optimize sql query")?)?;
    env.clock.set(t0 + 2_000);
    let (search, load, confirmed) = deliver_via_mcp(&env, t0_i64 + 2_000)?;
    let reopened = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let status_lines = env.mcp_call_for_binding(
        &reopened,
        "/project",
        Some(env.binding()?),
        "skill_status",
        json!({}),
    )?;
    let status = decode_mcp_text(&validate_mcp_transcript(&status_lines)?)?;
    env.clock.set(t0 + 4_000);
    let parent_suppressed = env.run_prompt("p-parent-2", None, "tune another sql index")?;
    let child_ctx = decode_hook_context(&env.run_prompt_with_binding(
        child_binding,
        json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "root-1",
            "child_id": "child-1",
            "prompt": "optimize sql query",
            "prompt_id": "p-child-1",
        }),
        "p-child-1",
        None,
    )?)?;
    let posts = server.finish()?;
    // Assert
    let expected =
        "Relevant skills:\n- Required: sql-opt \u{2014} sql-opt\nLoad with load_skill(skill_id).\n";
    assert_eq!(fork_res, LifecycleCommitOutcome::Applied);
    assert_eq!(parent_ctx, expected);
    assert_eq!(search["results"][0]["skill_id"], "sql-opt");
    assert_eq!(load["delivery_state"], "load_requested");
    assert_eq!(confirmed, TransitionOutcome::Applied);
    assert_eq!(status["session"]["skills"][0]["skill_id"], "sql-opt");
    assert_eq!(
        status["session"]["skills"][0]["delivery_state"],
        "delivered"
    );
    assert_eq!(parent_suppressed.stdout, "");
    assert_eq!(child_ctx, expected);
    assert_eq!(posts, 3);
    Ok(())
}

#[test]
fn r16_sibling_project_and_stale_generation_after_compact_are_rejected_on_reopened_store()
-> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let (server, env) = CompositionEnv::build_idle(t0, &[("sql-opt", "SQL tuning")])?;
    let parent_binding = env.binding()?;
    let reopened = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    // Act
    let wrong_proj_lines = env.mcp_call_for_binding(
        &reopened,
        "/sibling-project",
        Some(parent_binding.clone()),
        "skill_status",
        json!({}),
    )?;
    let compacted = reopened.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: env.session.clone(),
            source_id: "cmp-cont".into(),
            event_ts_ms: t0_i64 + 100,
        },
        expected_gen: 1,
    })?;
    let stale_gen_lines = env.mcp_call_for_binding(
        &reopened,
        "/project",
        Some(parent_binding),
        "skill_status",
        json!({}),
    )?;
    let stale_gen_frame = validate_mcp_transcript(&stale_gen_lines)?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(wrong_proj_lines.len(), 2);
    assert_eq!(
        wrong_proj_lines[0]["error"]["data"]["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    assert_eq!(wrong_proj_lines[1]["error"]["code"], -32002);
    assert_eq!(compacted, LifecycleCommitOutcome::Applied);
    assert_eq!(
        stale_gen_frame["result"]["structuredContent"]["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    assert_eq!(posts, 0);
    Ok(())
}
