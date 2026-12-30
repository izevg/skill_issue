use std::{
    env, fs,
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

use serde_json::json;
use skill_issue_application::{
    ports::{ClockPort, ConfigPort, LibraryFsPort},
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

fn schedule_update(runtime: &Runtime, event: &SkillEvent) -> Result<(), Failure> {
    if !matches!(event, SkillEvent::SessionStart { .. }) {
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
    let local = Local::gated()?;
    let mut payload = String::new();
    io::stdin()
        .lock()
        .take(MAX_PAYLOAD + 1)
        .read_to_string(&mut payload)?;
    if payload.len() as u64 > MAX_PAYLOAD {
        return Err(Failure::usage("Hook payload exceeds its size limit"));
    }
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
    if let Err(error) = schedule_update(&runtime, &event) {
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

fn emit_hook(response: Response) -> Result<(), Failure> {
    if write(io::stdout().lock(), &response.stdout).is_err() {
        diagnostic("skill-issue: could not write hook response");
    }
    if !response.stderr.is_empty() && write(io::stderr().lock(), &response.stderr).is_err() {
        diagnostic("skill-issue: could not write hook diagnostic");
    }
    Ok(())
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
    let canonical = git_value("workspace", dunce::canonicalize(path))?;
    for ancestor in canonical.ancestors() {
        let dot_git = ancestor.join(".git");
        let meta = match fs::symlink_metadata(&dot_git) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                git_diagnostic("git_metadata", err.kind());
                return None;
            }
            Ok(meta) => meta,
        };
        return git_entry_scope(ancestor, &dot_git, meta);
    }
    let dir = canonical.to_str()?.to_owned();
    Some((dir.clone(), dir))
}

fn git_entry_scope(root: &Path, dot_git: &Path, meta: fs::Metadata) -> Option<(String, String)> {
    let worktree = root.to_str()?.to_owned();
    let project = if meta.is_dir() {
        worktree.clone()
    } else if meta.is_file() {
        resolve_worktree_project(dot_git, root)?
    } else {
        git_diagnostic("git_metadata", io::ErrorKind::InvalidData);
        return None;
    };
    Some((project, worktree))
}

fn git_value<T>(stage: &str, result: io::Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            git_diagnostic(stage, error.kind());
            None
        }
    }
}

fn resolve_worktree_project(dot_git: &Path, worktree_root: &Path) -> Option<String> {
    let text = git_value("git_file_read", fs::read_to_string(dot_git))?;
    let raw = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("gitdir:"))
        .map(str::trim);
    let Some(raw) = raw.filter(|value| !value.is_empty()) else {
        git_diagnostic("git_file_read", io::ErrorKind::InvalidData);
        return None;
    };
    let gitdir = git_value("gitdir", dunce::canonicalize(worktree_root.join(raw)))?;
    let common = worktree_common_dir(&gitdir)?;
    common.parent()?.to_str().map(str::to_owned)
}

fn worktree_common_dir(gitdir: &Path) -> Option<std::path::PathBuf> {
    match fs::read_to_string(gitdir.join("commondir")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Some(gitdir.parent()?.parent()?.to_path_buf())
        }
        result => {
            let rel = git_value("commondir_read", result)?;
            if rel.trim().is_empty() {
                git_diagnostic("commondir_read", io::ErrorKind::InvalidData);
                return None;
            }
            git_value("commondir", dunce::canonicalize(gitdir.join(rel.trim())))
        }
    }
}

pub(crate) fn mcp() -> Result<(), Failure> {
    let runtime = Runtime::open(Local::gated()?)?;
    verify_unbound()?;
    let counter = AtomicU64::new(id()?);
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
