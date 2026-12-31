//! Cross-channel continuity through independently verified parent and child bindings.

use std::sync::Arc;

use rusqlite::Connection;
use serde_json::{Value, json};
use skill_issue_adapters::{clock::SystemClock, sqlite_store::SqliteStore};
use skill_issue_application::ports::{
    ClockPort, LifecycleCommitOutcome, LifecycleTransition, SessionEventMeta, SessionSnapshot,
    StateStorePort,
};
use skill_issue_domain::session::{
    BindingStatus, EventReceipt, SessionRef, TerminalClass, TransitionOutcome,
};
use skill_issue_harness::{Response, protocol::HookBinding};

use super::{hook_frame, required_with_token};
use crate::{CompositionEnv, HttpReply, LoopbackServer, TestResult, full_terminal};

const FINGERPRINT: &str = "sha256:0f6e5693fad94e5d40d780a125350050d4d0bbb681b5842a26c5bf6fdc0af9e0";
const DIGEST: &str = "sha256:b18c6f94b8ec9b4e9fb6381c19b879b260765c1fa189b6736d4a9877a1b15486";

fn transcript(content: Value, failed: bool) -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"result":{"capabilities":{"tools":{}},
            "protocolVersion":"2025-06-18","serverInfo":{"name":"skill-issue","version":"0.0.0"}}}),
        json!({"jsonrpc":"2.0","id":2,"result":{"isError":failed,
            "content":[{"type":"text","text":content}],"structuredContent":content}}),
    ]
}

fn search_frames() -> Vec<Value> {
    transcript(
        json!({
            "schema_version":"1","session_binding":"bound","query":"sql","count":1,
            "ranker":"systemone","method":"noul","degraded_reason":null,
            "results":[{"content_fingerprint":FINGERPRINT,"delivery_state":"recommended",
                "description":"SQL tuning","keywords":["sql-opt","sql","format"],"name":"sql-opt",
                "resource_count":0,"scope_root_id":"global","score_bps":9000,"skill_id":"sql-opt",
                "tier":"required","token_estimate":25,"version":"0.0.0"}]
        }),
        false,
    )
}

fn load_frames(root: &str, invocation: u64) -> Vec<Value> {
    transcript(
        json!({
            "schema_version":"1","session_binding":"bound","context_generation":1,
            "skill_id":"sql-opt","invocation_id":invocation,"delivery_state":"load_requested",
            "content":"---\nname: sql-opt\ndescription: SQL tuning\nkeywords: [sql-opt, sql, format]\n---\nGuide for sql-opt.\n",
            "content_fingerprint":FINGERPRINT,"file_sha256":DIGEST,"description":"SQL tuning",
            "name":"sql-opt","next_offset":null,"offset_bytes":0,"resources":[],"returned_bytes":98,
            "scope_root_id":"global","token_estimate":25,"total_bytes":98,"truncated":false,"version":"0.0.0",
            "provenance":{"rel_path":"sql-opt/SKILL.md","root_path":root,"scope_kind":"global","shadowed_scope_root_ids":[]}
        }),
        false,
    )
}

fn status_frames(root: &str, host: &str) -> Vec<Value> {
    transcript(
        json!({
            "schema_version":"1","session_binding":"bound","store_healthy":true,"catalog_revision":1,
            "degraded_reasons":[],"indexed_skills":1,"issue_count":0,"library_root":root,
            "scoped_roots":[{"root_path":root,"scope_kind":"global","scope_root_id":"global"}],
            "scorer":{"circuit_breaker":"closed","configured":true,"endpoint_host":host,
                "last_error_kind":null,"model_pin":"systemone-2026-10","retry_until_ms":0,
                "privacy_allowlist":{"auth":true,"catalog_metadata":true,"changed_paths":false,
                    "current_request":true,"dialogue_history":false,"doctor_probe":true,
                    "project_instructions":false,"read_signals":false}},
            "session":{"context_generation":1,"skills":[{"delivered_via":"mcp","delivery_state":"delivered",
                "scope_root_id":"global","skill_id":"sql-opt"}]}
        }),
        false,
    )
}

struct Actor {
    session: SessionRef,
    binding: HookBinding,
    child: Option<&'static str>,
}

impl Actor {
    fn parent(env: &CompositionEnv) -> TestResult<Self> {
        Ok(Self {
            session: env.session.clone(),
            binding: env.binding()?,
            child: None,
        })
    }

    fn fork(&self, env: &CompositionEnv) -> TestResult<(Self, LifecycleCommitOutcome)> {
        let mut session = self.session.clone();
        session.key.host = HookBinding::child_identity("root-1", "child-1");
        let child = Some("child-1");
        let binding = HookBinding::from_verified_launcher(
            session.clone(),
            "root-1".into(),
            child.map(str::to_owned),
        )
        .ok_or("Invalid child binding")?;
        let outcome = env.store.apply_lifecycle(&LifecycleTransition::Fork {
            parent: self.session.clone(),
            child: session.clone(),
            event_ts_ms: i64::try_from(env.clock.now_ms())?,
        })?;
        Ok((
            Self {
                session,
                binding,
                child,
            },
            outcome,
        ))
    }

    fn prompt(&self, env: &CompositionEnv, id: &str, text: &str) -> TestResult<Response> {
        env.run_prompt_with_binding(
            self.binding.clone(),
            json!({
                "hook_event_name":"UserPromptSubmit","session_id":"root-1","child_id":self.child,
                "prompt":text,"prompt_id":id,
            }),
            id,
            None,
        )
    }

    fn call(&self, env: &CompositionEnv, tool: &str, args: Value) -> TestResult<Vec<Value>> {
        let mut frames = env.mcp_call_for_binding(
            &env.store,
            "/project",
            Some(self.binding.clone()),
            tool,
            args,
        )?;
        let text = frames[1]["result"]["content"][0]["text"]
            .as_str()
            .ok_or("Missing MCP text payload")?;
        frames[1]["result"]["content"][0]["text"] = serde_json::from_str(text)?;
        Ok(frames)
    }
}

#[derive(Debug, PartialEq)]
struct Journey {
    hook: (i32, Value, String),
    search: Vec<Value>,
    load: Vec<Value>,
    confirmed: TransitionOutcome,
    request_at: Option<i64>,
    receipt_at: Option<i64>,
    status: Vec<Value>,
    next: Response,
    applied: u64,
}

fn journey(env: &mut CompositionEnv, who: &Actor, start: u64) -> TestResult<Journey> {
    env.clock.set(start);
    let hook = hook_frame(who.prompt(env, "first", "optimize sql query")?)?;
    env.clock.set(start + 2_000);
    let search = who.call(env, "search_skills", json!({"query":"sql","limit":5}))?;
    let load = who.call(env, "load_skill", json!({"skill_id":"sql-opt"}))?;
    let invocation_id = load[1]["result"]["structuredContent"]["invocation_id"]
        .as_u64()
        .ok_or("Missing invocation")?;
    let row = env
        .store
        .load_skill_record("/project", "sql-opt")?
        .ok_or("Missing skill")?;
    env.clock.set(start + 2_001);
    let at = i64::try_from(env.clock.now_ms())?;
    let confirmed = env.store.apply_load_terminal_report(&full_terminal(
        &who.session,
        &row,
        invocation_id,
        at,
        at,
    ))?;
    env.store = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let evidence = env.store.load_registry()?.receipts;
    let timestamp = |receipt| evidence.get(&(who.session.key.clone(), receipt)).copied();
    let request_at = timestamp(EventReceipt::RequestLoad {
        generation: 1,
        invocation_id,
    });
    let receipt_at = timestamp(EventReceipt::LoadTerminal {
        generation: 1,
        invocation_id,
        class: TerminalClass::FullSuccess,
    });
    let status = who.call(env, "skill_status", json!({}))?;
    env.clock.set(start + 4_000);
    let next = who.prompt(env, "next", "tune another sql index")?;
    let applied = env
        .store
        .load_session_snapshot(&who.session, start + 4_000)?
        .ok_or("Missing live session")?
        .last_applied_turn_seq;
    Ok(Journey {
        applied,
        hook,
        search,
        load,
        confirmed,
        request_at,
        receipt_at,
        status,
        next,
    })
}

fn delivered(root: &str, host: &str, invocation: u64, start: i64, token: &str) -> Journey {
    Journey {
        hook: required_with_token("sql-opt", token),
        search: search_frames(),
        load: load_frames(root, invocation),
        confirmed: TransitionOutcome::Applied,
        request_at: Some(start + 2_000),
        receipt_at: Some(start + 2_001),
        status: status_frames(root, host),
        next: Response::default(),
        applied: 2,
    }
}

fn debits(env: &CompositionEnv) -> TestResult<Vec<Value>> {
    let db = Connection::open(env.store.path())?;
    let rows = db
        .prepare("SELECT scope_json FROM endpoint_debits ORDER BY permit_id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.iter()
        .map(|s| serde_json::from_str(s).map_err(Into::into))
        .collect()
}

fn charged(actor: &Actor, operation: &str) -> [Value; 2] {
    let id = actor.session.key.canonical_session_id();
    [
        json!({"prompt_turn":{"session_id":id,"turn_seq":1}}),
        json!({"bound_search":{"session_id":id,"operation_id":operation,"turn_seq":null}}),
    ]
}

#[test]
fn r16_parent_and_child_share_durable_state_across_hook_mcp_and_reopen() -> TestResult {
    // Arrange
    let server = LoopbackServer::start(Arc::new(|_, _| {
        HttpReply::ok_json(r#"{"answers":{"s0":{"type":"noul","noul":0.90}}}"#)
    }))?;
    let t0 = SystemClock.now_ms();
    let at = i64::try_from(t0)?;
    let mut env = CompositionEnv::build(t0, &[("sql-opt", "SQL tuning")], server.endpoint.clone())?;
    let host = server
        .endpoint
        .base_url()
        .trim_start_matches("http://")
        .to_owned();
    let root = env.root.root_path.clone();
    let parent = Actor::parent(&env)?;
    // Act
    let (child, forked) = parent.fork(&env)?;
    let first = journey(&mut env, &parent, t0)?;
    let parent_token = env
        .store
        .ensure_session_delivery_token(&parent.session, t0)?
        .ok_or("Missing parent token")?;
    let second = journey(&mut env, &child, t0 + 6_000)?;
    let child_token = env
        .store
        .ensure_session_delivery_token(&child.session, t0 + 6_000)?
        .ok_or("Missing child token")?;
    let ledger = debits(&env)?;
    env.clock.set(t0 + 11_000);
    let (p, stale_parent, new_parent) = invalidate(&env, &parent)?;
    let (c, stale_child, new_child) = invalidate(&env, &child)?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(forked, LifecycleCommitOutcome::Applied);
    assert_eq!(first, delivered(&root, &host, 102, at, &parent_token));
    assert_eq!(
        second,
        delivered(&root, &host, 104, at + 6_000, &child_token)
    );
    assert_eq!(
        ledger,
        [charged(&parent, "mcp:101"), charged(&child, "mcp:103")].concat()
    );
    assert_eq!([p, c], [LifecycleCommitOutcome::Applied; 2]);
    assert_eq!(stale_parent, transcript(conflict(), true));
    assert_eq!(stale_child, transcript(conflict(), true));
    assert_eq!(
        new_parent.session,
        SessionRef {
            generation: 2,
            ..parent.session
        }
    );
    assert_eq!(new_parent.bindings.len(), 1);
    assert_eq!(new_parent.bindings[0].status, BindingStatus::Deactivated);
    assert_eq!(
        new_child.session,
        SessionRef {
            generation: 2,
            ..child.session
        }
    );
    assert_eq!(new_child.bindings.len(), 1);
    assert_eq!(new_child.bindings[0].status, BindingStatus::Deactivated);
    assert_eq!(posts, 4);
    Ok(())
}

fn conflict() -> Value {
    json!({"schema_version":"1","error":{"code":"SESSION_BINDING_CONFLICT","details":{},
        "message":"Session binding could not be verified","retryable":false}})
}

fn sibling_errors() -> Vec<Value> {
    vec![
        json!({"id":1,"jsonrpc":"2.0","error":{"code":-32000,"data":conflict(),"message":"Session binding conflict"}}),
        json!({"id":2,"jsonrpc":"2.0","error":{"code":-32002,"message":"Server not initialized"}}),
    ]
}

fn invalidate(
    env: &CompositionEnv,
    actor: &Actor,
) -> TestResult<(LifecycleCommitOutcome, Vec<Value>, SessionSnapshot)> {
    let change = env.store.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: actor.session.clone(),
            source_id: "cmp".into(),
            event_ts_ms: i64::try_from(env.clock.now_ms())?,
        },
        expected_gen: 1,
    })?;
    let denied = actor.call(env, "skill_status", json!({}))?;
    let current = SessionRef {
        generation: 2,
        ..actor.session.clone()
    };
    let next = env
        .store
        .load_session_snapshot(&current, env.clock.now_ms())?
        .ok_or("Missing generation after compact")?;
    Ok((change, denied, next))
}

#[test]
fn r16_sibling_project_is_denied_for_both_bindings_after_reopen() -> TestResult {
    // Arrange
    let now = SystemClock.now_ms();
    let (server, mut env) = CompositionEnv::build_idle(now, &[("sql-opt", "SQL tuning")])?;
    let parent = Actor::parent(&env)?;
    // Act
    let (child, forked) = parent.fork(&env)?;
    env.store = SqliteStore::open_with_clock(env.store.path(), env.clock.clone())?;
    let sibling = |actor: &Actor| {
        env.mcp_call_for_binding(
            &env.store,
            "/sibling-project",
            Some(actor.binding.clone()),
            "skill_status",
            json!({}),
        )
    };
    let parent_frames = sibling(&parent)?;
    let child_frames = sibling(&child)?;
    let posts = server.finish()?;
    // Assert
    assert_eq!(forked, LifecycleCommitOutcome::Applied);
    assert_eq!(parent_frames, sibling_errors());
    assert_eq!(child_frames, sibling_errors());
    assert_eq!(posts, 0);
    Ok(())
}
