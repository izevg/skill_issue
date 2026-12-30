use std::sync::Arc;

use skill_issue_adapters::clock::SystemClock;
use skill_issue_application::ports::{ClockPort, StateStorePort};
use skill_issue_domain::session::BindingStatus;

use crate::{CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_hook_context};

#[test]
fn hook_packing_accounts_for_session_token_footer_budget_before_commit() -> TestResult {
    // Arrange: 6 skills (58B IDs) total 853B (214 tok) without token, 906B (227 tok > 220) with token.
    let pad = "a".repeat(52);
    let ids: Vec<String> = (0..6).map(|i| format!("sql-{pad}-{i}")).collect();
    let specs: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), "sql format")).collect();
    let scores = r#"{"answers":{
        "s0":{"type":"noul","noul":0.95},
        "s1":{"type":"noul","noul":0.95},
        "s2":{"type":"noul","noul":0.95},
        "s3":{"type":"noul","noul":0.50},
        "s4":{"type":"noul","noul":0.50},
        "s5":{"type":"noul","noul":0.50}
    }}"#;
    let server = LoopbackServer::start(Arc::new(move |_, _| HttpReply::ok_json(scores)))?;
    let t0 = SystemClock.now_ms();
    let env = CompositionEnv::build(t0, &specs, server.endpoint.clone())?;

    // Act
    let response = env.run_prompt("budget-turn", None, "sql format")?;
    let emitted = decode_hook_context(&response)?;
    let token = env
        .store
        .ensure_session_delivery_token(&env.session, t0)?
        .ok_or("missing session token")?;
    let snap = env
        .store
        .load_session_snapshot(&env.session, t0 + 10)?
        .ok_or("missing snapshot")?;
    let posts = server.finish()?;

    // Assert
    let mut recommended: Vec<&str> = snap
        .bindings
        .iter()
        .filter(|b| b.status == BindingStatus::Recommended)
        .map(|b| b.key.skill_id.as_str())
        .collect();
    recommended.sort_unstable();
    let expected: Vec<&str> = ids[..5].iter().map(String::as_str).collect();
    assert_eq!(posts, 1);
    assert!(emitted.contains(&format!("session_token=\"{token}\"")));
    assert!(emitted.len().div_ceil(4) <= 220);
    assert!(!emitted.contains(&ids[5]));
    assert_eq!(recommended, expected);
    Ok(())
}
