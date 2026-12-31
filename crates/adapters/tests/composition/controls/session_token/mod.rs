mod budget;
mod negative;
mod resource;

use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use rusqlite::Connection;
use serde_json::{Value, json};
use skill_issue_adapters::{clock::SystemClock, library_fs::ContainedLibraryFs};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{ClockPort, RootKind, ScopedSkillRoot, StateStorePort},
    pull::{LoadDeps, SearchDeps},
    push::{
        LifecycleDeps, McpInvocation, McpLoadPayload, McpLoadSkillObservation,
        McpVisibilityReceipt, ToolInput, ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest,
        handle_tool_observed,
    },
};
use skill_issue_domain::{
    activation::SESSION_START_SKILL_POLICY,
    identity::is_valid_session_token,
    session::{BindingStatus, DeliveryChannel, HarnessNamespace, ScopeKey, SessionRef},
};
use skill_issue_harness::{
    HarnessId, adapter_for,
    mcp::{McpContext, McpDeps, McpOptions, McpServeError, serve},
    protocol::{HookBinding, HookDeps, HookEventEvidence, run_hook},
};

use crate::{CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_hook_context};

fn write_skill(root: &Path, id: &str, desc: &str, body: &str) -> TestResult {
    let dir = root.join(id);
    fs::create_dir_all(&dir)?;
    let text =
        format!("---\nname: {id}\ndescription: {desc}\nkeywords: [{id}, sql]\n---\n{body}\n");
    fs::write(dir.join("SKILL.md"), text)?;
    Ok(())
}

fn setup_project_env(
    env: &mut CompositionEnv,
    project_skill_id: &str,
    project_body: &str,
) -> TestResult<ScopedSkillRoot> {
    let project_dir = env.dir.path().join("project-skills");
    write_skill(
        &project_dir,
        project_skill_id,
        "Project-scoped SQL tuning",
        project_body,
    )?;
    let project_root = ScopedSkillRoot {
        scope_root_id: "project:main".into(),
        scope_kind: RootKind::Project,
        priority: 100,
        project_key: Some("/project".into()),
        root_path: project_dir.to_str().ok_or("non-utf8 path")?.into(),
        portable_namespace: None,
    };
    let roots = [env.root.clone(), project_root.clone()];
    env.fs = ContainedLibraryFs::new(roots.clone(), env.dir.path().join("backups"))?;
    index_library(
        &IndexDeps {
            store: &env.store,
            fs: &env.fs,
        },
        &roots,
    )?;
    Ok(project_root)
}

pub(super) fn run_mcp_raw(
    env: &CompositionEnv,
    binding: Option<HookBinding>,
    requests: &[Value],
    writer: impl Write,
) -> Result<(), McpServeError> {
    let input = requests
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let deps = McpDeps {
        search: SearchDeps {
            store: &env.store,
            cache: &env.cache,
            scorer: &skill_issue_adapters::systemone::SystemOneClient,
            config: &env.config,
            clock: env.clock.as_ref(),
        },
        load: LoadDeps {
            store: &env.store,
            fs: &env.fs,
            clock: env.clock.as_ref(),
        },
    };
    let counter = AtomicU64::new(500);
    serve(
        Cursor::new(input.as_bytes()),
        writer,
        &deps,
        &McpContext {
            project_root: "/project",
            library_root: &env.root,
            scoped_roots: std::slice::from_ref(&env.root),
            verify_binding: &|| Ok(binding.clone()),
            next_invocation_id: &|| counter.fetch_add(1, Ordering::SeqCst),
            load_receipt_timeout_ms: 5_000,
            server_version: "0.0.0",
        },
        McpOptions::default(),
    )
}

pub(super) fn mcp_init() -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}
    })
}

pub(super) fn mcp_initialized() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

pub(super) fn mcp_tool_call(id: u64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
}

fn extract_policy_token(resp: &skill_issue_harness::Response) -> TestResult<String> {
    let frame: Value = serde_json::from_str(&resp.stdout)?;
    let ctx = frame["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .ok_or("missing SessionStart additionalContext")?;
    let suffix = ctx
        .strip_prefix(SESSION_START_SKILL_POLICY)
        .ok_or("missing canonical policy prefix")?;
    let token = suffix
        .strip_prefix("Session delivery token: ")
        .and_then(|rest| rest.strip_suffix(" (pass as session_token to load_skill).\n"))
        .ok_or("missing session delivery token line")?;
    Ok(token.to_owned())
}

fn run_session_start(
    env: &CompositionEnv,
    binding: &HookBinding,
    t0: u64,
) -> TestResult<skill_issue_harness::Response> {
    let hook_deps = HookDeps {
        push: env.push_deps(),
        tool_observe: ToolObserveDeps {
            store: &env.store,
            fs: &env.fs,
            clock: env.clock.as_ref(),
        },
        lifecycle: LifecycleDeps {
            store: &env.store,
            update: None,
        },
    };
    let ts = i64::try_from(t0)?;
    Ok(run_hook(
        adapter_for(HarnessId::Codex).as_ref(),
        r#"{"hook_event_name":"SessionStart","session_id":"gateway-sess","source":"startup"}"#,
        &hook_deps,
        |_| {
            Some(HookEventEvidence {
                binding: binding.clone(),
                parent: None,
                event_id: "start-gw".into(),
                host_turn_id: None,
                event_ts_ms: ts,
                mcp_insertion: None,
            })
        },
    ))
}

fn assert_token_gateway_replies(search_reply: &Value, load_reply: &Value) {
    let search_body = &search_reply["result"]["structuredContent"];
    assert_eq!(search_body["session_binding"], "bound");
    assert_eq!(search_body["results"][0]["skill_id"], "proj-opt");
    let load_body = &load_reply["result"]["structuredContent"];
    assert_eq!(load_body["session_binding"], "bound");
    assert_eq!(load_body["delivery_state"], "load_requested");
    assert_eq!(load_body["context_generation"], 1);
    assert!(load_body["invocation_id"].as_u64().is_some());
    assert!(
        load_body["content"]
            .as_str()
            .is_some_and(|text| text.contains("Project SQL body."))
    );
}

#[test]
fn unbound_mcp_load_with_valid_token_delivers_project_skill_and_suppresses_dup() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| {
        HttpReply::ok_json(
            r#"{"answers":{"s0":{"type":"noul","noul":0.1},"s1":{"type":"noul","noul":0.95}}}"#,
        )
    }))?;
    let t0 = SystemClock.now_ms();
    let mut env = CompositionEnv::build(
        t0,
        &[("global-opt", "Global SQL guide")],
        server.endpoint.clone(),
    )?;
    setup_project_env(&mut env, "proj-opt", "Project SQL body.")?;
    let fresh_session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project"),
        "gateway-sess",
    )?;
    let fresh_binding =
        HookBinding::from_verified_launcher(fresh_session.clone(), "gateway-sess".into(), None)
            .ok_or("invalid binding")?;

    // Act
    let token = extract_policy_token(&run_session_start(&env, &fresh_binding, t0)?)?;
    let prompt_1 = env.run_prompt_with_binding(
        fresh_binding.clone(),
        json!({"hook_event_name":"UserPromptSubmit","session_id":"gateway-sess","prompt":"optimize project sql","prompt_id":"p1"}),
        "p1",
        None,
    )?;
    let prompt_1_ctx = decode_hook_context(&prompt_1)?;
    let search_reply = env.mcp_call(
        "search_skills",
        json!({"query": "proj-opt", "session_token": token}),
        false,
    )?;
    let load_reply = env.mcp_call(
        "load_skill",
        json!({"skill_id": "proj-opt", "session_token": token}),
        false,
    )?;
    let snap = env
        .store
        .load_session_snapshot(&fresh_session, t0 + 100)?
        .ok_or("missing session snapshot")?;
    let delivered_events: u64 = Connection::open(env.store.path())?.query_row(
        "SELECT COUNT(*) FROM state_events WHERE event_type = 'skill_state_changed'",
        [],
        |r| r.get(0),
    )?;
    env.clock.set(t0 + 2_000);
    let prompt_2 = env.run_prompt_with_binding(
        fresh_binding,
        json!({"hook_event_name":"UserPromptSubmit","session_id":"gateway-sess","prompt":"tune project sql again","prompt_id":"p2"}),
        "p2",
        None,
    )?;
    let posts = server.finish()?;

    // Assert
    assert!(is_valid_session_token(&token));
    assert!(prompt_1_ctx.contains(&format!(
        "Load with load_skill(skill_id, session_token=\"{token}\")."
    )));
    assert_token_gateway_replies(&search_reply, &load_reply);
    let binding = snap
        .bindings
        .iter()
        .find(|b| b.key.skill_id == "proj-opt")
        .ok_or("missing proj-opt binding")?;
    assert_eq!(binding.status, BindingStatus::Delivered);
    assert_eq!(binding.delivered_via, Some(DeliveryChannel::Mcp));
    assert!(delivered_events >= 2);
    assert_eq!(prompt_2.stdout, "");
    assert!(posts >= 2);
    Ok(())
}

#[test]
fn post_tool_use_receipt_after_token_confirmed_delivery_is_idempotent_noop() -> TestResult {
    // Arrange
    let t0 = SystemClock.now_ms();
    let (server, env) = CompositionEnv::build_idle(t0, &[("sql-opt", "SQL tuning")])?;
    let token = env
        .store
        .ensure_session_delivery_token(&env.session, t0)?
        .ok_or("missing token")?;
    let load_reply = env.mcp_call(
        "load_skill",
        json!({"skill_id": "sql-opt", "session_token": token}),
        false,
    )?;
    let body = &load_reply["result"]["structuredContent"];
    let invocation_id = body["invocation_id"]
        .as_u64()
        .ok_or("missing invocation_id")?;
    let content = body["content"]
        .as_str()
        .ok_or("missing content")?
        .to_owned();
    let record = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("missing skill record")?;
    let ts = i64::try_from(t0)?;
    let receipt = McpVisibilityReceipt::from_verified_insertion(
        &env.fs,
        McpInvocation {
            session: env.session.clone(),
            tool_id: "tool-1".into(),
            bound_id: Some(invocation_id),
            channel: DeliveryChannel::Mcp,
            key: record.key,
            event_ts_ms: ts,
        },
        &content,
        true,
        ts,
    );
    let obs = build_load_observation(body, invocation_id, content)?;

    // Act
    let outcome = handle_tool_observed(
        &ToolObserveDeps {
            store: &env.store,
            fs: &env.fs,
            clock: env.clock.as_ref(),
        },
        &ToolObserveRequest {
            session: env.session.clone(),
            tool_id: "tool-1".into(),
            input: ToolInput::McpLoadSkill {
                observation: Box::new(obs),
                visibility_receipt: Some(Box::new(receipt)),
            },
            workspace_rel_path: None,
            host_receipt: None,
            event_ts_ms: ts,
        },
    );
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 10)?
        .ok_or("missing snapshot")?;
    let posts = server.finish()?;

    // Assert
    assert_eq!(posts, 0);
    assert_eq!(outcome, ToolObserveOutcome::NoOp);
    let binding = snap
        .bindings
        .iter()
        .find(|b| b.key.skill_id == "sql-opt")
        .ok_or("missing binding")?;
    assert_eq!(binding.status, BindingStatus::Delivered);
    assert_eq!(binding.delivered_via, Some(DeliveryChannel::Mcp));
    Ok(())
}

fn build_load_observation(
    body: &Value,
    invocation_id: u64,
    content: String,
) -> TestResult<McpLoadSkillObservation> {
    Ok(McpLoadSkillObservation {
        requested_skill: Some("sql-opt".into()),
        expected_fingerprint: None,
        input_conflict: false,
        has_range: false,
        is_error: false,
        truncated: Some(false),
        ranged_or_partial: Some(false),
        has_raw_response: true,
        response: Some(McpLoadPayload {
            schema_version: "1".into(),
            session_binding: "bound".into(),
            context_generation: Some(1),
            scope_root_id: "global".into(),
            skill_id: "sql-opt".into(),
            content,
            content_fingerprint: body["content_fingerprint"]
                .as_str()
                .ok_or("missing fp")?
                .into(),
            file_sha256: body["file_sha256"].as_str().ok_or("missing sha")?.into(),
            total_bytes: body["total_bytes"].as_u64().ok_or("missing bytes")?,
            offset_bytes: 0,
            returned_bytes: body["returned_bytes"].as_u64().ok_or("missing ret")?,
            next_offset: None,
            truncated: false,
            invocation_id: Some(invocation_id),
        }),
        diagnostic: None,
    })
}
