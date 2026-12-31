#![forbid(unsafe_code)]

use std::{env, path::PathBuf};

use serde_json::json;
use skill_issue_adapters::{
    clock::SystemClock,
    config::{AppPaths, CentralConfig},
    library_fs::ContainedLibraryFs,
    scorer_cache::SqliteScorerCache,
    sqlite_store::{SqliteStore, session_primary_key},
    systemone::SystemOneClient,
};
use skill_issue_application::{
    ports::{ClockPort, RootKind, ScopedSkillRoot, StateStorePort},
    pull::SearchDeps,
    push::{LifecycleDeps, ToolObserveDeps},
};
use skill_issue_domain::session::{HostIdentity, ScopeKey, SessionRef};
use skill_issue_harness::{
    HarnessId, adapter_for,
    protocol::{HookBinding, HookDeps, HookEventEvidence, run_hook},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Args {
    project: String,
    host: String,
    child: Option<String>,
    prompt: String,
}

fn parse_args() -> Result<Args> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 4 {
        return Err("Usage: seed_scored_session <project> <host> <child_or_empty> <prompt>".into());
    }
    Ok(Args {
        project: args[0].clone(),
        host: args[1].clone(),
        child: (!args[2].is_empty()).then(|| args[2].clone()),
        prompt: args[3].clone(),
    })
}

fn run_codex_hook(deps: &HookDeps<'_>, payload: &str, evidence: HookEventEvidence) -> Result<()> {
    let adapter = adapter_for(HarnessId::Codex);
    let response = run_hook(adapter.as_ref(), payload, deps, |_| Some(evidence));
    if !response.stderr.is_empty() {
        return Err(format!("Hook failed: {}", response.stderr).into());
    }
    Ok(())
}

fn ensure_root(
    deps: &HookDeps<'_>,
    store: &SqliteStore,
    root: &SessionRef,
    host: &str,
    now: i64,
) -> Result<()> {
    let registry = store.load_registry()?;
    if registry.sessions.contains_key(&root.key) {
        return Ok(());
    }
    let binding = HookBinding::from_verified_launcher(root.clone(), host.into(), None)
        .ok_or("Invalid root hook binding")?;
    let payload = json!({
        "hook_event_name": "SessionStart",
        "session_id": host,
        "source": "startup",
    })
    .to_string();
    run_codex_hook(
        deps,
        &payload,
        HookEventEvidence {
            binding,
            parent: None,
            event_id: format!("seed-start-{host}-{now}"),
            host_turn_id: None,
            event_ts_ms: now,
            mcp_insertion: None,
        },
    )
}

fn start_target(
    deps: &HookDeps<'_>,
    store: &SqliteStore,
    args: &Args,
    now: i64,
) -> Result<(SessionRef, HookBinding)> {
    let scope = ScopeKey::new(&args.project, &args.project);
    let root = SessionRef::try_root(HarnessId::Codex.into(), scope.clone(), &args.host)?;
    ensure_root(deps, store, &root, &args.host, now)?;
    let Some(child_id) = args.child.as_deref() else {
        let binding = HookBinding::from_verified_launcher(root.clone(), args.host.clone(), None)
            .ok_or("Invalid root binding")?;
        return Ok((root, binding));
    };
    let HostIdentity::Child(encoded) = HookBinding::child_identity(&args.host, child_id) else {
        return Err("Invalid child identity".into());
    };
    let child = SessionRef::try_child(HarnessId::Codex.into(), scope, encoded)?;
    let binding = HookBinding::from_verified_launcher(
        child.clone(),
        args.host.clone(),
        Some(child_id.into()),
    )
    .ok_or("Invalid child binding")?;
    let payload = json!({
        "hook_event_name": "SessionStart",
        "session_id": args.host,
        "child_id": child_id,
        "source": "fork",
    })
    .to_string();
    run_codex_hook(
        deps,
        &payload,
        HookEventEvidence {
            binding: binding.clone(),
            parent: Some(root),
            event_id: format!("seed-fork-{}-{child_id}-{now}", args.host),
            host_turn_id: None,
            event_ts_ms: now,
            mcp_insertion: None,
        },
    )?;
    Ok((child, binding))
}

fn build_prompt_event(args: &Args, prompt_id: &str) -> String {
    let mut prompt_event = json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": args.host,
        "prompt": args.prompt,
        "prompt_id": prompt_id,
    });
    if let Some(child_id) = &args.child {
        prompt_event["child_id"] = json!(child_id);
    }
    prompt_event.to_string()
}

fn open_fs(paths: &AppPaths) -> Result<ContainedLibraryFs> {
    let global_root = ScopedSkillRoot {
        scope_root_id: "global".into(),
        scope_kind: RootKind::Global,
        project_key: None,
        root_path: PathBuf::from(&paths.global_skill_root)
            .to_str()
            .ok_or("Invalid global root path")?
            .to_owned(),
        priority: 10,
        portable_namespace: Some("global".into()),
    };
    Ok(ContainedLibraryFs::new([global_root], &paths.backups_dir)?
        .with_cache_dir(&paths.cache_dir)?)
}

fn main() -> Result<()> {
    let args = parse_args()?;
    let paths = AppPaths::discover()?;
    let home = paths
        .global_skill_root
        .parent()
        .ok_or("Missing operator home")?;
    let config = CentralConfig::new(&paths.config_file).with_operator_home(home);
    let fs = open_fs(&paths)?;
    let store = SqliteStore::open(&paths.state_db)?;
    let cache = SqliteScorerCache::new(paths.scorer_cache_db());
    let scorer = SystemOneClient;
    let clock = SystemClock;
    let deps = HookDeps {
        push: SearchDeps {
            store: &store,
            config: &config,
            cache: &cache,
            scorer: &scorer,
            clock: &clock,
        },
        tool_observe: ToolObserveDeps {
            store: &store,
            fs: &fs,
            clock: &clock,
        },
        lifecycle: LifecycleDeps {
            store: &store,
            update: None,
        },
    };
    let now = i64::try_from(clock.now_ms())?;
    let (target, binding) = start_target(&deps, &store, &args, now)?;
    let prompt_id = format!("seed-prompt-{}-{now}", args.host);
    let payload = build_prompt_event(&args, &prompt_id);
    run_codex_hook(
        &deps,
        &payload,
        HookEventEvidence {
            binding,
            parent: None,
            event_id: prompt_id,
            host_turn_id: Some(format!("turn-{now}")),
            event_ts_ms: now + 1,
            mcp_insertion: None,
        },
    )?;
    println!("{}", session_primary_key(&target.key));
    Ok(())
}
