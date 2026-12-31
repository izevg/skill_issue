use std::{
    env,
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

use serde_json::json;
use skill_issue_application::{
    ApplicationError,
    ports::{ClockPort, ConfigPort, GlobalConfig, LibraryFsPort},
    push::{LifecycleDeps, LifecycleEvent, ToolObserveDeps, handle_lifecycle_event},
    update::{UpdateDeps, run_update},
};
use skill_issue_domain::{
    session::{HostIdentity, ScopeKey, SessionKey, SessionRef},
    update::UpdateInvocationMode,
};
use skill_issue_harness::{
    HarnessId, Response, SessionHint, SkillEvent, SkillOutcome, adapter_for,
    mcp::{McpContext, McpDeps, McpOptions, McpServeError, serve},
    protocol::{HookBinding, HookDeps, HookEventEvidence, run_hook},
};

#[cfg(test)]
#[path = "tests/host.rs"]
mod tests;

use crate::{
    VERSION,
    args::Update,
    output::{Failure, ResultOutput, diagnostic, write},
    runtime::{Local, Runtime, id, verify_unbound},
};

pub(super) fn update(local: &Local, args: Update) -> Result<ResultOutput, Failure> {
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
    event: &SkillEvent,
    load_config: impl FnOnce() -> Result<GlobalConfig, ApplicationError>,
    spawn: impl FnOnce() -> io::Result<()>,
) -> Result<(), Failure> {
    if !matches!(event, SkillEvent::SessionStart { .. }) {
        return Ok(());
    }
    let cfg = load_config()?;
    if cfg.no_update_env || !cfg.update_check {
        return Ok(());
    }
    spawn()?;
    Ok(())
}

fn spawn_background_update(executable: &Path) -> io::Result<()> {
    let mut command = Command::new(executable);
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
    let local = Local::gated()?;
    let payload = read_hook_payload(io::stdin().lock())?;
    let adapter = adapter_for(harness);
    // Plain tool observations carry no trusted invocation. Even opening the store can
    // run recovery, so acknowledge them before constructing the stateful runtime.
    let event = match adapter.parse_event(&payload) {
        Err(error) => return emit_hook(adapter.fail_open(None, &error.to_string())),
        Ok(tool @ (SkillEvent::ToolObserved { .. } | SkillEvent::Ignore { .. })) => {
            return emit_hook(adapter.render(&tool, &SkillOutcome::Silent));
        }
        Ok(event) => event,
    };
    let runtime = Runtime::open(local)?;
    if let Err(error) = schedule_update(
        &event,
        || runtime.local.config.load_global_config(),
        || spawn_background_update(&env::current_exe()?),
    ) {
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
    emit_hook(run_hook(adapter.as_ref(), &payload, &deps, |hint| {
        resolve_hook_evidence(&runtime, &deps.lifecycle, &event, hint)
    }))
}

fn read_hook_payload(input: impl Read) -> Result<String, Failure> {
    const MAX_PAYLOAD: u64 = 4 * 1024 * 1024;
    let mut payload = String::new();
    input.take(MAX_PAYLOAD + 1).read_to_string(&mut payload)?;
    if payload.len() as u64 > MAX_PAYLOAD {
        return Err(Failure::usage("Hook payload exceeds its size limit"));
    }
    Ok(payload)
}

fn emit_hook(response: Response) -> Result<(), Failure> {
    emit_hook_to(response, io::stdout(), io::stderr(), diagnostic);
    Ok(())
}

fn emit_hook_to(
    response: Response,
    stdout: impl Write,
    stderr: impl Write,
    mut report: impl FnMut(&str),
) {
    if write(stdout, &response.stdout).is_err() {
        report("skill-issue: could not write hook response");
    }
    if !response.stderr.is_empty() && write(stderr, &response.stderr).is_err() {
        report("skill-issue: could not write hook diagnostic");
    }
}

fn resolve_hook_evidence(
    runtime: &Runtime,
    lifecycle: &LifecycleDeps<'_>,
    event: &SkillEvent,
    hint: &SessionHint,
) -> Option<HookEventEvidence> {
    // Stdin alone provides neither a verified invocation nor a replay-stable timestamp.
    if matches!(event, SkillEvent::ToolObserved { .. }) {
        return None;
    }
    let (host_id, key, scope) = build_hook_scope(hint)?;
    let sessions = match runtime.store.list_sessions() {
        Ok(sessions) => sessions,
        Err(error) => {
            diagnostic(&format!("skill-issue: hook session lookup failed: {error}"));
            return None;
        }
    };
    let existing = sessions
        .iter()
        .find(|item| item.key == key && item.scope == scope)
        .cloned();
    let parent = resolve_parent(
        &sessions,
        &key,
        &scope,
        host_id,
        hint.child_id_opt.as_deref(),
    );
    let now_ms = i64::try_from(runtime.clock.now_ms()).unwrap_or(i64::MAX);
    let (event_id, host_turn_id) = hook_event_identity(runtime, event, now_ms);
    let session = existing.unwrap_or_else(|| {
        let fresh = SessionRef {
            key,
            scope,
            generation: 1,
        };
        if should_autostart(event) {
            autostart_session(lifecycle, &fresh, parent.as_ref(), &event_id, now_ms);
        }
        fresh
    });
    let binding = HookBinding::from_verified_launcher(
        session,
        host_id.to_owned(),
        hint.child_id_opt.clone(),
    )?;
    Some(HookEventEvidence {
        binding,
        parent,
        event_id,
        host_turn_id,
        event_ts_ms: now_ms,
        mcp_insertion: None,
    })
}

fn build_hook_scope(hint: &SessionHint) -> Option<(&str, SessionKey, ScopeKey)> {
    let host_id = hint.host_session_id.as_deref()?.trim();
    if host_id.is_empty() {
        return None;
    }
    let workspace = hint
        .cwd
        .as_deref()
        .or_else(|| hint.roots.first().map(String::as_str))?;
    let (project_root, worktree_id) = resolve_git_scope(Path::new(workspace))?;
    let host = match hint.child_id_opt.as_deref() {
        Some(child) if !child.trim().is_empty() => HookBinding::child_identity(host_id, child),
        _ => HostIdentity::Root(host_id.to_owned()),
    };
    let key = SessionKey {
        harness: hint.harness_id.into(),
        host,
    };
    Some((host_id, key, ScopeKey::new(project_root, worktree_id)))
}

fn should_autostart(event: &SkillEvent) -> bool {
    match event {
        SkillEvent::PromptSubmit { .. } | SkillEvent::Compact { .. } => true,
        SkillEvent::SessionStart { source, .. } => source.as_deref() == Some("clear"),
        _ => false,
    }
}

fn autostart_session(
    lifecycle: &LifecycleDeps<'_>,
    session: &SessionRef,
    parent: Option<&SessionRef>,
    event_id: &str,
    now_ms: i64,
) {
    let start_ts = now_ms.saturating_sub(1);
    let lifecycle_event = match parent {
        Some(parent_ref) => LifecycleEvent::ForkSession {
            parent: parent_ref.clone(),
            child: session.clone(),
            event_ts_ms: start_ts,
        },
        None => LifecycleEvent::SessionStart {
            session: session.clone(),
            source_id: format!("autostart:{event_id}"),
            event_ts_ms: start_ts,
        },
    };
    if let Err(error) = handle_lifecycle_event(lifecycle, lifecycle_event) {
        diagnostic(&format!("skill-issue: hook session init failed: {error}"));
    }
}

fn resolve_parent(
    sessions: &[SessionRef],
    child_key: &SessionKey,
    scope: &ScopeKey,
    host_id: &str,
    child_id: Option<&str>,
) -> Option<SessionRef> {
    child_id?;
    let parent_key = SessionKey {
        harness: child_key.harness.clone(),
        host: HostIdentity::Root(host_id.to_owned()),
    };
    sessions
        .iter()
        .find(|item| item.key == parent_key && &item.scope == scope)
        .cloned()
}

fn hook_event_identity(
    runtime: &Runtime,
    event: &SkillEvent,
    now_ms: i64,
) -> (String, Option<String>) {
    match event {
        SkillEvent::PromptSubmit {
            prompt,
            prompt_id,
            turn_id,
            ..
        } => {
            let id = prompt_id.clone().unwrap_or_else(|| {
                let digest = runtime.fs.sha256_hex(prompt.as_bytes());
                let short = &digest[..digest.len().min(12)];
                format!(
                    "prompt:{}:{short}:{now_ms}",
                    turn_id.as_deref().unwrap_or("0")
                )
            });
            (id, turn_id.clone())
        }
        _ => (format!("lifecycle:{now_ms}"), None),
    }
}

fn git_diagnostic(stage: &str, kind: io::ErrorKind) {
    diagnostic(&format!(
        "skill-issue: git_scope_degraded stage={stage} kind={kind:?}"
    ));
}

fn resolve_git_scope(path: &Path) -> Option<(String, String)> {
    match crate::project::resolve_git_scope(path) {
        Ok(scope) => Some((
            scope.project_root.to_str()?.to_owned(),
            scope.worktree_root.to_str()?.to_owned(),
        )),
        Err(error) => {
            git_diagnostic(error.stage, error.kind);
            None
        }
    }
}

pub(crate) fn mcp() -> Result<(), Failure> {
    let runtime = Runtime::open(Local::gated()?)?;
    verify_unbound()?;
    let counter = AtomicU64::new(id(getrandom::fill)?);
    let shared_roots: Vec<_> = runtime
        .roots
        .iter()
        .filter(|root| root.project_key.is_none())
        .cloned()
        .collect();
    let context = McpContext {
        project_root: runtime.project(),
        library_root: &runtime.global_root,
        scoped_roots: &shared_roots,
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
