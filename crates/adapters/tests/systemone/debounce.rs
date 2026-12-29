use std::{
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use skill_issue_adapters::{
    clock::SystemClock, config::CentralConfig, scorer_cache::SqliteScorerCache,
    sqlite_store::SqliteStore,
};
use skill_issue_application::{
    ApplicationError,
    ports::{
        BreakerFence, BreakerFinalizeRequest, ClockPort, ConfigPort, DebitSessionFence,
        EndpointPrivacyPolicy, GlobalConfig, LifecycleTransition, PermitAdmission,
        PostDebitRequest, SessionEventMeta, StateStorePort, SystemOneEndpointConfig,
    },
    scoring::{
        BatchRequest, BatchRunError, ScoringDeps,
        key_builder::{pack_approved_state, scope_digest_for_bound},
        run_scored_batch,
    },
};
use skill_issue_domain::{
    breaker::{BreakerMode, BreakerParams, CompletionOutcome},
    governor::{
        GrantRequest, InvocationConfig, OperationScope, PostLimit, ProjectInvocationOverride,
        SkipReason,
    },
    session::{HarnessNamespace, ScopeKey, SessionRef},
};

use super::{NOUL, SystemOneClient, TestResult, exchange, joined};

struct FixedEndpoint {
    central: CentralConfig,
    endpoint: SystemOneEndpointConfig,
}

impl ConfigPort for FixedEndpoint {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        self.central.load_global_config()
    }

    fn load_project_override(
        &self,
        project: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        self.central.load_project_override(project)
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        Ok(self.endpoint.clone())
    }

    fn load_endpoint_privacy(
        &self,
        endpoint: &str,
    ) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        self.central.load_endpoint_privacy(endpoint)
    }
}

struct SharedClock(AtomicU64);

impl SharedClock {
    fn new(ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(ms)))
    }

    fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl ClockPort for SharedClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn trip(store: &SqliteStore, req: &BatchRequest<'_>, at: u64) -> TestResult {
    let endpoint_key = req.endpoint.canonical_identity().to_owned();
    let live = store.load_breaker(&endpoint_key)?;
    let fence = BreakerFence::capture(&live);
    let debit = PostDebitRequest {
        endpoint_key: endpoint_key.clone(),
        required_posts: 1,
        fence: fence.clone(),
        session_fence: DebitSessionFence::Unbound,
        debounce: None,
        grant: GrantRequest {
            scope: OperationScope::UnboundSearch {
                operation_id: "trip".into(),
            },
            now_ms: at,
            retry_until_ms: 0,
            breaker_allowed: true,
            deadline_ms: at + 1_000,
            durable_available: true,
            config: *req.invocation,
        },
    };
    let PermitAdmission::Admitted(permit) = store.admit_and_consume_post_permit(&debit)? else {
        return Err("Could not arrange a tripping POST".into());
    };
    store.finalize_breaker_outcome(&BreakerFinalizeRequest {
        endpoint_key,
        params: req.breaker_params,
        fence,
        permit: Some(permit),
        after_embargo: None,
        paired_auth: None,
        outcome: CompletionOutcome::Transport,
        now_ms: i64::try_from(at)?,
    })?;
    Ok(())
}

fn start_debounce_session(store: &SqliteStore, now: u64) -> TestResult<SessionRef> {
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project"),
        "debounce",
    )?;
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: target.clone(),
        source_id: "start".into(),
        event_ts_ms: i64::try_from(now)?,
    }))?;
    Ok(target)
}

#[test]
fn reopened_pipeline_debounces_before_a_probe_claim_or_budget_check() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let now = SystemClock.now_ms();
    let clock = SharedClock::new(now);
    let store = SqliteStore::open_with_clock(dir.path().join("state.db"), clock.clone())?;
    let cache = SqliteScorerCache::new(dir.path().join("scores.sqlite3"));
    let (wire, worker) = exchange(200, "", NOUL)?;
    let config = FixedEndpoint {
        central: CentralConfig::new(dir.path().join("config.toml")),
        endpoint: wire.endpoint,
    };
    let mut invoke: InvocationConfig = config.load_global_config()?.invocation;
    invoke.cache_ttl_ms = 0;
    let tight = InvocationConfig {
        max_posts_per_minute: PostLimit::AtMost(NonZeroU32::MIN),
        ..invoke
    };
    let target = start_debounce_session(&store, now)?;
    let privacy = config.load_endpoint_privacy(config.endpoint.canonical_identity())?;
    let state = pack_approved_state("Format spreadsheets", None, &[], 0, &privacy, 6_000)
        .map_err(|error| format!("Fixture context rejected: {error:?}"))?;
    let scope_digest = scope_digest_for_bound(&target);
    let breaker_params = BreakerParams {
        cooldown_ms: 10,
        ..Default::default()
    };
    let scope = OperationScope::BoundSearch {
        session_id: target.key.canonical_session_id(),
        operation_id: "pipeline".into(),
        turn_seq: None,
    };
    let session_fence = DebitSessionFence::BoundSearch {
        session: target.clone(),
        turn_seq: None,
    };
    let mut req = BatchRequest {
        endpoint: &config.endpoint,
        privacy: &privacy,
        invocation: &invoke,
        breaker_params,
        scope,
        session_fence,
        scope_digest: &scope_digest,
        catalog_fingerprint: "catalog-v1",
        rendered_state: &state,
        candidates: &wire.candidates,
        deadline_ms: now + 5_000,
        debounce_session: Some(&target),
    };
    let deps = ScoringDeps {
        store: &store,
        cache: &cache,
        scorer: &SystemOneClient,
        config: &config,
        clock: clock.as_ref(),
    };
    run_scored_batch(&deps, &req).map_err(|error| format!("Initial scoring failed: {error:?}"))?;
    joined(worker)?;
    clock.set(now + 1);
    trip(&store, &req, now + 1)?;
    clock.set(now + 12);
    let reopened = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    let key = config.endpoint.canonical_identity();
    let opened = reopened.load_breaker(key)?;
    let deps = ScoringDeps {
        store: &reopened,
        ..deps
    };
    req.invocation = &tight;
    // Act
    let result = run_scored_batch(&deps, &req);
    let current = reopened.load_breaker(key)?;
    // Assert
    assert!(matches!(opened.mode, BreakerMode::Open));
    assert_eq!(result, Err(BatchRunError::Skipped(SkipReason::Debounced)));
    assert_eq!(current, opened);
    Ok(())
}
