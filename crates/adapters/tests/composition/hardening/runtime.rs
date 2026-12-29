//! Targeted live regression probes for Round 2 blockers `R02`, `R06`, `R08`, `R09`, `R10`, `R13`, `R23`, `R24`.

use std::{fs, path::Path, sync::Arc, thread, time::Duration};

use rusqlite::Connection;
use serde_json::json;
use skill_issue_adapters::{clock::SystemClock, sqlite_store::SqliteStore};
use skill_issue_application::{
    ApplicationError,
    ports::{
        ClaimPromptOwnerRequest, ClockPort, PromptOwnerOutcome, ReservePromptRequest,
        StateStorePort, SystemOneEndpointConfig,
    },
    push::{PushOutcome, handle_user_prompt},
};
use skill_issue_domain::{
    governor::TouchSet,
    session::{BindingStatus, SessionRef},
};

use crate::{
    BoundedBarrier, CompositionEnv, HttpReply, LoopbackServer, TestResult, build_many_skills_env,
    decode_hook_context, prompt_req, run_noul_with_barrier_reply, start_overflow_429_server,
};

fn read_existing_bytes(path: &Path) -> TestResult<Vec<u8>> {
    if path.exists() {
        Ok(fs::read(path)?)
    } else {
        Ok(Vec::new())
    }
}

#[test]
fn r02_single_and_multi_token_prompts_never_persist_in_db_wal_or_cache() -> TestResult {
    // Arrange
    let single = "orchidmarzipan";
    let multi = "saffronvelvet juniperquartz";
    let server = LoopbackServer::start(Arc::new(|_, _| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
    }))?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    // Act: cache ENABLED; inspect live WAL BEFORE checkpoint AND after reopen!
    let r1 = env.run_prompt("p-single", None, single)?;
    let ctx1 = decode_hook_context(&r1)?;
    env.clock.set(t0 + 2_000);
    let r2 = env.run_prompt("p-multi", None, multi)?;
    let ctx2 = decode_hook_context(&r2)?;
    let posts = server.finish()?;
    let db_path = env.store.path().to_path_buf();
    let wal_path = Path::new(&format!("{}-wal", db_path.display())).to_path_buf();
    let cache_path = env.dir.path().join("cache/scores.sqlite3");
    let live_wal = read_existing_bytes(&wal_path)?;
    let reopened = SqliteStore::open_with_clock(&db_path, env.clock.clone())?;
    let snap = reopened
        .load_session_snapshot(&env.session, t0 + 2_001)?
        .ok_or("Missing reopened snapshot")?;
    let db_bytes = fs::read(&db_path)?;
    let cache_bytes = fs::read(&cache_path)?;
    let needles: [&[u8]; 3] = [b"orchidmarzipan", b"saffronvelvet", b"juniperquartz"];
    // Assert
    assert_eq!(posts, 2);
    assert!(ctx1.contains("sql-opt"));
    assert!(ctx2.contains("sql-opt"));
    assert!(snap.anchor.is_some());
    assert!(
        needles
            .iter()
            .all(|n| !live_wal.windows(n.len()).any(|w| w == *n)
                && !db_bytes.windows(n.len()).any(|w| w == *n)
                && !cache_bytes.windows(n.len()).any(|w| w == *n))
    );
    Ok(())
}

#[test]
fn r06_mismatched_payload_prompt_id_is_rejected_without_second_reservation() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
    }))?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    // Act
    let first = env.run_prompt("ev-1", None, "optimize sql")?;
    let first_ctx = decode_hook_context(&first)?;
    let spoofed = env.run_prompt_with_binding(
        env.binding()?,
        json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "root-1",
            "prompt": "optimize sql",
            "prompt_id": "spoofed-id",
        }),
        "ev-1",
        None,
    )?;
    let posts = server.finish()?;
    let db = Connection::open(env.store.path())?;
    let reservation_count: u64 =
        db.query_row("SELECT COUNT(*) FROM turn_reservations", [], |r| r.get(0))?;
    // Assert
    assert!(first_ctx.contains("sql-opt"));
    assert_eq!(spoofed.exit_code, 0);
    assert_eq!(spoofed.stdout, "");
    assert_eq!(spoofed.stderr, "skill-issue: inconsistent_event_identity\n");
    assert_eq!(reservation_count, 1);
    assert_eq!(posts, 1);
    Ok(())
}

#[test]
fn r08_http_502_on_explicit_new_goal_expires_prior_recommendation_and_score() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|seq, _| {
        if seq == 0 {
            HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
        } else {
            HttpReply::status(502, "bad gateway")
        }
    }))?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(
        t0,
        &[("alpha", "alpha database tuning")],
        server.endpoint.clone(),
    )?;
    // Act
    let first = env.run_prompt("p1", None, "tune alpha database")?;
    let first_ctx = decode_hook_context(&first)?;
    env.clock.set(t0 + 2_000);
    let mut new_goal = prompt_req(
        &env.session,
        "p2",
        "completely unrelated shader goal",
        i64::try_from(t0 + 2_000)?,
    );
    new_goal.reset_covered = true;
    let degraded = handle_user_prompt(&env.push_deps(), &new_goal);
    let posts = server.finish()?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 2_001)?
        .ok_or("Missing snapshot")?;
    // Assert
    assert!(first_ctx.contains("alpha"));
    assert!(matches!(
        degraded,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(posts, 2);
    assert!(snap.reset_pending);
    assert_eq!(snap.bindings[0].status, BindingStatus::Deactivated);
    assert_eq!(snap.bindings[0].score, None);
    assert_eq!(snap.bindings[0].last_recommended_turn, None);
    Ok(())
}

fn abandon_substantive_owner(
    store: &SqliteStore,
    session: &SessionRef,
    turn_seq: u64,
    at: i64,
) -> TestResult {
    store.reserve_and_claim_prompt(&ReservePromptRequest {
        session: session.clone(),
        prompt_id: "abandoned-reset".into(),
        host_turn_id: None,
        owner_token: "dead-owner".into(),
        request_digest: "dig-abandoned".into(),
        event_ts_ms: at,
        substantive: true,
        reset_pending: true,
    })?;
    let claimed = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: session.clone(),
        prompt_id: "abandoned-reset".into(),
        turn_seq,
        catalog_revision: 1,
        owner_token: "dead-owner".into(),
        owner_lease_ms: 2_000,
        substantive: true,
        reset_pending: true,
        event_ts_ms: at,
    })?;
    if claimed != PromptOwnerOutcome::Claimed {
        return Err(format!("Expected Claimed, got {claimed:?}").into());
    }
    Ok(())
}

#[test]
fn r09_expired_substantive_reset_owner_prevents_stable_ack_on_next_prompt() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
    }))?;
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let initial = env.run_prompt("p1", None, "optimize sql query")?;
    let initial_ctx = decode_hook_context(&initial)?;
    env.clock.set(t0 + 2_000);
    abandon_substantive_owner(&env.store, &env.session, 2, t0_i64 + 2_000)?;
    // Act: at lease + 1ms, "ok" MUST see post-reap invalidated anchor and score live (NOT StableAck!)
    env.clock.set(t0 + 4_001);
    let ok_outcome = handle_user_prompt(
        &env.push_deps(),
        &prompt_req(&env.session, "p3-ok", "ok", t0_i64 + 4_001),
    );
    let posts = server.finish()?;
    // Assert
    assert!(initial_ctx.contains("sql-opt"));
    assert_eq!(posts, 2);
    assert!(matches!(ok_outcome, PushOutcome::Recommended(_)));
    Ok(())
}

#[test]
fn r10_explicit_goal_change_discards_prior_task_focus_and_preserves_concurrent_touches()
-> TestResult {
    // Arrange
    let (entered, release, server) = run_noul_with_barrier_reply(
        |_| HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#),
        0,
    )?;
    let _ge = entered.cancel_guard();
    let _gr = release.cancel_guard();
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    env.store.record_workspace_touch(
        &env.session,
        "prior-task",
        TouchSet {
            strong: 1 << 3,
            weak: 1 << 4,
        },
        t0,
    )?;
    let (store_bg, sess_bg) = (env.store.clone(), env.session.clone());
    let touch_thread = thread::spawn(move || -> TestResult {
        let _eg = entered.cancel_guard();
        let _rg = release.cancel_guard();
        entered.wait()?;
        store_bg.record_workspace_touch(
            &sess_bg,
            "concurrent-new-task",
            TouchSet {
                strong: 1 << 1,
                weak: 0,
            },
            t0 + 1,
        )?;
        release.wait()?;
        Ok(())
    });
    // Act: explicit goal change discards prior-task bits (1<<3, 1<<4) while preserving concurrent (1<<1)!
    let mut goal_req = prompt_req(
        &env.session,
        "p-goal",
        "switch goal",
        i64::try_from(t0 + 2)?,
    );
    goal_req.reset_covered = true;
    let first = handle_user_prompt(&env.push_deps(), &goal_req);
    touch_thread.join().map_err(|_| "Touch thread panicked")??;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 3)?
        .ok_or("Missing snapshot")?;
    env.clock.set(t0 + 2_000);
    let follow_up = handle_user_prompt(
        &env.push_deps(),
        &prompt_req(&env.session, "p-ok", "ok", i64::try_from(t0 + 2_000)?),
    );
    let posts = server.finish()?;
    // Assert
    assert!(matches!(first, PushOutcome::Recommended(_)));
    assert_eq!(snap.focus.map(|f| f.strong()), Some(1 << 1));
    assert_eq!(snap.weak_touch_mask, 0);
    assert!(snap.has_material_delta);
    assert!(matches!(follow_up, PushOutcome::Recommended(_)));
    assert_eq!(posts, 2);
    Ok(())
}

#[test]
fn r13_mandatory_endpoint_validation_blocks_mcp_for_both_scorer_flags_and_hooks_fail_open()
-> TestResult {
    // Arrange
    let (server, mut env) = CompositionEnv::build_idle(10_000, &[("sql-opt", "SQL tuning")])?;
    let invalid_cases = [
        Err(ApplicationError::ScorerConfigInvalid("missing url".into())),
        SystemOneEndpointConfig::validate_new("https://scorer.example", "latest", None),
        SystemOneEndpointConfig::validate_new("ftp://scorer.example", "systemone-2026-10", None),
    ];
    // Act
    let mut mcp_outcomes = Vec::new();
    for enabled in [true, false] {
        env.config.scorer_enabled = enabled;
        for case in &invalid_cases {
            env.config.endpoint = case.clone();
            mcp_outcomes.push(env.mcp_call("skill_status", json!({}), true).is_err());
        }
    }
    env.config.scorer_enabled = true;
    env.config.endpoint = Err(ApplicationError::ScorerConfigInvalid("missing url".into()));
    let hook = env.run_prompt("p-bad-cfg", None, "optimize sql")?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(mcp_outcomes, [true; 6]);
    assert_eq!(hook.exit_code, 0);
    assert_eq!(hook.stdout, "");
    assert_eq!(
        hook.stderr,
        "skill-issue: scorer configuration is unavailable or invalid\n"
    );
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn r23_overflow_retry_after_projects_allowlisted_code_to_hook_stderr() -> TestResult {
    // Arrange
    let server = start_overflow_429_server("999999999999999999999999999999")?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    // Act
    let resp = env.run_prompt("p-ovf-stderr", None, "optimize sql")?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(posts, 1);
    assert_eq!(resp.exit_code, 0);
    assert_eq!(resp.stdout, "");
    assert_eq!(
        resp.stderr,
        "skill-issue: transport (retry_after_overflow)\n"
    );
    Ok(())
}

fn run_502_vs_429_order(chunk0_slower: bool) -> TestResult<PushOutcome> {
    let both = BoundedBarrier::new(2);
    let _guard = both.cancel_guard();
    let b_bg = Arc::clone(&both);
    let server = LoopbackServer::start(Arc::new(move |_seq, body| {
        if body.contains("\"type\":\"noul\"") {
            return HttpReply::status(404, r#"{"error":"no noul"}"#);
        }
        if b_bg.wait().is_err() {
            return HttpReply::status(500, "barrier cancelled");
        }
        let is_chunk0 = body.contains("\"s0\"");
        if is_chunk0 == chunk0_slower {
            thread::sleep(Duration::from_millis(30));
        }
        if is_chunk0 {
            HttpReply::status(502, "bad gateway")
        } else {
            HttpReply {
                status: 429,
                headers: vec![("Retry-After", "10".into())],
                body: String::new(),
            }
        }
    }))?;
    let t0 = SystemClock.now_ms();
    let env = build_many_skills_env(31, t0, server.endpoint.clone())?;
    let out = handle_user_prompt(
        &env.push_deps(),
        &prompt_req(&env.session, "p-tie", "sql format", i64::try_from(t0)?),
    );
    server.finish()?;
    Ok(out)
}

#[test]
fn r24_chunk0_502_beats_chunk1_429_in_both_completion_orders() -> TestResult {
    // Arrange + Act
    let chunk0_slower = run_502_vs_429_order(true)?;
    let chunk1_slower = run_502_vs_429_order(false)?;
    // Assert
    assert!(matches!(
        chunk0_slower,
        PushOutcome::Degraded { reason: "transport", ref detail } if detail.contains("502")
    ));
    assert!(matches!(
        chunk1_slower,
        PushOutcome::Degraded { reason: "transport", ref detail } if detail.contains("502")
    ));
    Ok(())
}
