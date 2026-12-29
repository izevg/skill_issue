//! Probe `P10` and barrier-controlled concurrency tests (`M04`, `M06`, `M07`, `M12`, `N01`, `N02`).

use std::{
    sync::{Arc, Barrier, Mutex},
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
    CompositionEnv, HttpReply, LoopbackServer, TestResult, full_terminal, prompt_req, stage_commit,
};

fn many_skills(n: usize) -> Vec<(String, String)> {
    (0..n)
        .map(|i| (format!("skill-{i:02}"), format!("sql format skill {i}")))
        .collect()
}

#[test]
fn p10_inflight_hook_score_racing_concurrent_delivery_matches_verdict_ledger() -> TestResult {
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let (e_bg, r_bg) = (Arc::clone(&entered), Arc::clone(&release));
    let server = LoopbackServer::start(
        1,
        Arc::new(move |_seq, _body| {
            e_bg.wait();
            r_bg.wait();
            HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.95}}}"#)
        }),
    )?;
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let sql = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing sql-opt")?;
    let (store_bg, root_bg, sess_bg) = (env.store.clone(), env.root.clone(), env.session.clone());
    let delivery_thread = thread::spawn(move || -> TestResult {
        entered.wait();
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
        release.wait();
        if staged != LoadStageOutcome::Staged || confirmed != TransitionOutcome::Applied {
            return Err(format!("Unexpected delivery: {staged:?} / {confirmed:?}").into());
        }
        Ok(())
    });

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
    assert_eq!(posts, 1);
    assert_eq!(row, ("no_skill_needed".into(), "[]".into(), "[]".into()));
    assert_eq!(hook_resp.stdout, "");
    assert_eq!(hook_resp.stderr, "");
    Ok(())
}

#[test]
fn m04_busy_live_owner_does_not_block_warm_cache_hit() -> TestResult {
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let (e_bg, r_bg) = (Arc::clone(&entered), Arc::clone(&release));
    let server = LoopbackServer::start(
        2,
        Arc::new(move |seq, _body| {
            if seq == 1 {
                e_bg.wait();
                r_bg.wait();
            }
            HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
        }),
    )?;
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let warm = env.run_prompt("p1", None, "cached prompt text")?;
    assert!(warm.stdout.contains("sql-opt"), "warm={warm:?}");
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

    entered.wait();
    let cached_hit = env.run_prompt("p3-cached", None, "cached prompt text")?;
    release.wait();
    let live_outcome = live_thread.join().map_err(|_| "Live thread panicked")??;
    let posts = server.finish()?;

    assert_eq!(posts, 2);
    assert!(cached_hit.stderr.is_empty());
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
    let both = Arc::new(Barrier::new(2));
    let b_bg = Arc::clone(&both);
    let order = Arc::new(Mutex::new(0_usize));
    let o_bg = Arc::clone(&order);
    let server = LoopbackServer::start(
        3,
        Arc::new(move |_seq, body| {
            if body.contains("\"type\":\"noul\"") {
                return HttpReply::status(404, r#"{"error":"no noul"}"#);
            }
            b_bg.wait();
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
        }),
    )?;
    let ep_id = server.endpoint.canonical_identity().to_owned();
    let owned = many_skills(31);
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &refs, server.endpoint.clone())?;

    let resp = env.run_prompt("p-429", None, "sql format")?;
    let posts = server.finish()?;
    let breaker = env.store.load_breaker(&ep_id)?;

    assert_eq!(posts, 3);
    assert_eq!(breaker.retry_until_ms, i64::try_from(t0 + 120_000)?);
    assert_eq!(breaker.consecutive_failures, 1);
    assert_eq!(resp.stdout, "");
    Ok(())
}

#[test]
fn n01_overflow_retry_after_surfaces_diagnostic_without_raw_header() -> TestResult {
    let raw_huge = "999999999999999999999999999999";
    let server = LoopbackServer::start(
        1,
        Arc::new(move |_, _| HttpReply {
            status: 429,
            headers: vec![("Retry-After", raw_huge.into())],
            body: String::new(),
        }),
    )?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let req = prompt_req(&env.session, "p-ovf", "optimize sql", i64::try_from(t0)?);

    let out = handle_user_prompt(&env.push_deps(), &req);
    let posts = server.finish()?;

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
    let both = Arc::new(Barrier::new(2));
    let b_bg = Arc::clone(&both);
    let server = LoopbackServer::start(
        3,
        Arc::new(move |_seq, body| {
            if body.contains("\"type\":\"noul\"") {
                return HttpReply::status(404, r#"{"error":"no noul"}"#);
            }
            b_bg.wait();
            if body.contains("\"s0\"") {
                thread::sleep(Duration::from_millis(40));
                HttpReply::status(502, "bad gateway")
            } else {
                HttpReply::status(503, "service busy")
            }
        }),
    )?;
    let owned = many_skills(31);
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &refs, server.endpoint.clone())?;
    let req = prompt_req(&env.session, "p-5xx", "sql format", i64::try_from(t0)?);

    let out = handle_user_prompt(&env.push_deps(), &req);
    let posts = server.finish()?;

    assert_eq!(posts, 3);
    assert!(matches!(
        out,
        PushOutcome::Degraded { reason: "transport", ref detail } if detail.contains("502")
    ));
    Ok(())
}

#[test]
fn m12_incomplete_shortlist_coverage_skips_anchor_focus_and_cache() -> TestResult {
    let server = LoopbackServer::start(
        1,
        Arc::new(|_, _| HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)),
    )?;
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

    let resp = env.run_prompt("p-partial", None, "optimize sql")?;
    let posts = server.finish()?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 1)?
        .ok_or("Missing snapshot")?;
    let cache_exists = env.dir.path().join("cache/scores.sqlite3").exists();

    assert_eq!(posts, 1);
    assert!(resp.stdout.contains("alpha"));
    assert!(snap.anchor.is_none());
    assert_eq!(snap.focus.map(|f| f.strong()), Some(1 << 2));
    assert!(!cache_exists);
    Ok(())
}
