//! Targeted live regression probes for Round 2 blockers `R02`, `R06`, `R08`, `R09`, `R10`, `R13`, `R23`, `R24`.

use std::{fs, sync::Arc, thread, time::Duration};

use rusqlite::Connection;
use serde_json::json;
use skill_issue_adapters::{clock::SystemClock, sqlite_store::SqliteStore};
use skill_issue_application::{
    ApplicationError,
    ports::{ClockPort, PromptOwnerOutcome, StateStorePort, SystemOneEndpointConfig},
    push::{PushOutcome, handle_user_prompt},
};
use skill_issue_domain::{governor::TouchSet, session::BindingStatus};

use crate::{
    BoundedBarrier, CompositionEnv, HttpReply, LoopbackServer, TestResult, build_many_skills_env,
    prompt_req, run_noul_with_barrier_reply, start_overflow_429_server,
};

use super::{hook_frame, required_for};
use skill_issue_application::push::PushRecommendation;

fn recommended(ids: &[&str], frame: &str) -> PushOutcome {
    PushOutcome::Recommended(PushRecommendation {
        mode: "noul",
        required_ids: ids.iter().map(|id| (*id).into()).collect(),
        optional_ids: vec![],
        frame: frame.into(),
        from_cache: false,
        partial_batch: false,
        cache_write_degraded: false,
        posts_sent: 1,
    })
}

const SQL_FRAME: &str =
    "Relevant skills:\n- Required: sql-opt — sql-opt\nLoad with load_skill(skill_id).\n";

fn bad_gateway() -> PushOutcome {
    PushOutcome::Degraded {
        reason: "transport",
        detail: "HTTP 502: SystemOne returned HTTP 502".into(),
    }
}

fn markers(bytes: &[u8]) -> Vec<&'static str> {
    ["orchidmarzipan", "saffronvelvet", "juniperquartz"]
        .into_iter()
        .filter(|word| bytes.windows(word.len()).any(|w| w == word.as_bytes()))
        .collect()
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
    let db = env.store.path();
    let cache = env.dir.path().join("cache/scores.sqlite3");
    let reader = Connection::open(db)?;
    reader.execute_batch("BEGIN; SELECT count(*) FROM sessions;")?;
    // Act
    let first = hook_frame(env.run_prompt("p-single", None, single)?)?;
    env.clock.set(t0 + 2_000);
    let second = hook_frame(env.run_prompt("p-multi", None, multi)?)?;
    let posts = server.finish()?;
    let wal = fs::read(db.with_extension("db-wal"))?;
    let page_size: u64 = reader.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    let live = [
        markers(&fs::read(db)?),
        markers(&wal),
        markers(&fs::read(&cache)?),
    ];
    reader.execute_batch("ROLLBACK")?;
    drop(reader);
    let reopened = SqliteStore::open_with_clock(db, env.clock.clone())?;
    let snap = reopened
        .load_session_snapshot(&env.session, t0 + 2_001)?
        .ok_or("Missing reopened session")?;
    let hashes = snap.anchor.ok_or("Missing topic anchor")?.topic_hashes;
    let stored = [markers(&fs::read(db)?), markers(&fs::read(&cache)?)];
    // Assert
    assert_eq!(posts, 2);
    assert_eq!(first, required_for(&env, "sql-opt")?);
    assert_eq!(second, required_for(&env, "sql-opt")?);
    assert!(u64::try_from(wal.len())? >= 32 + 24 + page_size);
    assert_eq!(live, [Vec::<&str>::new(), vec![], vec![]]);
    assert_eq!(stored, [Vec::<&str>::new(), vec![]]);
    assert_eq!(hashes.len(), 2);
    assert!(hashes.iter().all(|s| s.starts_with("t1:") && s.len() == 67));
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
    let first_ctx = hook_frame(first)?;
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
    assert_eq!(first_ctx, required_for(&env, "sql-opt")?);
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
    let first_ctx = hook_frame(first)?;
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
    assert_eq!(first_ctx, required_for(&env, "alpha")?);
    assert_eq!(degraded, bad_gateway());
    assert_eq!(posts, 2);
    assert!(snap.reset_pending);
    assert_eq!(snap.bindings[0].status, BindingStatus::Deactivated);
    assert_eq!(snap.bindings[0].score, None);
    assert_eq!(snap.bindings[0].last_recommended_turn, None);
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
    // Act
    let initial = env.run_prompt("p1", None, "optimize sql query")?;
    let initial_ctx = hook_frame(initial)?;
    env.clock.set(t0 + 2_000);
    let claimed = super::recovery::abandon_substantive_owner(
        &env.store,
        &env.session,
        2,
        t0_i64 + 2_000,
        true,
    )?;
    env.clock.set(t0 + 4_001);
    let ok_outcome = handle_user_prompt(
        &env.push_deps(),
        &prompt_req(&env.session, "p3-ok", "ok", t0_i64 + 4_001),
    );
    let posts = server.finish()?;
    // Assert
    assert_eq!(claimed, PromptOwnerOutcome::Claimed);
    assert_eq!(initial_ctx, required_for(&env, "sql-opt")?);
    assert_eq!(posts, 2);
    assert_eq!(ok_outcome, recommended(&["sql-opt"], SQL_FRAME));
    Ok(())
}

#[test]
fn r10_explicit_goal_change_discards_prior_task_focus_and_preserves_concurrent_touches()
-> TestResult {
    // Arrange
    let (entered, release, mut server) = run_noul_with_barrier_reply(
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
    let touch = move || -> TestResult {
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
    };
    // Act: explicit goal change discards prior-task bits (1<<3, 1<<4) while preserving concurrent (1<<1)!
    let mut goal_req = prompt_req(
        &env.session,
        "p-goal",
        "switch goal",
        i64::try_from(t0 + 2)?,
    );
    goal_req.reset_covered = true;
    let (first, ()) = server.concurrent(touch, || {
        Ok(handle_user_prompt(&env.push_deps(), &goal_req))
    })?;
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
    assert_eq!(first, recommended(&["sql-opt"], SQL_FRAME));
    assert_eq!(snap.focus.map(|f| f.strong()), Some(1 << 1));
    assert_eq!(snap.weak_touch_mask, 0);
    assert!(snap.has_material_delta);
    assert_eq!(follow_up, recommended(&[], ""));
    assert_eq!(posts, 2);
    Ok(())
}

macro_rules! invalid_config {
    ($case:ident, $url:expr, $pin:expr, $auth:expr, $kind:ident, $detail:literal) => {
        mod $case {
            use super::*;
            invalid_flag!(enabled, true, $url, $pin, $auth, $kind, $detail);
            invalid_flag!(disabled, false, $url, $pin, $auth, $kind, $detail);
        }
    };
}

macro_rules! invalid_flag {
    ($name:ident,$enabled:expr,$url:expr,$pin:expr,$auth:expr,$kind:ident,$detail:literal) => {
        #[test]
        fn $name() -> TestResult {
            use skill_issue_harness::{Response,mcp::McpServeError};
            // Arrange
            let (server, mut env) = CompositionEnv::build_idle(10_000,&[("sql-opt","SQL tuning")])?;
            env.config.scorer_enabled = $enabled;
            env.config.endpoint = SystemOneEndpointConfig::validate_new($url,$pin,$auth);
            let expected = ApplicationError::$kind($detail.into());
            // Act
            let startup = skill_issue_application::scoring::validate_startup_config(&env.config).err();
            let mcp = env.mcp_call("skill_status",json!({}),true).err()
                .ok_or("Unexpected successful MCP initialization")?.downcast::<McpServeError>()?;
            let hook = env.run_prompt("p-bad-cfg",None,"optimize sql")?;
            let posts = server.finish()?;
            // Assert
            assert_eq!(startup,Some(expected.clone()));
            assert!(matches!(*mcp,McpServeError::Startup(actual) if actual==expected));
            assert_eq!(hook,Response{exit_code:0, stdout:String::new(),
                stderr:"skill-issue: scorer configuration is unavailable or invalid\n".into()});
            assert_eq!(posts,0);
            Ok(())
        }
    };
}

const URL: &str = "https://scorer.example";
const PIN: &str = "systemone-2026-10";
invalid_config!(
    r13_empty_url,
    "",
    PIN,
    None,
    ScorerConfigInvalid,
    "SYSTEMONE_MODEL_URL must be non-empty without whitespace or control chars"
);
invalid_config!(
    r13_ftp,
    "ftp://scorer.example",
    PIN,
    None,
    ScorerConfigInvalid,
    "SYSTEMONE_MODEL_URL must use http:// or https://"
);
invalid_config!(
    r13_missing_pin,
    URL,
    "",
    None,
    ScorerModelPinMissing,
    "SYSTEMONE_MODEL_PIN is required"
);
invalid_config!(
    r13_floating_pin,
    URL,
    "latest",
    None,
    ScorerModelPinMissing,
    "SYSTEMONE_MODEL_PIN must not be floating: latest"
);
invalid_config!(
    r13_malformed_credential,
    URL,
    PIN,
    Some("test\nfixture"),
    ScorerConfigInvalid,
    "SYSTEMONE_API_KEY contains control characters"
);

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

fn run_502_vs_429_order(chunk0_slower: bool) -> TestResult<(PushOutcome, usize)> {
    let both = BoundedBarrier::new(2);
    let _guard = both.cancel_guard();
    let b_bg = Arc::clone(&both);
    let server = LoopbackServer::synchronized(
        vec![both.clone()],
        Arc::new(move |_seq, body| {
            if body.contains("\"type\":\"noul\"") {
                return Ok(HttpReply::status(404, r#"{"error":"no noul"}"#));
            }
            b_bg.wait()?;
            let is_chunk0 = body.contains("\"s0\"");
            if is_chunk0 == chunk0_slower {
                thread::sleep(Duration::from_millis(30));
            }
            Ok(if is_chunk0 {
                HttpReply::status(502, "bad gateway")
            } else {
                HttpReply {
                    status: 429,
                    headers: vec![("Retry-After", "10".into())],
                    body: String::new(),
                }
            })
        }),
    )?;
    let t0 = SystemClock.now_ms();
    let env = build_many_skills_env(31, t0, server.endpoint.clone())?;
    let out = handle_user_prompt(
        &env.push_deps(),
        &prompt_req(&env.session, "p-tie", "sql format", i64::try_from(t0)?),
    );
    Ok((out, server.finish()?))
}

#[test]
fn r24_chunk0_502_beats_chunk1_429_in_both_completion_orders() -> TestResult {
    // Act
    let chunk0_slower = run_502_vs_429_order(true)?;
    let chunk1_slower = run_502_vs_429_order(false)?;
    // Assert
    assert_eq!(chunk0_slower, (bad_gateway(), 3));
    assert_eq!(chunk1_slower, (bad_gateway(), 3));
    Ok(())
}
