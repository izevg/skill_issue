mod pull;
mod session_token;

use std::sync::Arc;

use serde_json::json;
use skill_issue_adapters::{
    clock::SystemClock,
    sqlite_store::{ControlAction, ControlRequest, SkillToggle, session_primary_key},
};
use skill_issue_application::ports::{
    ClockPort, LifecycleTransition, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::session::{SessionRef, SessionState};
use skill_issue_harness::protocol::HookBinding;

use crate::{CompositionEnv, HttpReply, LoopbackServer, TestResult, decode_hook_context};

fn toggle(env: &CompositionEnv, id: &str, pin: bool) -> TestResult<u16> {
    let response = env.store.apply_ui_control(&ControlRequest {
        principal: "local-operator",
        key: id,
        action: ControlAction::Toggle(SkillToggle {
            session_pk: session_primary_key(&env.session.key),
            root: "global".into(),
            skill: id.into(),
            expected_generation: env.session.generation,
            pin,
            enabled: true,
        }),
    })?;
    Ok(response.status)
}

fn state(env: &CompositionEnv, reference: &SessionRef) -> TestResult<SessionState> {
    env.store
        .load_registry()?
        .sessions
        .get(&reference.key)
        .cloned()
        .ok_or_else(|| "Missing session state".into())
}

#[test]
fn session_pin_and_mute_override_push_selection_only_for_the_target_session() -> TestResult {
    // Arrange
    let scores =
        r#"{"answers":{"s0":{"type":"noul","noul":0.2},"s1":{"type":"noul","noul":0.95}}}"#;
    let server = LoopbackServer::start(Arc::new(move |_, _| HttpReply::ok_json(scores)))?;
    let now = SystemClock.now_ms();
    let env = CompositionEnv::build(
        now,
        &[
            ("alpha", "format CSV columns"),
            ("beta", "format JSON columns"),
        ],
        server.endpoint.clone(),
    )?;
    let other = SessionRef::try_root(
        env.session.key.harness.clone(),
        env.session.scope.clone(),
        "other-session",
    )?;
    env.store
        .apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
            session: other.clone(),
            source_id: "other-start".into(),
            event_ts_ms: i64::try_from(now)?,
        }))?;
    let binding = HookBinding::from_verified_launcher(other.clone(), "other-session".into(), None)
        .ok_or("Missing fixture binding")?;
    let pin = toggle(&env, "alpha", true)?;
    let mute = toggle(&env, "beta", false)?;
    let rev = env.store.health_check()?.catalog_revision;

    // Act
    let controlled = env
        .store
        .list_session_skills_at_revision(&env.session, rev)?;
    let untouched = env.store.list_session_skills_at_revision(&other, rev)?;
    let local = env.run_prompt("controlled-turn", None, "Format this dataset into columns.")?;
    env.clock.set(now + 2_000);
    let other_prompt = json!({
        "hook_event_name":"UserPromptSubmit","session_id":"other-session",
        "prompt":"Format a different dataset into columns.","prompt_id":"uncontrolled-turn",
    });
    let neighbor = env.run_prompt_with_binding(binding, other_prompt, "uncontrolled-turn", None)?;
    let local_state = state(&env, &env.session)?;
    let posts = server.finish()?;

    // Assert
    assert_eq!([pin, mute], [200, 200]);
    assert_eq!(
        controlled
            .iter()
            .map(|row| (row.key.skill_id.as_str(), row.pinned, row.muted))
            .collect::<Vec<_>>(),
        [("alpha", true, false), ("beta", false, true)]
    );
    assert!(untouched.iter().all(|row| !row.pinned && !row.muted));
    assert_eq!(
        decode_hook_context(&local)?,
        env.with_token(
            &env.session,
            "Relevant skills:\n- Required: alpha — alpha\nLoad with load_skill(skill_id).\n"
        )?
    );
    assert_eq!(
        decode_hook_context(&neighbor)?,
        env.with_token(
            &other,
            "Relevant skills:\n- Required: beta — beta\nLoad with load_skill(skill_id).\n"
        )?
    );
    assert!(
        local_state
            .bindings
            .values()
            .all(|binding| binding.delivered_via.is_none())
    );
    assert_eq!(posts, 2);
    Ok(())
}
