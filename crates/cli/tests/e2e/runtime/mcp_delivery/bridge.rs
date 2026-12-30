mod controls;
mod journey;
mod retry;
use serde_json::{Value, json};
use skill_issue_adapters::clock::SystemClock;
use skill_issue_adapters::config::CentralConfig;
use skill_issue_adapters::library_fs::ContainedLibraryFs;
use skill_issue_adapters::scorer_cache::SqliteScorerCache;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_adapters::systemone::SystemOneClient;
use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    ClockPort, ConfigPort, EndpointPrivacyPolicy, GlobalConfig, LoadStageCommit, LoadStageOutcome,
    ScopedSkillRoot, StateStorePort, SystemOneEndpointConfig,
};
use skill_issue_application::pull::SearchDeps;
use skill_issue_application::push::{
    LifecycleDeps, LifecycleEvent, McpInvocation, ToolObserveDeps, handle_lifecycle_event,
};
use skill_issue_domain::governor::ProjectInvocationOverride;
use skill_issue_domain::session::{
    BindingStatus, DeliveryChannel, PendingSlot, ScopeKey, SessionRef,
};
use skill_issue_harness::protocol::{
    HookBinding, HookDeps, HookEventEvidence, McpInsertion, run_hook,
};
use skill_issue_harness::{HarnessId, Response, adapter_for};

use super::call_centralized_mcp_load;
use crate::support::{Sandbox, TestResult};

struct BridgeConfig {
    central: CentralConfig,
}

impl ConfigPort for BridgeConfig {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        self.central.load_global_config()
    }

    fn load_project_override(
        &self,
        canonical_repo_path: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        self.central.load_project_override(canonical_repo_path)
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        SystemOneEndpointConfig::validate_new("http://127.0.0.1:1", "fixture@1.0.0", None)
    }

    fn load_endpoint_privacy(
        &self,
        endpoint_key: &str,
    ) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        self.central.load_endpoint_privacy(endpoint_key)
    }
}

struct BridgeEnv {
    sandbox: Sandbox,
    store: SqliteStore,
    fs: ContainedLibraryFs,
    config: BridgeConfig,
    cache: SqliteScorerCache,
    scorer: SystemOneClient,
    clock: SystemClock,
    global_root: ScopedSkillRoot,
    project: String,
}

impl BridgeEnv {
    fn open() -> TestResult<Self> {
        let sandbox = Sandbox::new()?;
        sandbox.skill()?;
        sandbox.write(".agents/skills/csv-lint/SKILL.md",
            "---\nname: csv-lint\ndescription: Validate CSV column schemas and lint delimiters.\nkeywords: [csv, lint]\n---\n\n# Lint CSV\n")?;
        sandbox.run(&["index", "refresh"])?;
        let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
        let global_root = store
            .load_skill_root("global")?
            .ok_or("missing indexed global root")?;
        let fs = ContainedLibraryFs::new(
            [global_root.clone()],
            sandbox.path().join("data/backups/repair"),
        )?
        .with_cache_dir(sandbox.path().join("cache/skill-issue"))?;
        let central = CentralConfig::new(sandbox.path().join("config/skill-issue/config.toml"))
            .with_operator_home(sandbox.path());
        let cache = SqliteScorerCache::new(sandbox.path().join("cache/skill-issue/scores.sqlite3"));
        let project = dunce::canonicalize(sandbox.project())?
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            sandbox,
            store,
            fs,
            config: BridgeConfig { central },
            cache,
            scorer: SystemOneClient,
            clock: SystemClock,
            global_root,
            project,
        })
    }

    fn deps(&self) -> HookDeps<'_> {
        HookDeps {
            push: SearchDeps {
                store: &self.store,
                config: &self.config,
                cache: &self.cache,
                scorer: &self.scorer,
                clock: &self.clock,
            },
            tool_observe: ToolObserveDeps {
                store: &self.store,
                fs: &self.fs,
                clock: &self.clock,
            },
            lifecycle: LifecycleDeps {
                store: &self.store,
                update: None,
            },
        }
    }

    fn start_session(&self, host_id: &str, now_ms: i64) -> TestResult<SessionRef> {
        let session = SessionRef::try_root(
            HarnessId::Codex.into(),
            ScopeKey::new(&self.project, &self.project),
            host_id,
        )?;
        handle_lifecycle_event(
            &self.deps().lifecycle,
            LifecycleEvent::SessionStart {
                session: session.clone(),
                source_id: format!("start-{host_id}"),
                event_ts_ms: now_ms,
            },
        )?;
        Ok(session)
    }

    fn bound_load_json(&self, generation: u64, invocation_id: u64) -> TestResult<Value> {
        let mut load = call_centralized_mcp_load(
            &self.sandbox,
            self.sandbox.path(),
            "pdf-extract",
        )?["structuredContent"]
            .clone();
        load["session_binding"] = json!("bound");
        load["context_generation"] = json!(generation);
        load["invocation_id"] = json!(invocation_id);
        Ok(load)
    }

    fn stage_bound_pending(
        &self,
        session: &SessionRef,
        inv: u64,
        now_ms: i64,
    ) -> TestResult<LoadStageOutcome> {
        let record = self
            .store
            .load_skill_record(&self.project, "pdf-extract")?
            .ok_or("missing catalog record")?;
        Ok(self.store.stage_load_request(&LoadStageCommit {
            session: session.clone(),
            key: record.key.clone(),
            root: self.global_root.clone(),
            rel_path: record.rel_path,
            resources: record.resources,
            slot: PendingSlot {
                invocation_id: inv,
                channel: DeliveryChannel::Mcp,
                version_hash: record.key.version_hash,
                generation: session.generation,
                expected_bytes: record.bytes,
                expected_digest: record.digest,
                deadline_ms: now_ms + 30_000,
                whole_file: true,
                tool_id: None,
            },
            event_ts_ms: now_ms,
        })?)
    }

    fn insertion(
        &self,
        session: &SessionRef,
        tool_id: &str,
        bound_id: Option<u64>,
        at: i64,
    ) -> TestResult<McpInsertion> {
        let record = self
            .store
            .load_skill_record(&self.project, "pdf-extract")?
            .ok_or("missing record")?;
        let visible = std::fs::read_to_string(
            self.sandbox
                .path()
                .join(".agents/skills/pdf-extract/SKILL.md"),
        )?;
        Ok(McpInsertion {
            invocation: McpInvocation {
                session: session.clone(),
                tool_id: tool_id.into(),
                bound_id,
                channel: DeliveryChannel::Mcp,
                key: record.key,
                event_ts_ms: at,
            },
            visible,
            whole_untransformed: true,
            receipt_ts_ms: at,
        })
    }

    fn observe(
        &self,
        session: &SessionRef,
        frame: &Value,
        id: &str,
        at: i64,
        insertion: Option<McpInsertion>,
    ) -> TestResult<Response> {
        let skill_issue_domain::session::HostIdentity::Root(host_id) = &session.key.host else {
            return Err("root session required".into());
        };
        let binding = HookBinding::from_verified_launcher(session.clone(), host_id.clone(), None)
            .ok_or("invalid binding")?;
        let evidence = HookEventEvidence {
            binding,
            parent: None,
            event_id: id.into(),
            host_turn_id: None,
            event_ts_ms: at,
            mcp_insertion: insertion,
        };
        Ok(run_hook(
            adapter_for(HarnessId::Codex).as_ref(),
            &frame.to_string(),
            &self.deps(),
            |_| Some(evidence),
        ))
    }

    fn run_verified_post_tool(
        &self,
        session: &SessionRef,
        host_id: &str,
        tool_id: &str,
        response: Value,
        at: i64,
    ) -> TestResult<Response> {
        let frame = super::codex_post_tool(
            host_id,
            self.sandbox.project(),
            Some(tool_id),
            Some(response),
        );
        let insertion = self.insertion(session, tool_id, None, at)?;
        self.observe(session, &frame, tool_id, at, Some(insertion))
    }

    fn open_with_session(host_id: &str) -> TestResult<(Self, i64, SessionRef)> {
        let env = Self::open()?;
        let now_ms = i64::try_from(env.clock.now_ms())?;
        let session = env.start_session(host_id, now_ms)?;
        Ok((env, now_ms, session))
    }

    fn first_binding(
        &self,
        session: &SessionRef,
    ) -> TestResult<Option<(BindingStatus, Option<DeliveryChannel>)>> {
        let snapshot = self
            .store
            .load_session_snapshot(session, self.clock.now_ms())?
            .ok_or("missing session snapshot")?;
        Ok(snapshot
            .bindings
            .first()
            .map(|b| (b.status.clone(), b.delivered_via)))
    }
}

#[test]
fn verified_host_receipt_promotes_unbound_mcp_load_to_delivered_in_real_sqlite() -> TestResult {
    // Arrange
    let (env, now_ms, session) = BridgeEnv::open_with_session("bridge-unbound")?;
    let mcp_result = call_centralized_mcp_load(&env.sandbox, env.sandbox.path(), "pdf-extract")?;

    // Act
    let reply = env.run_verified_post_tool(
        &session,
        "bridge-unbound",
        "call-bridge-1",
        mcp_result,
        now_ms,
    )?;
    let binding = env.first_binding(&session)?;

    // Assert
    assert!(reply.stderr.is_empty(), "{:?}", reply.stderr);
    assert_eq!(
        binding,
        Some((BindingStatus::Delivered, Some(DeliveryChannel::Mcp)))
    );
    Ok(())
}

#[test]
fn verified_host_receipt_promotes_bound_pending_slot_without_restaging() -> TestResult {
    // Arrange
    let (env, now_ms, session) = BridgeEnv::open_with_session("bridge-bound")?;
    let staged = env.stage_bound_pending(&session, 41, now_ms)?;
    let load = env.bound_load_json(1, 41)?;

    // Act
    let insertion = env.insertion(&session, "call-bound-41", Some(41), now_ms)?;
    let frame = super::codex_post_tool(
        "bridge-bound",
        env.sandbox.project(),
        Some("call-bound-41"),
        Some(load),
    );
    let reply = env.observe(&session, &frame, "call-bound-41", now_ms, Some(insertion))?;
    let binding = env.first_binding(&session)?;

    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert!(reply.stderr.is_empty(), "{:?}", reply.stderr);
    assert_eq!(
        binding,
        Some((BindingStatus::Delivered, Some(DeliveryChannel::Mcp)))
    );
    Ok(())
}

#[test]
fn stale_bound_generation_is_rejected_in_real_sqlite() -> TestResult {
    // Arrange
    let env = BridgeEnv::open()?;
    let now_ms = i64::try_from(env.clock.now_ms())?;
    let session = env.start_session("bridge-stale-gen", now_ms)?;
    let load = env.bound_load_json(99, 41)?;

    // Act
    let reply =
        env.run_verified_post_tool(&session, "bridge-stale-gen", "call-stale-99", load, now_ms)?;
    let snapshot = env
        .store
        .load_session_snapshot(&session, env.clock.now_ms())?
        .ok_or("missing session snapshot")?;

    // Assert
    assert!(reply.stderr.is_empty(), "{:?}", reply.stderr);
    assert!(snapshot.bindings.is_empty());
    Ok(())
}

#[test]
fn replayed_verified_receipt_after_compact_leaves_generation_two_stale() -> TestResult {
    // Arrange
    let env = BridgeEnv::open()?;
    let now_ms = i64::try_from(env.clock.now_ms())?;
    let gen_one = env.start_session("bridge-compact", now_ms)?;
    let mcp_result = call_centralized_mcp_load(&env.sandbox, env.sandbox.path(), "pdf-extract")?;
    let first_reply = env.run_verified_post_tool(
        &gen_one,
        "bridge-compact",
        "call-compact-bridge",
        mcp_result.clone(),
        now_ms,
    )?;
    handle_lifecycle_event(
        &env.deps().lifecycle,
        LifecycleEvent::CompactGeneration {
            expected_gen: 1,
            session: gen_one.clone(),
            source_id: "compact-1".into(),
            event_ts_ms: now_ms,
        },
    )?;
    let gen_two = gen_one.with_generation(2);

    // Act
    let replay_reply = env.run_verified_post_tool(
        &gen_two,
        "bridge-compact",
        "call-compact-bridge",
        mcp_result,
        now_ms,
    )?;
    let snapshot = env
        .store
        .load_session_snapshot(&gen_two, env.clock.now_ms())?
        .ok_or("missing gen 2 snapshot")?;

    // Assert
    assert!(first_reply.stderr.is_empty());
    assert!(replay_reply.stderr.is_empty());
    assert_eq!(snapshot.session.generation, 2);
    assert_eq!(snapshot.bindings.len(), 1);
    assert_eq!(snapshot.bindings[0].status, BindingStatus::Deactivated);
    assert_eq!(snapshot.bindings[0].delivered_via, None);
    Ok(())
}
