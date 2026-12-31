//! Probes `P6`-`P9` and single-invariant `M02`, `M03`, `M09`, `M10`, `M13` checks (`R15`).

mod telemetry;

use std::{fs, path::Path, sync::Arc};

use rusqlite::Connection;
use serde_json::json;
use skill_issue_adapters::{
    clock::SystemClock, config::AppPaths, library_fs::ContainedLibraryFs,
    scorer_cache::SqliteScorerCache, sqlite_store::SqliteStore, systemone::SystemOneClient,
};
use skill_issue_application::{
    ApplicationError,
    admin::doctor::{DoctorDeps, DoctorDiagnostic, DoctorRequest, run_doctor_diagnostic},
    ports::{
        ClockPort, LifecycleCommitOutcome, LifecycleTransition, LoadStageOutcome, ScorerCachePort,
        SessionEventMeta, StateStorePort, SystemOneEndpointConfig,
    },
    scoring::key_builder::scope_digest_for_bound,
};
use skill_issue_domain::{
    governor::AbstractCacheKey,
    identity::host_turn_key,
    session::{
        BindingStatus, HarnessNamespace, MAX_FUTURE_SKEW_MS, PRUNE_HORIZON_MS,
        SESSION_RETIRE_TTL_MS, ScopeKey, SessionRef, TransitionOutcome,
    },
};

use crate::{
    CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_hook_context, decode_mcp_text,
    full_terminal, stage_commit, timeout_terminal,
};

fn doctor_probe(env: &CompositionEnv) -> TestResult<DoctorDiagnostic> {
    let deps = DoctorDeps {
        store: &env.store,
        config: &env.config,
        scorer: &SystemOneClient,
        clock: &SystemClock,
    };
    let request = DoctorRequest {
        project_root: env.session.scope.project_root.clone(),
        operation_id: "doctor-probe".into(),
        strict: false,
        probe_scorer: true,
        probe_mode: None,
    };
    Ok(run_doctor_diagnostic(&deps, &request)?)
}

#[test]
fn doctor_refuses_cleartext_hostnames_as_local_policy_before_sending() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| HttpReply::status(302, "")))?;
    let url = server.endpoint.base_url().replace("127.0.0.1", "localhost");
    let endpoint = SystemOneEndpointConfig::validate_new(&url, server.endpoint.model_pin(), None)?;
    let env = CompositionEnv::build(SystemClock.now_ms(), &[], endpoint)?;
    let db = Connection::open(env.store.path())?;

    // Act
    let result = doctor_probe(&env)?;
    let posts = server.finish()?;
    let kind: String = db.query_row("SELECT last_error_kind FROM circuit_breaker", [], |row| {
        row.get(0)
    })?;

    // Assert
    assert_eq!(posts, 0);
    assert_eq!(result.report.posts_sent, 0);
    assert!(matches!(
        result.failure,
        Some(ApplicationError::ScorerTransportPolicyDenied(_))
    ));
    assert_eq!(kind, "local_policy_denied");
    Ok(())
}

#[test]
fn doctor_redirect_records_one_post_and_the_received_http_class() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| HttpReply {
        status: 302,
        headers: vec![("Location", "/redirected".into())],
        body: String::new(),
    }))?;
    let env = CompositionEnv::build(SystemClock.now_ms(), &[], server.endpoint.clone())?;
    let db = Connection::open(env.store.path())?;

    // Act
    let result = doctor_probe(&env)?;
    let posts = server.finish()?;
    let stored: (String, u32, u32) = db.query_row(
        "SELECT b.last_error_kind, u.posts_sent, d.completed
         FROM circuit_breaker b JOIN operation_usage u USING (endpoint_key)
         JOIN endpoint_debits d USING (endpoint_key, operation_id)
         WHERE u.operation_kind = 'doctor_probe'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;

    // Assert
    assert_eq!(posts, 1);
    assert_eq!(result.report.posts_sent, 1);
    assert!(matches!(
        result.failure,
        Some(ApplicationError::ScorerTransportPolicyDenied(_))
    ));
    assert_eq!(stored, ("http_3xx".into(), 1, 1));
    Ok(())
}

#[test]
fn p6_replay_horizon_and_future_skew_rejected_before_prune_and_after_restart() -> TestResult {
    // Arrange
    let now = PRUNE_HORIZON_MS + 100_000;
    let (server, env) = CompositionEnv::build_idle(u64::try_from(now)?, &[])?;
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project/wt"),
        "time-check",
    )?;
    let start_at = |source: &str, ts: i64| {
        LifecycleTransition::Start(SessionEventMeta {
            session: target.clone(),
            source_id: source.into(),
            event_ts_ms: ts,
        })
    };
    // Act
    let ancient = env.store.apply_lifecycle(&start_at("old", 1))?;
    let exact_horizon = env.store.apply_lifecycle(&start_at("edge-old", 100_000))?;
    let future = env
        .store
        .apply_lifecycle(&start_at("fut", now + MAX_FUTURE_SKEW_MS + 1))?;
    let reopened = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let ancient_after_reopen = reopened.apply_lifecycle(&start_at("old-2", 50_000))?;
    let valid_edge = reopened.apply_lifecycle(&start_at("ok", now + MAX_FUTURE_SKEW_MS))?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(posts, 0);
    assert_eq!(ancient, LifecycleCommitOutcome::Rejected);
    assert_eq!(exact_horizon, LifecycleCommitOutcome::Rejected);
    assert_eq!(future, LifecycleCommitOutcome::Rejected);
    assert_eq!(ancient_after_reopen, LifecycleCommitOutcome::Rejected);
    assert_eq!(valid_edge, LifecycleCommitOutcome::Applied);
    Ok(())
}

#[test]
fn p7_trusted_clock_governs_receipt_and_timeout_boundaries() -> TestResult {
    // Arrange
    let (server, env) = CompositionEnv::build_idle(
        2_000,
        &[("sql-opt", "SQL tuning"), ("rust-opt", "Rust tuning")],
    )?;
    let sql = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing sql-opt")?;
    let rust = env
        .store
        .load_skill_record("/project", "rust-opt")?
        .ok_or("Missing rust-opt")?;
    let staged_sql = env.store.stage_load_request(&stage_commit(
        &env.session,
        &env.root,
        &sql,
        1,
        2_000,
        5_000,
    ))?;
    let staged_rust = env.store.stage_load_request(&stage_commit(
        &env.session,
        &env.root,
        &rust,
        2,
        2_000,
        5_000,
    ))?;
    // Act
    let future_receipt = env.store.apply_load_terminal_report(&full_terminal(
        &env.session,
        &sql,
        1,
        3_500,
        2_000,
    ))?;
    env.clock.set(5_000);
    let exact_timeout_rejected =
        env.store
            .apply_load_terminal_report(&timeout_terminal(&env.session, &rust, 2, 5_000))?;
    let exact_receipt_ok = env.store.apply_load_terminal_report(&full_terminal(
        &env.session,
        &sql,
        1,
        5_000,
        5_000,
    ))?;
    env.clock.set(5_001);
    let past_deadline_timeout =
        env.store
            .apply_load_terminal_report(&timeout_terminal(&env.session, &rust, 2, 5_001))?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(staged_sql, LoadStageOutcome::Staged);
    assert_eq!(staged_rust, LoadStageOutcome::Staged);
    assert_eq!(posts, 0);
    assert_eq!(future_receipt, TransitionOutcome::NoOp);
    assert_eq!(exact_timeout_rejected, TransitionOutcome::NoOp);
    assert_eq!(exact_receipt_ok, TransitionOutcome::Applied);
    assert_eq!(past_deadline_timeout, TransitionOutcome::Applied);
    Ok(())
}

#[test]
fn p8_mcp_load_pending_expires_on_status_blocks_late_callback_and_allows_retry() -> TestResult {
    // Arrange
    let (server, env) = CompositionEnv::build_idle(10_000, &[("sql-opt", "SQL tuning")])?;
    // Act
    let load1 =
        decode_mcp_text(&env.mcp_call("load_skill", json!({"skill_id": "sql-opt"}), true)?)?;
    env.clock.set(15_001);
    let status = decode_mcp_text(&env.mcp_call("skill_status", json!({}), true)?)?;
    let sql = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing sql-opt")?;
    let late = env.store.apply_load_terminal_report(&full_terminal(
        &env.session,
        &sql,
        101,
        14_000,
        15_001,
    ))?;
    let retry =
        decode_mcp_text(&env.mcp_call("load_skill", json!({"skill_id": "sql-opt"}), true)?)?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(posts, 0);
    assert_eq!(load1["delivery_state"], "load_requested");
    assert_eq!(status["session"]["skills"][0]["delivery_state"], "unknown");
    assert_eq!(late, TransitionOutcome::NoOp);
    assert_eq!(retry["delivery_state"], "load_requested");
    Ok(())
}

#[test]
fn p9_and_m10_injective_scope_and_session_keys_isolate_colon_collisions() -> TestResult {
    // Arrange
    let a = SessionRef::try_root(HarnessNamespace::Codex, ScopeKey::new("/repo:x", "y"), "s1")?;
    let b = SessionRef::try_root(HarnessNamespace::Codex, ScopeKey::new("/repo", "x:y"), "s1")?;
    let dir = tempfile::tempdir()?;
    let cache = SqliteScorerCache::new(dir.path().join("scores.sqlite3"));
    let make_key = |scope: String| AbstractCacheKey {
        schema_version: 2,
        endpoint_key: "ep".into(),
        model_pin: "pin".into(),
        policy_revision: 1,
        scope_digest: scope,
        catalog_fingerprint: "rev:1".into(),
        mode: "noul".into(),
        template_revision: 1,
        rendered_state: "state".into(),
        ordered_candidates: Vec::new(),
        authorized_request_bodies: Vec::new(),
        choice_groups: Vec::new(),
    };
    // Act
    let digest_a = scope_digest_for_bound(&a);
    let digest_b = scope_digest_for_bound(&b);
    let batch_a = cache.batch_key_digest(&make_key(digest_a.clone()));
    let batch_b = cache.batch_key_digest(&make_key(digest_b.clone()));
    // Assert
    assert_ne!(digest_a, digest_b);
    assert_ne!(batch_a, batch_b);
    Ok(())
}

#[test]
fn m03_and_m09_topic_reset_deactivates_prior_recommendation_and_encodes_verified_host_turn_key()
-> TestResult {
    // Arrange
    let handler = Arc::new(|seq: usize, _body: &str| {
        if seq == 0 {
            HttpReply::ok_json(
                r#"{"answers":{"s0":{"type":"noul","noul":0.85},"s1":{"type":"noul","noul":0.10}}}"#,
            )
        } else {
            HttpReply::ok_json(
                r#"{"answers":{"s0":{"type":"noul","noul":0.10},"s1":{"type":"noul","noul":0.85}}}"#,
            )
        }
    });
    let t0 = SystemClock.now_ms();
    let server = LoopbackServer::start(handler)?;
    let mut env = CompositionEnv::build(
        t0,
        &[
            ("alpha", "alpha database tuning"),
            ("beta", "beta graphics shaders"),
        ],
        server.endpoint.clone(),
    )?;
    env.config.cache_ttl_ms = 0;
    // Act
    let first = env.run_prompt("p1", Some("host/turn+1"), "tune alpha database")?;
    let first_ctx = decode_hook_context(&first)?;
    let duplicate_host = env.run_prompt("p1-conflict", Some("host/turn+1"), "other prompt")?;
    env.clock.set(t0 + 5_000);
    let second = env.run_prompt("p2", None, "render beta graphics shaders")?;
    let second_ctx = decode_hook_context(&second)?;
    let posts = server.finish()?;
    let db = Connection::open(env.store.path())?;
    let turn_keys: Vec<String> = db
        .prepare("SELECT turn_key FROM verdict_ledger ORDER BY turn_seq")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 5_001)?
        .ok_or("Missing snapshot")?;
    let alpha_binding = snap
        .bindings
        .iter()
        .find(|b| b.key.skill_id == "alpha")
        .ok_or("Missing alpha binding")?;
    let expected_host = host_turn_key("host/turn+1").ok_or("Expected host turn key")?;
    // Assert
    assert_eq!(
        first_ctx,
        env.with_token(
            &env.session,
            "Relevant skills:\n- Required: alpha \u{2014} alpha\nLoad with load_skill(skill_id).\n"
        )?
    );
    assert_eq!(duplicate_host, skill_issue_harness::Response::default());
    assert_eq!(
        second_ctx,
        env.with_token(
            &env.session,
            "Relevant skills:\n- Required: beta \u{2014} beta\nLoad with load_skill(skill_id).\n"
        )?
    );
    assert_eq!(posts, 2);
    assert_eq!(turn_keys.len(), 2);
    assert_eq!(turn_keys[0], expected_host);
    assert!(turn_keys[1].starts_with("syn:"));
    assert_eq!(alpha_binding.status, BindingStatus::Deactivated);
    assert_eq!(alpha_binding.last_recommended_turn, None);
    assert!(!alpha_binding.reentry_armed);
    Ok(())
}

#[test]
fn m02_retire_rejects_active_session_until_idle_ttl_elapses() -> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let t0_i64 = i64::try_from(t0)?;
    let (server, env) = CompositionEnv::build_idle(t0, &[("alpha", "alpha database tuning")])?;
    // Act
    let early_retire =
        env.store
            .apply_lifecycle(&LifecycleTransition::Retire(SessionEventMeta {
                session: env.session.clone(),
                source_id: "ret-early".into(),
                event_ts_ms: t0_i64 + 5_000,
            }))?;
    let expire_at = t0_i64 + SESSION_RETIRE_TTL_MS;
    env.clock.set(u64::try_from(expire_at)?);
    let valid_retire =
        env.store
            .apply_lifecycle(&LifecycleTransition::Retire(SessionEventMeta {
                session: env.session.clone(),
                source_id: "ret-ok".into(),
                event_ts_ms: expire_at,
            }))?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(posts, 0);
    assert_eq!(early_retire, LifecycleCommitOutcome::Rejected);
    assert_eq!(valid_retire, LifecycleCommitOutcome::Applied);
    Ok(())
}

fn app_paths(dir: &Path, data: &Path, cache: &Path, backups: &Path) -> AppPaths {
    AppPaths {
        config_file: dir.join("config.toml"),
        aliases_file: dir.join("aliases.toml"),
        state_db: data.join("state.db"),
        data_dir: data.to_path_buf(),
        backups_dir: backups.to_path_buf(),
        cache_dir: cache.to_path_buf(),
        global_skill_root: dir.join(".agents"),
    }
}

#[test]
fn m13_storage_separation_refuses_overlapping_or_nested_cache_directories() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    let nested_backups = cache.join("backups");
    fs::create_dir_all(&data)?;
    fs::create_dir_all(&cache)?;
    let bad_equal = app_paths(dir.path(), &cache, &cache, &data.join("backups"));
    let bad_nested = app_paths(dir.path(), &data, &cache, &nested_backups);
    let win_sibling = app_paths(
        dir.path(),
        &data,
        &data.join("cache"),
        &data.join("backups"),
    );
    // Act
    let equal_res = bad_equal.validate_storage_separation();
    let nested_res = bad_nested.validate_storage_separation();
    let sibling_res = win_sibling.validate_storage_separation();
    let lfs_inside_cache =
        ContainedLibraryFs::new(Vec::new(), &nested_backups)?.with_cache_dir(&cache);
    // Assert
    assert!(equal_res.is_err());
    assert!(nested_res.is_err());
    assert!(sibling_res.is_ok());
    assert!(lfs_inside_cache.is_err());
    Ok(())
}
