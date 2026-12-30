use rusqlite::Connection;
use skill_issue_adapters::{clock::SystemClock, sqlite_store::SqliteStore};
use skill_issue_application::{
    ports::{
        ClaimPromptOwnerRequest, ClockPort, LoadStageOutcome, PromptOwnerOutcome,
        ReservePromptRequest, StateStorePort,
    },
    push::{PushOutcome, PushRecommendation, handle_user_prompt},
};
use skill_issue_domain::{
    governor::SkipReason,
    session::{BindingStatus, SessionRef, TransitionOutcome},
};
use skill_issue_harness::Response;
use std::sync::Arc;

use super::{hook_frame, required_for};
use crate::{
    CompositionEnv, HttpReply, LoopbackServer, TestResult, full_terminal, prompt_req, stage_commit,
};

fn live() -> TestResult<(LoopbackServer, CompositionEnv, u64)> {
    let server = LoopbackServer::start(Arc::new(|_, _| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.95}}}"#)
    }))?;
    let now = SystemClock.now_ms();
    let env = CompositionEnv::build(now, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    Ok((server, env, now))
}

pub(super) fn abandon_substantive_owner(
    store: &SqliteStore,
    session: &SessionRef,
    turn_seq: u64,
    at: i64,
    reset_pending: bool,
) -> TestResult<PromptOwnerOutcome> {
    store.reserve_and_claim_prompt(&ReservePromptRequest {
        session: session.clone(),
        prompt_id: "abandoned".into(),
        host_turn_id: None,
        owner_token: "dead-owner".into(),
        request_digest: "dig-abandoned".into(),
        event_ts_ms: at,
        substantive: true,
        reset_pending,
    })?;
    let claimed = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: session.clone(),
        prompt_id: "abandoned".into(),
        turn_seq,
        catalog_revision: 1,
        owner_token: "dead-owner".into(),
        owner_lease_ms: 2_000,
        substantive: true,
        reset_pending,
        event_ts_ms: at,
    })?;
    Ok(claimed)
}

fn pending(
    env: &CompositionEnv,
    now: u64,
) -> TestResult<skill_issue_application::ports::LoadStageCommit> {
    let sql = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing sql-opt")?;
    let at = i64::try_from(now)?;
    Ok(stage_commit(
        &env.session,
        &env.root,
        &sql,
        33,
        at,
        at + 1_000,
    ))
}

fn durable_decision(env: &CompositionEnv) -> TestResult<(String, String)> {
    Ok(Connection::open(env.store.path())?.query_row(
        "SELECT delivery_state, status FROM session_skill_states JOIN verdict_ledger USING(session_pk)",
        [], |r| Ok((r.get(0)?,r.get(1)?)))?)
}

#[test]
fn r25_at_deadline_the_hook_still_suppresses_a_pending_load() -> TestResult {
    // Arrange
    let (server, env, now) = live()?;
    let stage = pending(&env, now)?;
    // Act
    let staged = env.store.stage_load_request(&stage)?;
    env.clock.set(now + 1_000);
    let hook = env.run_prompt("at-deadline", None, "optimize sql query")?;
    let decision = durable_decision(&env)?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert_eq!(hook, Response::default());
    assert_eq!(
        decision,
        ("load_requested".into(), "no_skill_needed".into())
    );
    assert_eq!(posts, 1);
    Ok(())
}

#[test]
fn r25_first_hook_one_ms_overdue_recommends_before_any_read_and_rejects_late_success() -> TestResult
{
    // Arrange
    let (server, env, now) = live()?;
    let stage = pending(&env, now)?;
    let row = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing sql-opt")?;
    let later = stage.slot.deadline_ms + 1;
    let terminal = full_terminal(&env.session, &row, 33, later, later);
    // Act
    let staged = env.store.stage_load_request(&stage)?;
    env.clock.set(now + 1_001);
    let hook = env.run_prompt("overdue", None, "optimize sql query")?;
    let decision = durable_decision(&env)?;
    let late = env.store.apply_load_terminal_report(&terminal)?;
    let after = durable_decision(&env)?;
    let posts = server.finish()?;
    let frame = hook_frame(hook)?;
    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert_eq!(decision, ("recommended".into(), "scored".into()));
    assert_eq!(frame, required_for(&env, "sql-opt")?);
    assert_eq!(late, TransitionOutcome::NoOp);
    assert_eq!(after, decision);
    assert_eq!(posts, 1);
    Ok(())
}

#[test]
fn r08_current_abandoned_reset_expires_recommendations_after_eight_days() -> TestResult {
    // Arrange
    let (server, env, now) = live()?;
    let at = i64::try_from(now)?;
    let idle = now + 8 * 86_400_000;
    // Act
    let first = hook_frame(env.run_prompt("first", None, "optimize sql query")?)?;
    env.clock.set(now + 2_000);
    let claimed = abandon_substantive_owner(&env.store, &env.session, 2, at + 2_000, true)?;
    env.clock.set(idle);
    let reopened = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let snap = reopened
        .load_session_snapshot(&env.session, idle)?
        .ok_or("Missing session")?;
    let binding = &snap.bindings[0];
    let posts = server.finish()?;
    // Assert
    assert_eq!(first, required_for(&env, "sql-opt")?);
    assert_eq!(claimed, PromptOwnerOutcome::Claimed);
    assert_eq!(snap.last_applied_turn_seq, 2);
    assert!(snap.reset_pending);
    assert_eq!(snap.anchor.map(|a| a.unresolved_substantive), Some(true));
    assert_eq!(binding.status, BindingStatus::Deactivated);
    assert_eq!(binding.score, None);
    assert_eq!(binding.last_recommended_turn, None);
    assert!(!binding.reentry_armed);
    assert_eq!(posts, 1);
    Ok(())
}

#[test]
fn expired_substantive_owner_without_reset_preserves_the_recommendation() -> TestResult {
    // Arrange
    let (server, env, now) = live()?;
    let at = i64::try_from(now)?;
    let expired = now + 4_001;
    // Act
    let first = hook_frame(env.run_prompt("first", None, "optimize sql query")?)?;
    let before = env
        .store
        .load_session_snapshot(&env.session, now)?
        .ok_or("Missing initial session")?;
    env.clock.set(now + 2_000);
    let claimed = abandon_substantive_owner(&env.store, &env.session, 2, at + 2_000, false)?;
    env.clock.set(expired);
    let reopened = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let after = reopened
        .load_session_snapshot(&env.session, expired)?
        .ok_or("Missing recovered session")?;
    let binding = after.bindings.first().ok_or("Missing recommendation")?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(first, required_for(&env, "sql-opt")?);
    assert_eq!(claimed, PromptOwnerOutcome::Claimed);
    assert_eq!(after.last_applied_turn_seq, 2);
    assert_eq!(after.anchor.map(|a| a.unresolved_substantive), Some(true));
    assert!(!after.reset_pending);
    assert_eq!(after.bindings, before.bindings);
    assert_eq!(after.bindings.len(), 1);
    assert_eq!(binding.status, BindingStatus::Recommended);
    assert_eq!(
        binding.score.map(|s| (s.score_bps, s.ema_bps)),
        Some((9_500, 9_500))
    );
    assert_eq!(binding.last_recommended_turn, Some(1));
    assert_eq!(posts, 1);
    Ok(())
}

fn verdicts(db: &Connection) -> TestResult<Vec<(u64, String, String)>> {
    Ok(db
        .prepare("SELECT turn_seq, status, required_json FROM verdict_ledger ORDER BY turn_seq")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?)
}

#[test]
fn r26_superseded_owner_cannot_invalidate_a_newer_cached_turn_on_reopen() -> TestResult {
    // Arrange
    let (server, mut env, now) = live()?;
    let at = i64::try_from(now)?;
    let db = Connection::open(env.store.path())?;
    let mut req = prompt_req(&env.session, "newer", "optimize sql query", at + 2_001);
    req.explicit_reask = true;
    // Act
    let first = hook_frame(env.run_prompt("first", None, "optimize sql query")?)?;
    env.clock.set(now + 2_000);
    let claimed = abandon_substantive_owner(&env.store, &env.session, 2, at + 2_000, true)?;
    env.clock.set(now + 2_001);
    let newer = handle_user_prompt(&env.push_deps(), &req);
    let before = env
        .store
        .load_session_snapshot(&env.session, now + 2_001)?
        .ok_or("Missing session")?;
    let ledger = verdicts(&db)?;
    env.clock.set(now + 4_001);
    env.store = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let after = env
        .store
        .load_session_snapshot(&env.session, now + 4_001)?
        .ok_or("Missing session")?;
    let recovered = verdicts(&db)?;
    let retired: (bool, Option<String>, Option<i64>) = db.query_row(
        "SELECT finalized, scorer_owner, owner_expires_ms FROM turn_reservations WHERE turn_seq=2",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let ack = handle_user_prompt(
        &env.push_deps(),
        &prompt_req(&env.session, "ack", "ok", at + 4_001),
    );
    let posts = server.finish()?;
    // Assert
    assert_eq!(first, required_for(&env, "sql-opt")?);
    assert_eq!(claimed, PromptOwnerOutcome::Claimed);
    assert_eq!(
        newer,
        PushOutcome::Recommended(PushRecommendation {
            mode: "noul",
            required_ids: vec!["sql-opt".into()],
            optional_ids: vec![],
            frame:
                "Relevant skills:\n- Required: sql-opt — sql-opt\nLoad with load_skill(skill_id).\n"
                    .into(),
            from_cache: true,
            partial_batch: false,
            cache_write_degraded: false,
            posts_sent: 0,
        })
    );
    assert_eq!(before.last_applied_turn_seq, 3);
    assert_eq!(
        before.anchor.as_ref().map(|a| a.unresolved_substantive),
        Some(false)
    );
    assert!(!before.reset_pending);
    assert_eq!(after, before);
    assert_eq!(retired, (true, None, None));
    assert_eq!(recovered, ledger);
    assert_eq!(ack, PushOutcome::Skipped(SkipReason::StableAck));
    assert_eq!(posts, 1);
    Ok(())
}

#[test]
fn r08_long_idle_reset_preserves_delivery_and_an_unexpired_load() -> TestResult {
    // Arrange
    let now = SystemClock.now_ms();
    let at = i64::try_from(now)?;
    let idle = now + 8 * 86_400_000;
    let (server, env) = CompositionEnv::build_idle(now, &[("alpha", "alpha"), ("beta", "beta")])?;
    let alpha = env
        .store
        .load_skill_record("/project", "alpha")?
        .ok_or("Missing alpha")?;
    let beta = env
        .store
        .load_skill_record("/project", "beta")?
        .ok_or("Missing beta")?;
    let first = stage_commit(&env.session, &env.root, &alpha, 11, at, at + 1_000);
    let second = stage_commit(
        &env.session,
        &env.root,
        &beta,
        12,
        at,
        i64::try_from(idle)? + 1,
    );
    let receipt = full_terminal(&env.session, &alpha, 11, at, at);
    // Act
    let a = env.store.stage_load_request(&first)?;
    let delivery = env.store.apply_load_terminal_report(&receipt)?;
    let b = env.store.stage_load_request(&second)?;
    let claimed = abandon_substantive_owner(&env.store, &env.session, 1, at, true)?;
    env.clock.set(idle);
    let reopened = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let snap = reopened
        .load_session_snapshot(&env.session, idle)?
        .ok_or("Missing session")?;
    let posts = server.finish()?;
    // Assert
    assert_eq!((a, b), (LoadStageOutcome::Staged, LoadStageOutcome::Staged));
    assert_eq!(delivery, TransitionOutcome::Applied);
    assert_eq!(claimed, PromptOwnerOutcome::Claimed);
    assert!(snap.reset_pending);
    assert_eq!(snap.last_applied_turn_seq, 1);
    assert_eq!(snap.bindings.len(), 2);
    assert_eq!(snap.bindings[0].key, alpha.key);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    assert_eq!(snap.bindings[1].key, beta.key);
    assert_eq!(
        snap.bindings[1].status,
        BindingStatus::LoadPending(second.slot)
    );
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn r14_a_failed_send_keeps_its_debounce_mark_after_reopen() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| HttpReply::status(502, "gateway")))?;
    let now = SystemClock.now_ms();
    let at = i64::try_from(now)?;
    let mut env =
        CompositionEnv::build(now, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let first = prompt_req(&env.session, "first", "optimize sql query", at);
    let again = prompt_req(&env.session, "second", "optimize sql query", at + 1);
    // Act
    let failed = handle_user_prompt(&env.push_deps(), &first);
    env.clock.set(now + 1);
    env.store = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let mark = env
        .store
        .load_debounce_mark(&env.session)?
        .ok_or("Missing admission")?;
    let repeated = handle_user_prompt(&env.push_deps(), &again);
    let posts = server.finish()?;
    // Assert
    assert_eq!(
        failed,
        PushOutcome::Degraded {
            reason: "transport",
            detail: "HTTP 502: SystemOne returned HTTP 502".into()
        }
    );
    assert_eq!(mark.admitted_ms, now);
    assert_eq!(mark.generation, 1);
    assert_eq!(repeated, PushOutcome::Skipped(SkipReason::Debounced));
    assert_eq!(posts, 1);
    Ok(())
}
