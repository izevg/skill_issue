//! Probes `P1`-`P5` and `M01`: choice sentinels, zero prompt retention, dead owner recovery,
//! generation-fenced debits, and active scoped winner shadowing (`R15`, `R17`).

#[path = "../support/sidecar.rs"]
mod sidecar;

use std::{fs, num::NonZeroU32, sync::Arc};

use rusqlite::Connection;
use serde_json::{Value, json};
use skill_issue_adapters::{
    clock::SystemClock, library_fs::ContainedLibraryFs, sqlite_store::SqliteStore,
};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{
        BreakerFence, ClaimPromptOwnerRequest, ClockPort, DebitSessionFence, LifecycleTransition,
        LoadStageOutcome, PermitAdmission, PostDebitRequest, PromptOwnerOutcome,
        ReservePromptRequest, RootKind, ScopedSkillRoot, SessionEventMeta, StateStorePort,
    },
};
use skill_issue_domain::{
    breaker::BreakerState,
    governor::{
        GrantRequest, InvocationConfig, InvocationProfile, OperationScope, PostLimit, SkipReason,
    },
    session::{BindingStatus, HarnessNamespace, ScopeKey, SessionRef, TransitionOutcome},
};

use crate::{
    CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_hook_context, decode_mcp_text,
    full_terminal, stage_commit,
};

fn reserve_and_claim(
    store: &SqliteStore,
    session: &SessionRef,
    prompt_id: &str,
    turn_seq: u64,
    owner: &str,
    at: i64,
) -> TestResult {
    store.reserve_and_claim_prompt(&ReservePromptRequest {
        session: session.clone(),
        prompt_id: prompt_id.into(),
        host_turn_id: None,
        request_digest: format!("dig-{prompt_id}"),
        event_ts_ms: at,
        substantive: true,
        reset_pending: true,
        owner_token: owner.into(),
    })?;
    let outcome = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: session.clone(),
        prompt_id: prompt_id.into(),
        turn_seq,
        catalog_revision: 1,
        owner_token: owner.into(),
        owner_lease_ms: 2_000,
        substantive: true,
        reset_pending: true,
        event_ts_ms: at,
    })?;
    if outcome != PromptOwnerOutcome::Claimed {
        return Err(format!("Expected Claimed, got {outcome:?}").into());
    }
    Ok(())
}

fn prompt_debit(
    endpoint_key: &str,
    session: &SessionRef,
    prompt_id: &str,
    owner_token: &str,
    now_ms: u64,
) -> PostDebitRequest {
    PostDebitRequest {
        endpoint_key: endpoint_key.into(),
        fence: BreakerFence::capture(&BreakerState::closed()),
        session_fence: DebitSessionFence::PromptTurn {
            session: session.clone(),
            prompt_id: prompt_id.into(),
            turn_seq: 1,
            owner_token: owner_token.into(),
        },
        required_posts: 1,
        debounce: None,
        grant: GrantRequest {
            scope: OperationScope::PromptTurn {
                session_id: session.key.canonical_session_id(),
                turn_seq: 1,
            },
            now_ms,
            retry_until_ms: 0,
            breaker_allowed: true,
            deadline_ms: now_ms + 5_000,
            durable_available: true,
            config: InvocationConfig {
                profile: InvocationProfile::Adaptive,
                max_posts_per_turn: PostLimit::AtMost(NonZeroU32::MIN.saturating_add(5)),
                max_posts_per_minute: PostLimit::AtMost(NonZeroU32::MIN.saturating_add(11)),
                max_posts_per_session: PostLimit::AtMost(NonZeroU32::MIN.saturating_add(59)),
                debounce_ms: 0,
                cache_ttl_ms: 0,
            },
        },
    }
}

fn extract_skill_ids(payload: &Value) -> TestResult<Vec<String>> {
    let items = payload["results"]
        .as_array()
        .ok_or("missing results array")?;
    items
        .iter()
        .map(|row| {
            row["skill_id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "missing skill_id in search result".into())
        })
        .collect()
}

#[test]
fn p1_choice_sentinel_joins_all_candidates_across_hook_and_mcp_live_and_cached() -> TestResult {
    // Arrange
    let handler = Arc::new(|_seq: usize, body: &str| {
        if body.contains("\"type\":\"noul\"") {
            HttpReply::status(404, r#"{"error":"no noul"}"#)
        } else {
            HttpReply::ok_json(
                r#"{"answers":{"skills":{"type":"choice","choice":{"s0":0.90,"s1":0.50,"s2":0.30,"__none__":0.50}}}}"#,
            )
        }
    });
    let t0 = SystemClock.now_ms();
    let server = LoopbackServer::start(handler)?;
    let env = CompositionEnv::build(
        t0,
        &[
            ("alpha", "alpha formatting"),
            ("beta", "beta formatting"),
            ("gamma", "gamma formatting"),
        ],
        server.endpoint.clone(),
    )?;
    // Act
    let live_hook = env.run_prompt("p1", None, "help format tables")?;
    let hook_ctx = decode_hook_context(&live_hook)?;
    env.clock.set(t0 + 2_000);
    let live_mcp = decode_mcp_text(&env.mcp_call(
        "search_skills",
        json!({"query": "formatting", "limit": 10}),
        true,
    )?)?;
    let cached_mcp = decode_mcp_text(&env.mcp_call(
        "search_skills",
        json!({"query": "formatting", "limit": 10}),
        true,
    )?)?;
    let live_ids = extract_skill_ids(&live_mcp)?;
    let cached_ids = extract_skill_ids(&cached_mcp)?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(
        hook_ctx,
        env.with_token(
            &env.session,
            "Relevant skills:\n- Optional: alpha \u{2014} alpha\nLoad with load_skill(skill_id).\n"
        )?
    );
    assert_eq!(live_mcp["method"], "choice");
    assert_eq!(cached_mcp["method"], "choice");
    assert_eq!(live_ids, ["alpha"]);
    assert_eq!(cached_ids, ["alpha"]);
    assert_eq!(posts, 5);
    Ok(())
}

#[test]
fn p2_zero_durable_prompt_retention_across_db_and_wal() -> TestResult {
    // Arrange
    let marker = "AUDITMARKER_NEVER_PERSIST_94827";
    let handler = Arc::new(|_seq: usize, _body: &str| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
    });
    let t0 = SystemClock.now_ms();
    let server = LoopbackServer::start(handler)?;
    let mut env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    env.config.cache_ttl_ms = 0;
    env.config.debounce_ms = 60_000;
    // Act
    let first = env.run_prompt("p1", None, &format!("optimize query {marker}"))?;
    let first_ctx = decode_hook_context(&first)?;
    env.clock.set(t0 + 500);
    let debounced = env.run_prompt("p2", None, &format!("optimize query {marker}"))?;
    let posts = server.finish()?;
    let db_path = env.store.path().to_path_buf();
    let live_wal = sidecar::read_if_present(&db_path, "-wal")?;
    let conn = Connection::open(&db_path)?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    drop(conn);
    let db_bytes = fs::read(&db_path)?;
    let wal_after = sidecar::read_if_present(&db_path, "-wal")?;
    let shm_after = sidecar::read_if_present(&db_path, "-shm")?;
    let needle = marker.as_bytes();
    // Assert
    assert_eq!(
        first_ctx,
        env.with_token(
            &env.session,
            "Relevant skills:\n- Required: sql-opt \u{2014} sql-opt\nLoad with load_skill(skill_id).\n"
        )?
    );
    assert_eq!(debounced.stdout, "");
    assert_eq!(posts, 1);
    assert!(!live_wal.windows(needle.len()).any(|w| w == needle));
    assert!(!db_bytes.windows(needle.len()).any(|w| w == needle));
    assert!(!wal_after.windows(needle.len()).any(|w| w == needle));
    assert!(!shm_after.windows(needle.len()).any(|w| w == needle));
    Ok(())
}

#[test]
fn p3_dead_owner_reaps_after_expiry_without_refunding_debits() -> TestResult {
    // Arrange
    let handler = Arc::new(|_seq: usize, _body: &str| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.85}}}"#)
    });
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let server = LoopbackServer::start(handler)?;
    let ep_id = server.endpoint.canonical_identity().to_owned();
    let env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    reserve_and_claim(&env.store, &env.session, "crashed-p1", 1, "dead", t0_i64)?;
    let debit = env.store.admit_and_consume_post_permit(&prompt_debit(
        &ep_id,
        &env.session,
        "crashed-p1",
        "dead",
        t0,
    ))?;
    // Act
    env.clock.set(t0 + 2_001);
    let reopened = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let next_resp = env.run_prompt("live-p2", None, "optimize sql query")?;
    let next_ctx = decode_hook_context(&next_resp)?;
    let posts = server.finish()?;
    let db = Connection::open(reopened.path())?;
    let debits: u64 = db.query_row("SELECT COUNT(*) FROM endpoint_debits", [], |r| r.get(0))?;
    let reason: String = db.query_row(
        "SELECT reason FROM verdict_ledger WHERE turn_seq = 1",
        [],
        |r| r.get(0),
    )?;
    // Assert
    assert!(matches!(debit, PermitAdmission::Admitted(_)));
    assert_eq!(reason, "deadline_expired");
    assert_eq!(debits, 2);
    assert_eq!(posts, 1);
    assert_eq!(
        next_ctx,
        env.with_token(
            &env.session,
            "Relevant skills:\n- Required: sql-opt \u{2014} sql-opt\nLoad with load_skill(skill_id).\n"
        )?
    );
    Ok(())
}

#[test]
fn p4_pre_compact_generation_debit_rejected_even_when_turn_seq_matches() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| HttpReply::status(500, "unused")))?;
    let ep_id = server.endpoint.canonical_identity().to_owned();
    let env = CompositionEnv::build(
        10_000,
        &[("sql-opt", "SQL tuning")],
        server.endpoint.clone(),
    )?;
    let gen1 = env.session.clone();
    reserve_and_claim(&env.store, &gen1, "g1-p1", 1, "tok", 10_000)?;
    env.store.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: gen1.clone(),
            source_id: "cmp-1".into(),
            event_ts_ms: 10_005,
        },
        expected_gen: 1,
    })?;
    let gen2 = gen1.with_generation(2);
    reserve_and_claim(&env.store, &gen2, "g2-p1", 1, "tok", 10_010)?;
    // Act
    let stale = env
        .store
        .admit_and_consume_post_permit(&prompt_debit(&ep_id, &gen1, "g1-p1", "tok", 10_011))?;
    let posts = server.finish()?;
    let db = Connection::open(env.store.path())?;
    let debits: u64 = db.query_row("SELECT COUNT(*) FROM endpoint_debits", [], |r| r.get(0))?;
    // Assert
    assert_eq!(stale, PermitAdmission::Denied(SkipReason::BreakerDenied));
    assert_eq!(debits, 0);
    assert_eq!(posts, 0);
    Ok(())
}

fn shadow_with_project_root(env: &CompositionEnv) -> TestResult {
    let proj_dir = env.dir.path().join("proj-root");
    fs::create_dir_all(proj_dir.join("format"))?;
    fs::write(
        proj_dir.join("format/SKILL.md"),
        "---\nname: format\ndescription: project formatter\nkeywords: [format]\n---\nProject body\n",
    )?;
    let proj_root = ScopedSkillRoot {
        scope_root_id: "project:main".into(),
        scope_kind: RootKind::Project,
        project_key: Some("/project".into()),
        root_path: proj_dir.to_str().ok_or("Non-UTF-8 path")?.into(),
        priority: 100,
        portable_namespace: None,
    };
    let roots = vec![env.root.clone(), proj_root];
    let lfs = ContainedLibraryFs::new(roots.clone(), env.dir.path().join("data/backups"))?
        .with_cache_dir(env.dir.path().join("cache"))?;
    index_library(
        &IndexDeps {
            store: &env.store,
            fs: &lfs,
        },
        &roots,
    )?;
    Ok(())
}

fn start_other_project(env: &CompositionEnv) -> TestResult<SessionRef> {
    let other = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/other-project", "/other-project"),
        "other-1",
    )?;
    env.store
        .apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
            session: other.clone(),
            source_id: "init-other".into(),
            event_ts_ms: 10_000,
        }))?;
    Ok(other)
}

#[test]
fn p5_and_m01_scoped_shadowing_invalidates_pending_load_and_inactive_falls_back() -> TestResult {
    // Arrange
    let (server, env) = CompositionEnv::build_idle(10_000, &[("format", "global formatter")])?;
    let other = start_other_project(&env)?;
    let global_rec = env
        .store
        .load_skill_record("/project", "format")?
        .ok_or("Missing global record")?;
    let staged_a = env.store.stage_load_request(&stage_commit(
        &env.session,
        &env.root,
        &global_rec,
        11,
        10_001,
        20_000,
    ))?;
    let staged_b = env.store.stage_load_request(&stage_commit(
        &other,
        &env.root,
        &global_rec,
        12,
        10_001,
        20_000,
    ))?;
    // Act
    shadow_with_project_root(&env)?;
    env.clock.set(10_005);
    let shadowed_term = env.store.apply_load_terminal_report(&full_terminal(
        &env.session,
        &global_rec,
        11,
        10_005,
        10_005,
    ))?;
    let unaffected_term = env.store.apply_load_terminal_report(&full_terminal(
        &other,
        &global_rec,
        12,
        10_005,
        10_005,
    ))?;
    env.clock.set(10_006);
    Connection::open(env.store.path())?.execute(
        "UPDATE skills SET is_active = 0 WHERE scope_root_id = 'project:main'",
        [],
    )?;
    let snap_a = env
        .store
        .load_session_snapshot(&env.session, 10_006)?
        .ok_or("Missing A")?;
    let snap_b = env
        .store
        .load_session_snapshot(&other, 10_006)?
        .ok_or("Missing B")?;
    let eligible_after = env.store.list_eligible_skills("/project")?;
    let fts_after = env
        .store
        .query_lexical_candidates("/project", "formatter")?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(staged_a, LoadStageOutcome::Staged);
    assert_eq!(staged_b, LoadStageOutcome::Staged);
    assert_eq!(shadowed_term, TransitionOutcome::NoOp);
    assert_eq!(unaffected_term, TransitionOutcome::Applied);
    assert_eq!(snap_a.bindings[0].status, BindingStatus::Deactivated);
    assert_eq!(snap_b.bindings[0].status, BindingStatus::Delivered);
    assert_eq!(eligible_after[0].key.scope_root_id, "global");
    assert_eq!(fts_after[0].record.key.scope_root_id, "global");
    assert_eq!(posts, 0);
    Ok(())
}
