use std::{
    env,
    io::{self, Read},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

use serde_json::json;
use skill_issue_application::{
    ports::ConfigPort,
    push::{LifecycleDeps, ToolObserveDeps},
    update::{UpdateDeps, run_update},
};
use skill_issue_domain::update::UpdateInvocationMode;
use skill_issue_harness::{
    HarnessAdapter, HarnessId, SkillEvent, adapter_for,
    mcp::{McpContext, McpDeps, McpOptions, McpServeError, serve},
    protocol::{HookDeps, run_hook},
};

use crate::{
    VERSION,
    args::Update,
    output::{Failure, ResultOutput, diagnostic, write},
    runtime::{Local, Runtime, id, verify_unbound},
};

pub(super) fn update(args: Update) -> Result<ResultOutput, Failure> {
    let local = Local::discover()?;
    let updater = local.updater()?;
    let mode = match (args.check, args.background) {
        (_, true) => UpdateInvocationMode::Background,
        (true, false) => UpdateInvocationMode::ManualCheck,
        (false, false) => UpdateInvocationMode::ManualUpdate,
    };
    let result = run_update(
        &UpdateDeps {
            config: &local.config,
            update: &updater,
            clock: &skill_issue_adapters::clock::SystemClock,
        },
        mode,
    )?;
    if args.background {
        return Ok(ResultOutput::Silent);
    }
    Ok(json!({"schema_version":"1","outcome":format!("{result:?}")}).into())
}

fn schedule_update(
    runtime: &Runtime,
    adapter: &dyn HarnessAdapter,
    payload: &str,
) -> Result<(), Failure> {
    if !matches!(
        adapter.parse_event(payload),
        Ok(SkillEvent::SessionStart { .. })
    ) {
        return Ok(());
    }
    let cfg = runtime.local.config.load_global_config()?;
    if cfg.no_update_env || !cfg.update_check {
        return Ok(());
    }
    let mut command = Command::new(env::current_exe()?);
    command
        .args(["update", "--background"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0000_0008);
    }
    command.spawn()?;
    Ok(())
}

pub(crate) fn hook(harness: HarnessId) -> Result<(), Failure> {
    const MAX_PAYLOAD: u64 = 4 * 1024 * 1024;
    let runtime = Runtime::open(Local::gated()?)?;
    let mut payload = String::new();
    io::stdin()
        .lock()
        .take(MAX_PAYLOAD + 1)
        .read_to_string(&mut payload)?;
    if payload.len() as u64 > MAX_PAYLOAD {
        return Err(Failure::usage("Hook payload exceeds its size limit"));
    }
    let adapter = adapter_for(harness);
    if let Err(error) = schedule_update(&runtime, adapter.as_ref(), &payload) {
        diagnostic(
            error.envelope["error"]["message"]
                .as_str()
                .unwrap_or("Could not start background update"),
        );
    }
    let deps = HookDeps {
        push: runtime.search(),
        tool_observe: ToolObserveDeps {
            store: &runtime.store,
            fs: &runtime.fs,
            clock: &runtime.clock,
        },
        lifecycle: LifecycleDeps {
            store: &runtime.store,
            update: None,
        },
    };
    let response = run_hook(adapter.as_ref(), &payload, &deps, |_| None);
    if write(io::stdout().lock(), &response.stdout).is_err() {
        diagnostic("skill-issue: could not write hook response");
    }
    if !response.stderr.is_empty() && write(io::stderr().lock(), &response.stderr).is_err() {
        diagnostic("skill-issue: could not write hook diagnostic");
    }
    Ok(())
}

pub(crate) fn mcp() -> Result<(), Failure> {
    let runtime = Runtime::open(Local::gated()?)?;
    verify_unbound()?;
    let counter = AtomicU64::new(id()?);
    let context = McpContext {
        project_root: runtime.project(),
        library_root: &runtime.global_root,
        scoped_roots: &runtime.roots,
        verify_binding: &|| verify_unbound().map(|()| None),
        next_invocation_id: &|| counter.fetch_add(1, Ordering::Relaxed),
        load_receipt_timeout_ms: 30_000,
        server_version: VERSION,
    };
    let deps = McpDeps {
        search: runtime.search(),
        load: runtime.load(),
    };
    serve(
        io::stdin().lock(),
        io::stdout().lock(),
        &deps,
        &context,
        McpOptions::default(),
    )
    .map_err(|error| match error {
        McpServeError::Startup(error) => Failure::from(error),
        McpServeError::Transport(error) => Failure::from(error),
    })
}
