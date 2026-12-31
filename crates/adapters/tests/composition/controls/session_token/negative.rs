use std::io::{self, Write};

use serde_json::{Value, json};
use skill_issue_adapters::clock::SystemClock;
use skill_issue_application::ports::{
    ClockPort, LifecycleTransition, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::session::{BindingStatus, HarnessNamespace, SessionRef};
use skill_issue_harness::mcp::McpServeError;

use super::{mcp_init, mcp_initialized, mcp_tool_call, run_mcp_raw};
use crate::{CompositionEnv, TestResult};

struct FailingFlushWriter {
    fail_on_flush_call: usize,
    flushes: usize,
    buf: Vec<u8>,
}

impl Write for FailingFlushWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        if self.flushes == self.fail_on_flush_call {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"));
        }
        Ok(())
    }
}

#[test]
fn transport_flush_failure_keeps_skill_load_requested_never_delivered() -> TestResult {
    // Arrange
    let (server, env) =
        CompositionEnv::build_idle(SystemClock.now_ms(), &[("sql-opt", "SQL tuning")])?;
    let token = env
        .store
        .ensure_session_delivery_token(&env.session, env.clock.now_ms())?
        .ok_or("missing token")?;
    let requests = [
        mcp_init(),
        mcp_initialized(),
        mcp_tool_call(
            2,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": token}),
        ),
    ];
    let writer = FailingFlushWriter {
        fail_on_flush_call: 2,
        flushes: 0,
        buf: Vec::new(),
    };

    // Act
    let err = run_mcp_raw(&env, None, &requests, writer).err();
    let snap = env
        .store
        .load_session_snapshot(&env.session, env.clock.now_ms())?
        .ok_or("missing session")?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    assert!(matches!(err, Some(McpServeError::Transport(_))));
    let binding = snap
        .bindings
        .iter()
        .find(|b| b.key.skill_id == "sql-opt")
        .ok_or("missing staged binding")?;
    assert!(matches!(binding.status, BindingStatus::LoadPending(_)));
    assert_eq!(binding.delivered_via, None);
    Ok(())
}

#[test]
fn ranged_load_with_valid_session_token_never_marks_delivered() -> TestResult {
    // Arrange
    let (server, env) =
        CompositionEnv::build_idle(SystemClock.now_ms(), &[("sql-opt", "SQL tuning")])?;
    let token = env
        .store
        .ensure_session_delivery_token(&env.session, env.clock.now_ms())?
        .ok_or("missing token")?;

    // Act
    let ranged = env.mcp_call(
        "load_skill",
        json!({"skill_id": "sql-opt", "max_bytes": 1024, "session_token": token}),
        false,
    )?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, env.clock.now_ms())?
        .ok_or("missing session")?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    let body = &ranged["result"]["structuredContent"];
    assert_eq!(body["session_binding"], "bound");
    assert_eq!(body.get("invocation_id"), None);
    assert_eq!(body.get("delivery_state"), None);
    assert!(snap.bindings.is_empty());
    Ok(())
}

#[test]
fn stale_post_compaction_and_unknown_tokens_fail_open_without_delivery() -> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let (server, env) = CompositionEnv::build_idle(t0, &[("sql-opt", "SQL tuning")])?;
    let stale_token = env
        .store
        .ensure_session_delivery_token(&env.session, t0)?
        .ok_or("missing gen1 token")?;
    env.store.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: env.session.clone(),
            source_id: "compact-1".into(),
            event_ts_ms: i64::try_from(t0 + 10)?,
        },
        expected_gen: 1,
    })?;
    let gen2 = env.session.with_generation(2);
    let unknown_token = "st_00000000000000000000000000000000";

    // Act
    let stale_reply = env.mcp_call(
        "load_skill",
        json!({"skill_id": "sql-opt", "session_token": stale_token}),
        false,
    )?;
    let unknown_reply = env.mcp_call(
        "load_skill",
        json!({"skill_id": "sql-opt", "session_token": unknown_token}),
        false,
    )?;
    let snap = env
        .store
        .load_session_snapshot(&gen2, t0 + 20)?
        .ok_or("missing gen2 snapshot")?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    for reply in [&stale_reply, &unknown_reply] {
        let body = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], false);
        assert_eq!(body["session_binding"], "unbound");
        assert_eq!(body["session_token_stale"], true);
        assert_eq!(body.get("invocation_id"), None);
        assert!(
            body["content"]
                .as_str()
                .is_some_and(|text| text.contains("Guide for sql-opt."))
        );
    }
    assert!(snap.bindings.is_empty());
    Ok(())
}

#[test]
fn cross_session_token_on_bound_mcp_rejects_with_binding_conflict() -> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let (server, env) = CompositionEnv::build_idle(t0, &[("sql-opt", "SQL tuning")])?;
    let other = SessionRef::try_root(
        HarnessNamespace::Codex,
        env.session.scope.clone(),
        "other-session",
    )?;
    env.store
        .apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
            session: other.clone(),
            source_id: "start-other".into(),
            event_ts_ms: i64::try_from(t0)?,
        }))?;
    let other_token = env
        .store
        .ensure_session_delivery_token(&other, t0)?
        .ok_or("missing other token")?;

    // Act
    let load_reply = env.mcp_call(
        "load_skill",
        json!({"skill_id": "sql-opt", "session_token": other_token}),
        true,
    )?;
    let search_reply = env.mcp_call(
        "search_skills",
        json!({"query": "sql", "session_token": other_token}),
        true,
    )?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    assert_eq!(load_reply["result"]["isError"], true);
    assert_eq!(
        load_reply["result"]["structuredContent"]["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    assert_eq!(search_reply["result"]["isError"], true);
    assert_eq!(
        search_reply["result"]["structuredContent"]["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    Ok(())
}

#[test]
fn mcp_tools_list_advertises_session_token_and_rejects_malformed_syntax() -> TestResult {
    // Arrange
    let (server, env) =
        CompositionEnv::build_idle(SystemClock.now_ms(), &[("sql-opt", "SQL tuning")])?;
    let requests = [
        mcp_init(),
        mcp_initialized(),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
        mcp_tool_call(
            3,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": "BAD_TOKEN"}),
        ),
        mcp_tool_call(
            4,
            "search_skills",
            json!({"query": "sql", "session_token": "st_UPPERCASE0000000000000000000000"}),
        ),
        mcp_tool_call(
            5,
            "read_skill_resource",
            json!({"skill_id": "sql-opt", "path": "references/a.md", "session_token": "BAD"}),
        ),
        mcp_tool_call(
            6,
            "load_skill_reference",
            json!({"skill_key": "sql-opt", "session_token": "BAD"}),
        ),
    ];
    let mut stdout = Vec::new();

    // Act
    run_mcp_raw(&env, None, &requests, &mut stdout)?;
    let frames: Vec<Value> = std::str::from_utf8(&stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    let tools = frames[1]["result"]["tools"]
        .as_array()
        .ok_or("missing tools list")?;
    for name in [
        "search_skills",
        "load_skill",
        "read_skill_resource",
        "load_skill_reference",
    ] {
        let tool = tools
            .iter()
            .find(|entry| entry["name"] == name)
            .ok_or("missing tool schema")?;
        assert_eq!(
            tool["inputSchema"]["properties"]["session_token"]["pattern"],
            "^st_[0-9a-f]{32}$"
        );
    }
    for frame in &frames[2..6] {
        assert_eq!(
            frame["result"]["structuredContent"]["error"]["code"],
            "INVALID_ARGS"
        );
    }
    Ok(())
}
