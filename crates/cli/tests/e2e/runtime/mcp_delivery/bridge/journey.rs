use super::super::{
    codex_post_tool, codex_prompt, run_hook, session_status_json, skill_status_for,
};
use super::{
    BridgeEnv, ClockPort, HarnessId, ScopeKey, SessionRef, TestResult, call_centralized_mcp_load,
};
use crate::support::{ScoringKey, json_response, loopback_scores};
use serde_json::{Value, json};

const FIRST: &str = "Extract PDF tables";
const AGAIN: &str = "New task: Extract PDF tables for CSV lint";

fn expected(prompt: &str, candidates: &[&str]) -> ScoringKey {
    (
        prompt.to_owned(),
        candidates.iter().map(|s| s.to_string()).collect(),
    )
}

struct Journey {
    initial: Value,
    after: Value,
    context: String,
    requests: Vec<ScoringKey>,
}

fn journey(
    second: ScoringKey,
    answers: Value,
    observe: impl FnOnce(&BridgeEnv, &SessionRef, &Value) -> TestResult,
) -> TestResult<Journey> {
    let env = BridgeEnv::open()?;
    let sandbox = &env.sandbox;
    let session = SessionRef::try_root(
        HarnessId::Codex.into(),
        ScopeKey::new(&env.project, &env.project),
        "journey",
    )?;
    let start = json!({"hook_event_name":"SessionStart","session_id":"journey","cwd":env.project,"source":"startup"});
    let first = codex_prompt("journey", sandbox.project(), "turn-1", FIRST);
    let again = codex_prompt("journey", sandbox.project(), "turn-2", AGAIN);
    let both = expected(FIRST, &["csv-lint", "pdf-extract"]);
    let reply =
        json!({"answers":{"s0":{"type":"noul","noul":0.10},"s1":{"type":"noul","noul":0.95}}});
    let (url, server) = loopback_scores(
        [
            (both, serde_json::to_vec(&reply)?),
            (second, serde_json::to_vec(&answers)?),
        ]
        .into(),
    )?;
    run_hook(sandbox, "codex", &url, &start)?;
    run_hook(sandbox, "codex", &url, &first)?;
    let initial = session_status_json(sandbox)?;
    let load = call_centralized_mcp_load(sandbox, sandbox.project(), "pdf-extract")?;
    let frame = codex_post_tool("journey", sandbox.project(), Some("call"), Some(load));
    observe(&env, &session, &frame)?;
    let after = session_status_json(sandbox)?;
    let next = run_hook(sandbox, "codex", &url, &again)?;
    let requests = server.join().map_err(|_| "scorer failed")??;
    let result = json_response(&next)?;
    let context = result["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    Ok(Journey {
        initial: skill_status_for(&initial, "journey", "pdf-extract")
            .ok_or("missing initial state")?,
        after: skill_status_for(&after, "journey", "pdf-extract")
            .ok_or("missing post-load state")?,
        context,
        requests,
    })
}

#[test]
fn verified_delivery_suppresses_pdf_while_plain_hook_recommends_it_again() -> TestResult {
    let first = expected(FIRST, &["csv-lint", "pdf-extract"]);
    let control_key = expected(AGAIN, &["csv-lint", "pdf-extract"]);
    let delivered_key = expected(AGAIN, &["csv-lint"]);
    let both =
        json!({"answers":{"s0":{"type":"noul","noul":0.95},"s1":{"type":"noul","noul":0.95}}});
    let csv = json!({"answers":{"s0":{"type":"noul","noul":0.95}}});

    let control = journey(control_key.clone(), both, |env, _, frame| {
        run_hook(&env.sandbox, "codex", "http://127.0.0.1:1", frame)?;
        Ok(())
    })?;
    let delivered = journey(delivered_key.clone(), csv, |env, session, frame| {
        let at = i64::try_from(env.clock.now_ms())?;
        let insertion = env.insertion(session, "call", None, at)?;
        env.observe(session, frame, "call", at, Some(insertion))?;
        Ok(())
    })?;

    assert_eq!(control.requests, [first.clone(), control_key]);
    assert_eq!(delivered.requests, [first, delivered_key]);
    assert_eq!(control.initial["delivery_state"], "recommended");
    assert_eq!(control.after, control.initial);
    assert_eq!(delivered.initial["delivery_state"], "recommended");
    assert_eq!(delivered.after["delivery_state"], "delivered");
    assert_eq!(delivered.after["delivered_via"], "mcp");
    assert!(control.context.contains("pdf-extract"));
    assert!(delivered.context.contains("csv-lint"));
    assert!(!delivered.context.contains("pdf-extract"));
    Ok(())
}
