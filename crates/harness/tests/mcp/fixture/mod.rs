mod fs;
mod store;
mod system;

use std::{cell::Cell, io::Cursor};

use serde_json::Value;
use skill_issue_application::{
    ApplicationError,
    ports::{LifecycleTransition, LoadStageCommit, RootKind, ScopedSkillRoot},
    pull::{LoadDeps, SearchDeps},
    push::{LifecycleDeps, ToolObserveDeps},
};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef};
use skill_issue_harness::{
    HarnessId, Response, adapter_for,
    mcp::{McpContext, McpDeps, McpOptions, serve},
    protocol::{HookBinding, HookDeps, HookEventEvidence, run_hook},
};

pub const PROJECT: &str = "/project";
pub const SKILL: &str = "sql-opt";
pub const BODY: &str = "---\nname: sql-opt\n---\nOptimize SQL.\n";
pub const A: &str = "# Shared\nOne.\n";
pub const B: &str = "# Shared\nTwo.\n";
pub const CATALOG: &str = "sha256:707d60a16f899990e15aebc54a8513ddb7abcf21a50b6c8685884ba9902ee36c";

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
        };
        Ok(Self {
            store: store::Store::new(root.clone())?,
            runtime: system::Runtime::offline(),
            root,
            fs: fs::Files {
                reference_b: B.into(),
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
        let next = Cell::new(40);
        let mut stdout = Vec::new();
        serve(
            Cursor::new(input),
            &mut stdout,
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
        )?;
        Ok(stdout)
    }

    pub fn binding(&self) -> Result<HookBinding, Error> {
        HookBinding::from_verified_launcher(self.store.session.clone(), "root".into(), None)
            .ok_or_else(|| "invalid fixture binding".into())
    }

    pub fn staged(&self) -> Vec<LoadStageCommit> {
        self.store.staged.borrow().clone()
    }

    pub fn lifecycle(&self) -> Vec<LifecycleTransition> {
        self.store.lifecycle.borrow().clone()
    }

    pub fn run_start(&self, stdin: &str, binding: HookBinding) -> Response {
        let deps = HookDeps {
            push: self.deps().search,
            tool_observe: ToolObserveDeps {
                store: &self.store,
                fs: &self.fs,
                clock: &self.runtime,
            },
            lifecycle: LifecycleDeps {
                store: &self.store,
                update: None,
            },
        };
        run_hook(adapter_for(HarnessId::Codex).as_ref(), stdin, &deps, |_| {
            Some(HookEventEvidence {
                binding,
                parent: None,
                event_id: "start-9".into(),
                event_ts_ms: 1000,
            })
        })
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

fn session() -> Result<SessionRef, Error> {
    Ok(SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new(PROJECT, "wt"),
        "root",
    )?)
}

fn unused_port() -> ApplicationError {
    ApplicationError::StoreUnavailable("unexpected test port operation".into())
}
