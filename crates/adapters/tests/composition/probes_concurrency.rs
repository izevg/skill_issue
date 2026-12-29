//! Probe `P10` and bounded-barrier concurrency tests (`M04`, `M06`, `M07`, `M12`, `N01`, `N02`).

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use rusqlite::Connection;
use skill_issue_adapters::{
    clock::SystemClock, scorer_cache::SqliteScorerCache, systemone::SystemOneClient,
};
use skill_issue_application::{
    ports::{ClockPort, LoadStageOutcome, StateStorePort},
    push::{PushDeps, PushOutcome, handle_user_prompt},
};
use skill_issue_domain::{governor::TouchSet, session::TransitionOutcome};

use crate::{
    BoundedBarrier, CompositionEnv, HttpReply, LoopbackServer, TestResult, build_many_skills_env,
    decode_hook_context, full_terminal, prompt_req, run_noul_with_barrier_reply, stage_commit,
    start_overflow_429_server,
};

#[test]
fn p10_inflight_hook_score_racing_concurrent_delivery_matches_verdict_ledger() -> TestResult {
    // Arrange
    let entered = BoundedBarrier::new(2);
    let release = BoundedBarrier::new(2);
    let _g_enter = entered.cancel_guard();
    let _g_release = release.cancel_guard();
    let (e_bg, r_bg) = (Arc::clone(&entered), Arc::clone(&release));
    let server = LoopbackServer::start(Arc::new(move |_seq, _body| {
        if e_bg.wait().is_err() || r_bg.wait().is_err() {
            return HttpReply::status(500, "barrier cancelled");
        }
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.95}}}"#)
    }))?;
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let sql = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing sql-opt")?;
    let (store_bg, root_bg, sess_bg) = (env.store.clone(), env.root.clone(), env.session.clone());
    let delivery_thread = thread::spawn(move || -> TestResult {
        let _eg = entered.cancel_guard();
        let _rg = release.cancel_guard();
        entered.wait()?;
        let staged = store_bg.stage_load_request(&stage_commit(
            &sess_bg,
            &root_bg,
            &sql,
            77,
            t0_i64,
            t0_i64 + 10_000,
        ))?;
        let confirmed = store_bg
            .apply_load_terminal_report(&full_terminal(&sess_bg, &sql, 77, t0_i64, t0_i64))?;
        release.wait()?;
        if staged != LoadStageOutcome::Staged || confirmed != TransitionOutcome::Applied {
            return Err(format!("Unexpected delivery: {staged:?} / {confirmed:?}").into());
        }
        Ok(())
    });
    // Act
    let hook_resp = env.run_prompt("p10", None, "optimize sql query")?;
    delivery_thread
        .join()
        .map_err(|_| "Delivery thread panicked")??;
    let posts = server.finish()?;
    let db = Connection::open(env.store.path())?;
    let row: (String, String, String) = db.query_row(
        "SELECT status, required_json, optional_json FROM verdict_ledger WHERE turn_seq = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    // Assert
    assert_eq!(posts, 1);
    assert_eq!(row, ("no_skill_needed".into(), "[]".into(), "[]".into()));
    assert_eq!(hook_resp.stdout, "");
    assert_eq!(hook_resp.stderr, "");
    Ok(())
}

#[test]
fn m04_busy_live_owner_does_not_block_warm_cache_hit() -> TestResult {
    // Arrange
    let (entered, release, server) = run_noul_with_barrier_reply(
        |_| HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#),
        1,
    )?;
    let _g_enter = entered.cancel_guard();
    let _g_release = release.cancel_guard();
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let warm = env.run_prompt("p1", None, "cached prompt text")?;
    let warm_ctx = decode_hook_context(&warm)?;
    env.clock.set(t0 + 2_000);
    let (store_bg, clock_bg, ep_bg, sess_bg) = (
        env.store.clone(),
        env.clock.clone(),
        server.endpoint.clone(),
        env.session.clone(),
    );
    let cfg_path = env.dir.path().to_path_buf();
    let live_thread = thread::spawn(move || -> TestResult<PushOutcome> {
        let cache = SqliteScorerCache::new(cfg_path.join("cache/scores.sqlite3"));
        let cfg = crate::TestConfig::new(&cfg_path, ep_bg);
        let deps = PushDeps {
            store: &store_bg,
            cache: &cache,
            scorer: &SystemOneClient,
            config: &cfg,
            clock: clock_bg.as_ref(),
        };
        let mut req = prompt_req(&sess_bg, "p2-live", "uncached live query", t0_i64 + 2_000);
        req.explicit_reask = true;
        Ok(handle_user_prompt(&deps, &req))
    });
    // Act
    entered.wait()?;
    let mut cached_req = prompt_req(
        &env.session,
        "p3-cached",
        "cached prompt text",
        t0_i64 + 2_000,
    );
    cached_req.explicit_reask = true;
    let cached_out = handle_user_prompt(&env.push_deps(), &cached_req);
    release.wait()?;
    let live_outcome = live_thread.join().map_err(|_| "Live thread panicked")??;
    let posts = server.finish()?;
    // Assert
    assert_eq!(
        warm_ctx,
        "Relevant skills:\n- Required: sql-opt \u{2014} sql-opt\nLoad with load_skill(skill_id).\n"
    );
    assert_eq!(posts, 2);
    assert!(matches!(
        cached_out,
        PushOutcome::Recommended(ref rec)
            if rec.from_cache && rec.posts_sent == 0 && rec.required_ids == ["sql-opt"]
    ));
    assert!(matches!(
        live_outcome,
        PushOutcome::Degraded {
            reason: "stale_fence",
            ..
        }
    ));
    Ok(())
}

#[test]
fn m06_concurrent_429s_keep_longest_retry_after_without_double_trip() -> TestResult {
    // Arrange
    let both = BoundedBarrier::new(2);
    let _guard = both.cancel_guard();
    let b_bg = Arc::clone(&both);
    let order = Arc::new(Mutex::new(0_usize));
    let o_bg = Arc::clone(&order);
    let server = LoopbackServer::start(Arc::new(move |_seq, body| {
        if body.contains("\"type\":\"noul\"") {
            return HttpReply::status(404, r#"{"error":"no noul"}"#);
        }
        if b_bg.wait().is_err() {
            return HttpReply::status(500, "barrier cancelled");
        }
        let slot = {
            let mut g = o_bg.lock().unwrap_or_else(|e| e.into_inner());
            let cur = *g;
            *g += 1;
            cur
        };
        let secs = if slot == 0 { "10" } else { "120" };
        HttpReply {
            status: 429,
            headers: vec![("Retry-After", secs.into())],
            body: String::new(),
        }
    }))?;
    let ep_id = server.endpoint.canonical_identity().to_owned();
    let t0 = SystemClock.now_ms();
    let env = build_many_skills_env(31, t0, server.endpoint.clone())?;
    // Act
    let resp = env.run_prompt("p-429", None, "sql format")?;
    let posts = server.finish()?;
    let breaker = env.store.load_breaker(&ep_id)?;
    // Assert
    assert_eq!(posts, 3);
    assert_eq!(breaker.retry_until_ms, i64::try_from(t0 + 120_000)?);
    assert_eq!(breaker.consecutive_failures, 1);
    assert_eq!(resp.stdout, "");
    Ok(())
}

#[test]
fn n01_overflow_retry_after_surfaces_diagnostic_without_raw_header() -> TestResult {
    // Arrange
    let raw_huge = "999999999999999999999999999999";
    let server = start_overflow_429_server(raw_huge)?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let req = prompt_req(&env.session, "p-ovf", "optimize sql", i64::try_from(t0)?);
    // Act
    let out = handle_user_prompt(&env.push_deps(), &req);
    let posts = server.finish()?;
    // Assert
    assert_eq!(posts, 1);
    assert!(matches!(
        out,
        PushOutcome::Degraded { reason: "transport", ref detail }
            if detail.contains("retry_after_overflow_saturated") && !detail.contains(raw_huge)
    ));
    Ok(())
}

#[test]
fn m07_and_n02_http_5xx_halts_scheduling_and_ties_break_by_earliest_chunk() -> TestResult {
    // Arrange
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
        if body.contains("\"s0\"") {
            thread::sleep(Duration::from_millis(40));
            HttpReply::status(502, "bad gateway")
        } else {
            HttpReply::status(503, "service busy")
        }
    }))?;
    let t0 = SystemClock.now_ms();
    let env = build_many_skills_env(31, t0, server.endpoint.clone())?;
    let req = prompt_req(&env.session, "p-5xx", "sql format", i64::try_from(t0)?);
    // Act
    let out = handle_user_prompt(&env.push_deps(), &req);
    let posts = server.finish()?;
    let db = Connection::open(env.store.path())?;
    let ordinals: Vec<i64> = db
        .prepare("SELECT ordinal FROM endpoint_debits ORDER BY permit_id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    // Assert: 1 noul + 2 concurrent choice chunks = 3; 3rd choice chunk NEVER scheduled!
    assert_eq!(posts, 3);
    assert_eq!(ordinals, [0, 1, 2]);
    assert!(matches!(
        out,
        PushOutcome::Degraded { reason: "transport", ref detail } if detail.contains("502")
    ));
    Ok(())
}

#[test]
fn m12_incomplete_shortlist_coverage_skips_anchor_focus_and_cache() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
    }))?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(
        t0,
        &[("alpha", "sql alpha"), ("beta", "sql beta")],
        server.endpoint.clone(),
    )?;
    env.store.record_workspace_touch(
        &env.session,
        "read-sql",
        TouchSet {
            strong: 1 << 2,
            weak: 0,
        },
        t0,
    )?;
    // Act
    let resp = env.run_prompt("p-partial", None, "optimize sql")?;
    let ctx = decode_hook_context(&resp)?;
    let posts = server.finish()?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 1)?
        .ok_or("Missing snapshot")?;
    let cache_exists = env.dir.path().join("cache/scores.sqlite3").exists();
    // Assert
    assert_eq!(posts, 1);
    assert_eq!(
        ctx,
        "Relevant skills:\n- Required: alpha \u{2014} alpha\nLoad with load_skill(skill_id).\n"
    );
    assert!(snap.anchor.is_none());
    assert_eq!(snap.focus.map(|f| f.strong()), Some(1 << 2));
    assert!(!cache_exists);
    Ok(())
}
