mod fs;
mod store;
mod system;

use std::{
    cell::Cell,
    io::{Cursor, Write},
};

use serde_json::Value;
use skill_issue_application::{
    ApplicationError,
    ports::{
        BindingSnapshot, LifecycleTransition, LoadStageCommit, LoadStageOutcome,
        LoadTerminalCommit, RootKind, ScopedSkillRoot, UpdatePort,
    },
    pull::{LoadDeps, SearchDeps},
    push::{LifecycleDeps, ToolObserveDeps},
};
use skill_issue_domain::session::{
    BindingStatus, DeliveryChannel, HarnessNamespace, ScopeKey, SessionRef, SkillKey,
};
use skill_issue_harness::{
    HarnessId, Response, adapter_for,
    mcp::{McpContext, McpDeps, McpOptions, serve},
    protocol::{HookBinding, HookDeps, HookEventEvidence, run_hook},
};

pub const PROJECT: &str = "/project";
pub const SKILL: &str = "sql-opt";
pub const BODY: &str = "---\nname: sql-opt\n---\nOptimize SQL.é\n";
pub const A: &str = "# Shared\nOne.\n";
pub const B: &str = "# Shared\nTwo.\n";
pub const CATALOG: &str = "sha256:14aaf58aced0562d4c756257d2944a7c4866fb810186aa39c052d50087def6b6";
pub const FILE_SHA: &str = fs::FILE_SHA;

pub type Error = Box<dyn std::error::Error>;

pub struct Fixture {
    store: store::Store,
    runtime: system::Runtime,
    root: ScopedSkillRoot,
    fs: fs::Files,
}

impl Fixture {
    pub fn new() -> Result<Self, Error> {
        let root = ScopedSkillRoot {
            scope_root_id: "global".into(),
            scope_kind: RootKind::Global,
            project_key: None,
            root_path: "/library".into(),
            priority: 10,
            portable_namespace: Some("global".into()),
        };
        Ok(Self {
            store: store::Store::new(root.clone())?,
            runtime: system::Runtime::offline(),
            root,
            fs: fs::Files {
                skill_body: BODY.into(),
                reference_a: A.into(),
                reference_b: B.into(),
                workspace_target: Ok(None),
            },
        })
    }

    pub fn with_bad_scorer(mut self) -> Self {
        self.runtime = system::Runtime::bad_scorer();
        self
    }

    pub fn with_reference_b(mut self, content: String) -> Self {
        self.fs.reference_b = content;
        self
    }

    pub fn with_reference_a(mut self, content: String) -> Self {
        self.fs.reference_a = content;
        self
    }

    pub fn with_body(mut self, body: String) -> (Self, String) {
        self.fs.skill_body = body;
        let (digest, fingerprint) = self.fs.content_identity(&[]);
        self.store
            .replace_content(self.fs.skill_body.len() as u64, &digest, &fingerprint);
        (self, fingerprint)
    }

    pub fn with_extra_references(mut self, paths: &[&str]) -> Self {
        let (digest, fingerprint) = self.fs.content_identity(paths);
        self.store.add_resources(paths);
        self.store
            .replace_content(self.fs.skill_body.len() as u64, &digest, &fingerprint);
        self
    }

    pub fn with_workspace_target(
        mut self,
        target: Result<Option<String>, ApplicationError>,
    ) -> Self {
        self.fs.workspace_target = target;
        self
    }

    pub fn with_score(mut self, score: u16) -> Self {
        self.runtime = system::Runtime::scored(score);
        if score == 0 {
            self.store.scored_decision = skill_issue_application::ports::FenceResult::Accepted(
                skill_issue_domain::session::CommittedTurnDecision {
                    required: Vec::new(),
                    optional: Vec::new(),
                    frame: String::new(),
                    reason: skill_issue_domain::activation::PackReason::Abstention,
                },
            );
        }
        self
    }

    pub fn with_prompt_failure(mut self, error: ApplicationError) -> Self {
        self.store.prompt_failure = Some(error);
        self
    }

    pub fn with_snapshot_generation(mut self, generation: u64) -> Self {
        self.store.snapshot_generation = generation;
        self
    }

    pub fn with_unhealthy_store(mut self) -> Self {
        use skill_issue_domain::breaker::{BreakerMode, TripOrigin};
        self.store.healthy = false;
        self.store.breaker.mode = BreakerMode::Open;
        self.store.breaker.trip_origin = Some(TripOrigin::Transport);
        self
    }

    pub fn with_delivered(mut self, channel: DeliveryChannel) -> Self {
        self.store.bindings = vec![BindingSnapshot {
            key: SkillKey::new("global", SKILL, CATALOG),
            status: BindingStatus::Delivered,
            delivered_via: Some(channel),
            score: None,
            last_recommended_turn: None,
            reentry_armed: false,
        }];
        self.store.stage_outcome = LoadStageOutcome::AlreadyDelivered;
        self
    }

    pub fn with_catalog(mut self, catalog: &[(&str, &str)]) -> Self {
        self.store.with_catalog_names(catalog);
        self
    }

    pub fn with_worktree(mut self, worktree_id: &str) -> Self {
        self.store.session.scope.worktree_id = worktree_id.into();
        self
    }

    pub fn with_delivery_token(mut self, session: SessionRef, token: &str) -> Self {
        self.store.delivery_tokens.push((session, token.into()));
        self
    }

    pub fn with_token_lookup(mut self, token: &str, session: SessionRef) -> Self {
        self.store.token_sessions.insert(token.into(), session);
        self
    }

    pub fn with_token_error(mut self, error: ApplicationError) -> Self {
        self.store.token_error = Some(error);
        self
    }

    pub fn deps(&self) -> McpDeps<'_> {
        McpDeps {
            search: SearchDeps {
                store: &self.store,
                cache: &self.runtime,
                scorer: &self.runtime,
                config: &self.runtime,
                clock: &self.runtime,
            },
            load: LoadDeps {
                store: &self.store,
                fs: &self.fs,
                clock: &self.runtime,
            },
        }
    }

    pub fn transcript(
        &self,
        input: &[Value],
        binding: Option<HookBinding>,
        options: McpOptions,
    ) -> Result<Vec<Value>, Error> {
        let lines = input
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let output = self.exchange(lines.as_bytes(), &|| Ok(binding.clone()), options)?;
        stdout_frames(&output)
    }

    pub fn exchange(
        &self,
        input: &[u8],
        verify: &dyn Fn() -> Result<Option<HookBinding>, ApplicationError>,
        options: McpOptions,
    ) -> Result<Vec<u8>, Error> {
        let mut stdout = Vec::new();
        self.serve(input, &mut stdout, verify, options)?;
        Ok(stdout)
    }

    pub fn serve(
        &self,
        input: &[u8],
        stdout: impl Write,
        verify: &dyn Fn() -> Result<Option<HookBinding>, ApplicationError>,
        options: McpOptions,
    ) -> Result<(), skill_issue_harness::mcp::McpServeError> {
        let next = Cell::new(40);
        serve(
            Cursor::new(input),
            stdout,
            &self.deps(),
            &McpContext {
                project_root: PROJECT,
                library_root: &self.root,
                scoped_roots: std::slice::from_ref(&self.root),
                verify_binding: verify,
                next_invocation_id: &|| {
                    let id = next.get() + 1;
                    next.set(id);
                    id
                },
                load_receipt_timeout_ms: 5_000,
                server_version: "0.0.0",
            },
            options,
        )
    }

    pub fn binding(&self) -> Result<HookBinding, Error> {
        HookBinding::from_verified_launcher(self.store.session.clone(), "root".into(), None)
            .ok_or_else(|| "invalid fixture binding".into())
    }

    pub fn staged(&self) -> Vec<LoadStageCommit> {
        self.store.staged.borrow().clone()
    }

    pub fn terminals(&self) -> Vec<LoadTerminalCommit> {
        self.store.terminals.borrow().clone()
    }

    pub fn session_ref(&self) -> SessionRef {
        self.store.session.clone()
    }

    pub fn lifecycle(&self) -> Vec<LifecycleTransition> {
        self.store.lifecycle.borrow().clone()
    }

    pub fn run_start(&self, stdin: &str, binding: HookBinding) -> Response {
        self.run_hook(stdin, binding, None, None)
    }

    pub fn run_prompt_event(&self, stdin: &str, binding: HookBinding, event_id: &str) -> Response {
        self.run_hook_event(stdin, binding, event_id, None, None)
    }

    pub fn run_hook(
        &self,
        stdin: &str,
        binding: HookBinding,
        parent: Option<SessionRef>,
        update: Option<&dyn UpdatePort>,
    ) -> Response {
        self.run_hook_event(stdin, binding, "start-9", parent, update)
    }

    pub fn run_hook_event(
        &self,
        stdin: &str,
        binding: HookBinding,
        event_id: &str,
        parent: Option<SessionRef>,
        update: Option<&dyn UpdatePort>,
    ) -> Response {
        self.run_hook_for(HarnessId::Codex, stdin, binding, event_id, parent, update)
    }

    pub fn run_hook_for(
        &self,
        harness: HarnessId,
        stdin: &str,
        binding: HookBinding,
        event_id: &str,
        parent: Option<SessionRef>,
        update: Option<&dyn UpdatePort>,
    ) -> Response {
        let evidence = HookEventEvidence {
            binding,
            parent,
            event_id: event_id.to_owned(),
            host_turn_id: None,
            event_ts_ms: 1000,
            mcp_insertion: None,
        };
        self.run_hook_evidence(harness, stdin, evidence, update)
    }

    pub fn run_hook_evidence(
        &self,
        harness: HarnessId,
        stdin: &str,
        evidence: HookEventEvidence,
        update: Option<&dyn UpdatePort>,
    ) -> Response {
        let deps = HookDeps {
            push: self.deps().search,
            tool_observe: ToolObserveDeps {
                store: &self.store,
                fs: &self.fs,
                clock: &self.runtime,
            },
            lifecycle: LifecycleDeps {
                store: &self.store,
                update,
            },
        };
        run_hook(adapter_for(harness).as_ref(), stdin, &deps, |_| {
            Some(evidence)
        })
    }

    pub fn prompt_ids(&self) -> Vec<String> {
        self.store
            .prompts
            .borrow()
            .iter()
            .map(|req| req.prompt_id.clone())
            .collect()
    }

    pub fn touch_ids(&self) -> Vec<String> {
        self.store
            .touches
            .borrow()
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }
}

pub fn stdout_frames(stdout: &[u8]) -> Result<Vec<Value>, Error> {
    let text = std::str::from_utf8(stdout)?;
    let values = text
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    Ok(values)
}

pub fn session() -> Result<SessionRef, Error> {
    Ok(SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new(PROJECT, "wt"),
        "root",
    )?)
}

fn unused_port() -> ApplicationError {
    ApplicationError::StoreUnavailable("unexpected test port operation".into())
}
