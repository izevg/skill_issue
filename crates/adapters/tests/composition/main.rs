//! Cross-crate composition integration tests (`B11`, `P1`-`P10`).

mod probes_concurrency;
mod probes_core;
mod probes_runtime;
mod support;

use std::{
    fs,
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use serde_json::{Value, json};
use skill_issue_adapters::{
    library_fs::ContainedLibraryFs, scorer_cache::SqliteScorerCache, sqlite_store::SqliteStore,
    systemone::SystemOneClient,
};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{
        ClockPort, IndexedSkillRecord, LifecycleTransition, LoadStageCommit, LoadTerminalCommit,
        RootKind, ScopedSkillRoot, SessionEventMeta, StateStorePort, SystemOneEndpointConfig,
    },
    pull::{LoadDeps, SearchDeps},
    push::{LifecycleDeps, PromptRequest, PushDeps, ToolObserveDeps},
};
use skill_issue_domain::session::{
    DeliveryChannel, HarnessNamespace, PendingSlot, ScopeKey, SessionRef, TerminalPayload,
};
use skill_issue_harness::{
    HarnessId, Response, adapter_for,
    mcp::{McpContext, McpDeps, McpOptions, serve},
    protocol::{HookBinding, HookDeps, HookEventEvidence, run_hook},
};

pub use support::{HttpReply, LoopbackServer, SharedClock, TestConfig, TestResult};

pub fn stage_commit(
    session: &SessionRef,
    root: &ScopedSkillRoot,
    row: &IndexedSkillRecord,
    inv: u64,
    at_ms: i64,
    deadline_ms: i64,
) -> LoadStageCommit {
    LoadStageCommit {
        session: session.clone(),
        key: row.key.clone(),
        root: root.clone(),
        rel_path: row.rel_path.clone(),
        resources: row.resources.clone(),
        event_ts_ms: at_ms,
        slot: PendingSlot {
            invocation_id: inv,
            channel: DeliveryChannel::Mcp,
            version_hash: row.key.version_hash.clone(),
            generation: session.generation,
            expected_bytes: row.bytes,
            expected_digest: row.digest.clone(),
            deadline_ms,
            whole_file: true,
            tool_id: None,
        },
    }
}

pub fn full_terminal(
    session: &SessionRef,
    row: &IndexedSkillRecord,
    inv: u64,
    receipt_ts_ms: i64,
    event_ts_ms: i64,
) -> LoadTerminalCommit {
    LoadTerminalCommit {
        session: session.clone(),
        key: row.key.clone(),
        invocation_id: inv,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::FullSuccess {
            digest: row.digest.clone(),
            bytes: row.bytes,
            receipt_ts_ms,
            whole_untransformed: true,
        },
        native_witness: None,
        event_ts_ms,
    }
}

pub fn timeout_terminal(
    session: &SessionRef,
    row: &IndexedSkillRecord,
    inv: u64,
    sampled_ms: i64,
) -> LoadTerminalCommit {
    LoadTerminalCommit {
        session: session.clone(),
        key: row.key.clone(),
        invocation_id: inv,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::TimedOut { sampled_ms },
        native_witness: None,
        event_ts_ms: sampled_ms,
    }
}

pub fn prompt_req(session: &SessionRef, id: &str, text: &str, ts: i64) -> PromptRequest {
    PromptRequest {
        session: session.clone(),
        prompt_id: id.into(),
        host_turn_id: None,
        request_digest: format!("dig-{id}"),
        event_ts_ms: ts,
        prompt: text.into(),
        project_instructions: None,
        dialogue_turns: Vec::new(),
        explicit_reask: false,
        reset_covered: false,
    }
}

pub struct CompositionEnv {
    pub dir: tempfile::TempDir,
    pub clock: Arc<SharedClock>,
    pub store: SqliteStore,
    pub cache: SqliteScorerCache,
    pub root: ScopedSkillRoot,
    pub fs: ContainedLibraryFs,
    pub config: TestConfig,
    pub session: SessionRef,
    next_inv_id: AtomicU64,
}

impl CompositionEnv {
    pub fn build(
        now_ms: u64,
        skills: &[(&str, &str)],
        endpoint: SystemOneEndpointConfig,
    ) -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let clock = SharedClock::new(now_ms);
        let store = SqliteStore::open_with_clock(dir.path().join("state.db"), clock.clone())?;
        let cache = SqliteScorerCache::new(dir.path().join("cache/scores.sqlite3"));
        let root_dir = dir.path().join("global");
        fs::create_dir_all(&root_dir)?;
        for (id, desc) in skills {
            let sdir = root_dir.join(id);
            fs::create_dir_all(&sdir)?;
            let doc = format!(
                "---\nname: {id}\ndescription: {desc}\nkeywords: [{id}, sql, format]\n---\nGuide for {id}.\n"
            );
            fs::write(sdir.join("SKILL.md"), doc)?;
        }
        let root = ScopedSkillRoot {
            scope_root_id: "global".into(),
            scope_kind: RootKind::Global,
            project_key: None,
            root_path: root_dir.to_str().ok_or("Non-UTF-8 path")?.into(),
            priority: 10,
        };
        let lfs = ContainedLibraryFs::new(vec![root.clone()], dir.path().join("data/backups"))?;
        index_library(
            &IndexDeps {
                store: &store,
                fs: &lfs,
            },
            std::slice::from_ref(&root),
        )?;
        let session = SessionRef::try_root(
            HarnessNamespace::Codex,
            ScopeKey::new("/project", "/project/wt"),
            "root-1",
        )?;
        store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
            session: session.clone(),
            source_id: "init".into(),
            event_ts_ms: i64::try_from(now_ms)?,
        }))?;
        let config = TestConfig::new(dir.path(), endpoint);
        Ok(Self {
            dir,
            clock,
            store,
            cache,
            root,
            fs: lfs,
            config,
            session,
            next_inv_id: AtomicU64::new(100),
        })
    }

    pub fn build_idle(now_ms: u64, skills: &[(&str, &str)]) -> TestResult<(LoopbackServer, Self)> {
        let server = LoopbackServer::start(0, Arc::new(|_, _| HttpReply::status(500, "unused")))?;
        let env = Self::build(now_ms, skills, server.endpoint.clone())?;
        Ok((server, env))
    }

    pub fn binding(&self) -> TestResult<HookBinding> {
        HookBinding::from_verified_launcher(self.session.clone(), "root-1".into(), None)
            .ok_or_else(|| "Invalid hook binding".into())
    }

    pub fn push_deps(&self) -> PushDeps<'_> {
        PushDeps {
            store: &self.store,
            cache: &self.cache,
            scorer: &SystemOneClient,
            config: &self.config,
            clock: self.clock.as_ref(),
        }
    }

    pub fn run_prompt(
        &self,
        prompt_id: &str,
        host_turn_id: Option<&str>,
        prompt: &str,
    ) -> TestResult<Response> {
        let stdin = json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "root-1",
            "prompt": prompt,
            "prompt_id": prompt_id,
        })
        .to_string();
        let deps = HookDeps {
            push: self.push_deps(),
            tool_observe: ToolObserveDeps {
                store: &self.store,
                fs: &self.fs,
                clock: self.clock.as_ref(),
            },
            lifecycle: LifecycleDeps {
                store: &self.store,
                update: None,
            },
        };
        let binding = self.binding()?;
        let ts = i64::try_from(self.clock.now_ms())?;
        Ok(run_hook(
            adapter_for(HarnessId::Codex).as_ref(),
            &stdin,
            &deps,
            |_| {
                Some(HookEventEvidence {
                    binding,
                    parent: None,
                    event_id: prompt_id.into(),
                    host_turn_id: host_turn_id.map(str::to_owned),
                    event_ts_ms: ts,
                })
            },
        ))
    }

    pub fn mcp_call(&self, tool: &str, args: Value, bound: bool) -> TestResult<Value> {
        let frames = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":args}}),
        ];
        let input = frames
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let deps = McpDeps {
            search: SearchDeps {
                store: &self.store,
                cache: &self.cache,
                scorer: &SystemOneClient,
                config: &self.config,
                clock: self.clock.as_ref(),
            },
            load: LoadDeps {
                store: &self.store,
                fs: &self.fs,
                clock: self.clock.as_ref(),
            },
        };
        let binding = if bound { Some(self.binding()?) } else { None };
        let mut stdout = Vec::new();
        serve(
            Cursor::new(input.as_bytes()),
            &mut stdout,
            &deps,
            &McpContext {
                project_root: "/project",
                library_root: &self.root,
                scoped_roots: std::slice::from_ref(&self.root),
                verify_binding: &|| Ok(binding.clone()),
                next_invocation_id: &|| self.next_inv_id.fetch_add(1, Ordering::SeqCst) + 1,
                load_receipt_timeout_ms: 5_000,
                server_version: "0.0.0",
            },
            McpOptions::default(),
        )?;
        let last = std::str::from_utf8(&stdout)?
            .lines()
            .last()
            .ok_or("Empty MCP output")?;
        Ok(serde_json::from_str(last)?)
    }
}
