use skill_issue_adapters::{config::CentralConfig, sqlite_store::SqliteStore};
use skill_issue_application::ports::{
    ConfigPort, PromptReservationOutcome, ReservePromptRequest, ScoredTurnCommit, SemanticAnchor,
    SemanticControls, SkippedTurnCommit, StateStorePort,
};
use skill_issue_domain::{governor::SkipReason, session::SessionRef};

use super::{TestResult, database, session, start};

fn prompt(target: &SessionRef, name: &str, at: i64) -> ReservePromptRequest {
    ReservePromptRequest {
        session: target.clone(),
        prompt_id: name.into(),
        owner_token: format!("owner-{name}"),
        request_digest: format!("digest-{name}"),
        event_ts_ms: at,
        substantive: true,
        reset_pending: true,
    }
}

fn anchor(store: &SqliteStore, config: &CentralConfig, target: &SessionRef) -> TestResult {
    let initial = prompt(target, "initial", 2);
    store.reserve_and_claim_prompt(&initial)?;
    let endpoint = "endpoint-v1";
    let controls = SemanticControls::from(&config.load_global_config()?);
    let anchor = SemanticAnchor {
        generation: target.generation,
        catalog_revision: 0,
        policy_revision: 1,
        endpoint_key: endpoint.into(),
        controls,
        topic_terms: vec!["initial".into()],
        unresolved_substantive: false,
    };
    store.commit_scored_turn(&ScoredTurnCommit {
        session: target.clone(),
        prompt_id: initial.prompt_id.clone(),
        owner_token: initial.owner_token.clone(),
        turn_seq: 1,
        catalog_revision: 0,
        policy_revision: 1,
        endpoint_key: endpoint.into(),
        observations: Vec::new(),
        final_list: Vec::new(),
        focus: None,
        consume_focus: true,
        reset_covered: false,
        required_exit_bps: 5_000,
        event_ts_ms: 2,
        new_anchor: Some(anchor),
        invalidate_anchor: false,
        reset_pending: false,
    })?;
    store.finish_prompt(&SkippedTurnCommit {
        session: target.clone(),
        prompt_id: initial.prompt_id,
        owner_token: initial.owner_token,
        turn_seq: 1,
        event_ts_ms: 2,
        reason: SkipReason::Empty,
        invalidate_anchor: false,
        reset_pending: false,
    })?;
    Ok(())
}

#[test]
fn fresh_in_flight_prompt_marks_a_substantive_reset_and_invalidates_the_anchor() -> TestResult {
    // Arrange
    let (directory, store) = database()?;
    let target = session()?;
    let settings = CentralConfig::new(directory.path().join("config.toml"));
    start(&store, &target)?;
    anchor(&store, &settings, &target)?;
    store.reserve_and_claim_prompt(&prompt(&target, "active", 3))?;
    let next = prompt(&target, "fresh", 4);
    // Act
    let busy = store.reserve_and_claim_prompt(&next)?;
    let live = store
        .load_session_snapshot(&target, 5)?
        .ok_or("Missing session")?;
    // Assert
    assert_eq!(busy, PromptReservationOutcome::InFlight);
    assert_eq!(live.last_applied_turn_seq, 3);
    assert!(live.reset_pending);
    assert!(
        live.anchor
            .is_some_and(|anchor| anchor.unresolved_substantive)
    );
    Ok(())
}
