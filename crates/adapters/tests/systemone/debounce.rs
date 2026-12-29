use std::num::NonZeroU32;

use skill_issue_adapters::{
    clock::SystemClock, config::CentralConfig, scorer_cache::SqliteScorerCache,
    sqlite_store::SqliteStore,
};
use skill_issue_application::{
    ApplicationError,
    ports::{
        BreakerFence, BreakerFinalizeRequest, ClockPort, ConfigPort, EndpointPrivacyPolicy,
        GlobalConfig, LifecycleTransition, PermitAdmission, PostDebitRequest, SessionEventMeta,
        StateStorePort, SystemOneEndpointConfig,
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

struct FixedClock(u64);

impl ClockPort for FixedClock {
    fn now_ms(&self) -> u64 {
        self.0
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

#[test]
fn reopened_pipeline_debounces_before_a_probe_claim_or_budget_check() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = SqliteStore::open(dir.path().join("state.db"))?;
    let cache = SqliteScorerCache::new(dir.path().join("scores.sqlite3"));
    let (wire, worker) = exchange(200, "", NOUL)?;
    let config = FixedEndpoint {
        central: CentralConfig::new(dir.path().join("config.toml")),
        endpoint: wire.endpoint,
    };
    let mut invoke: InvocationConfig = config.load_global_config()?.invocation;
    invoke.cache_ttl_ms = 0;
    let mut tight = invoke;
    tight.max_posts_per_minute = PostLimit::AtMost(NonZeroU32::MIN);
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project"),
        "debounce",
    )?;
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: target.clone(),
        source_id: "start".into(),
        event_ts_ms: 1,
    }))?;
    let privacy = config.load_endpoint_privacy(config.endpoint.canonical_identity())?;
    let state = pack_approved_state("Format spreadsheets", None, &[], 0, &privacy, 6_000)
        .map_err(|error| format!("Fixture context rejected: {error:?}"))?;
    let scope_digest = scope_digest_for_bound(&target);
    let now = SystemClock.now_ms();
    let mut req = BatchRequest {
        endpoint: &config.endpoint,
        privacy: &privacy,
        invocation: &invoke,
        breaker_params: BreakerParams {
            cooldown_ms: 10,
            ..Default::default()
        },
        scope: OperationScope::BoundSearch {
            session_id: format!("{:?}:{:?}", target.key.harness, target.key.host),
            operation_id: "pipeline".into(),
            turn_seq: None,
        },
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
        clock: &FixedClock(now),
    };
    run_scored_batch(&deps, &req).map_err(|error| format!("Initial scoring failed: {error:?}"))?;
    joined(worker)?;
    trip(&store, &req, now + 1)?;
    let reopened = SqliteStore::open(store.path())?;
    let key = config.endpoint.canonical_identity();
    let opened = reopened.load_breaker(key)?;
    let deps = ScoringDeps {
        store: &reopened,
        clock: &FixedClock(now + 12),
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
