use super::*;
use skill_issue_application::ports::{PromptReservationOutcome, SkippedTurnCommit};
use skill_issue_domain::governor::SkipReason;

fn claim(req: &ReservePromptRequest, turn_seq: u64) -> ClaimPromptOwnerRequest {
    ClaimPromptOwnerRequest {
        session: req.session.clone(),
        catalog_revision: 0,
        turn_seq,
        owner_token: req.owner_token.clone(),
        owner_lease_ms: 1_000,
        prompt_id: req.prompt_id.clone(),
        substantive: req.substantive,
        reset_pending: req.reset_pending,
        event_ts_ms: req.event_ts_ms,
    }
}

fn skip(req: &ClaimPromptOwnerRequest) -> SkippedTurnCommit {
    SkippedTurnCommit {
        session: req.session.clone(),
        turn_seq: req.turn_seq,
        prompt_id: req.prompt_id.clone(),
        owner_token: Some(req.owner_token.clone()),
        event_ts_ms: req.event_ts_ms,
        reason: SkipReason::Budget,
        invalidate_anchor: false,
        reset_pending: false,
    }
}

#[test]
fn reservation_requires_both_nonempty_prompt_id_and_owner_token() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let mut no_owner = prompt(&target, "ownerless", 2);
    no_owner.owner_token.clear();
    let mut no_id = prompt(&target, "named", 2);
    no_id.prompt_id.clear();

    // Act
    let no_owner = store.reserve_and_claim_prompt(&no_owner)?;
    let no_id = store.reserve_and_claim_prompt(&no_id)?;
    let good = store.reserve_and_claim_prompt(&prompt(&target, "valid", 2))?;

    // Assert
    assert_eq!(no_owner, PromptReservationOutcome::Duplicate);
    assert_eq!(no_id, PromptReservationOutcome::Duplicate);
    assert!(matches!(
        good,
        PromptReservationOutcome::Reserved { turn_seq: 1, .. }
    ));
    Ok(())
}

#[test]
fn owner_claim_refuses_invalid_lease_token_and_catalog_revision() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let req = prompt(&target, "next", 2);
    store.reserve_and_claim_prompt(&req)?;
    let valid = claim(&req, 1);
    let no_token = ClaimPromptOwnerRequest {
        owner_token: String::new(),
        ..valid.clone()
    };
    let no_lease = ClaimPromptOwnerRequest {
        owner_lease_ms: 0,
        ..valid.clone()
    };
    let wrong_revision = ClaimPromptOwnerRequest {
        catalog_revision: 1,
        ..valid.clone()
    };

    // Act
    let outcomes = [
        store.claim_prompt_owner(&no_token)?,
        store.claim_prompt_owner(&no_lease)?,
        store.claim_prompt_owner(&wrong_revision)?,
        store.claim_prompt_owner(&valid)?,
    ];

    // Assert
    assert_eq!(
        outcomes,
        [
            PromptOwnerOutcome::StaleFence,
            PromptOwnerOutcome::StaleFence,
            PromptOwnerOutcome::StaleFence,
            PromptOwnerOutcome::Claimed
        ]
    );
    Ok(())
}

#[test]
fn owner_claim_cannot_reopen_an_older_reserved_turn_after_a_newer_commit() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let old = prompt(&target, "older", 2);
    let new = prompt(&target, "newer", 3);
    store.reserve_and_claim_prompt(&old)?;
    store.reserve_and_claim_prompt(&new)?;
    let unowned = SkippedTurnCommit {
        owner_token: None,
        ..skip(&claim(&new, 2))
    };
    let latest = store.commit_skipped_turn(&unowned)?;

    // Act
    let stale = store.claim_prompt_owner(&claim(&old, 1))?;

    // Assert
    assert_eq!(latest, FenceResult::Accepted(()));
    assert_eq!(stale, PromptOwnerOutcome::StaleFence);
    Ok(())
}

#[test]
fn finished_owner_is_released_and_cannot_be_impersonated() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let first = prompt(&target, "first", 2);
    store.reserve_and_claim_prompt(&first)?;
    let owner = claim(&first, 1);
    store.claim_prompt_owner(&owner)?;
    let completion = skip(&owner);
    let forged = SkippedTurnCommit {
        owner_token: Some("wrong-owner".into()),
        ..completion.clone()
    };
    let second = prompt(&target, "second", 3);
    store.reserve_and_claim_prompt(&second)?;

    // Act
    let refused = store.commit_skipped_turn(&forged)?;
    store.finish_prompt(&completion)?;
    let next = store.claim_prompt_owner(&claim(&second, 2))?;
    let state = store
        .load_session_snapshot(&target, 10_000)?
        .ok_or("Missing session")?;

    // Assert
    assert_eq!(refused, FenceResult::StaleFence);
    assert_eq!(state.last_applied_turn_seq, 1);
    assert_eq!(next, PromptOwnerOutcome::Claimed);
    Ok(())
}

#[test]
fn in_flight_nonsubstantive_claim_does_not_create_a_topic_reset() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let target = session()?;
    let settings = CentralConfig::new(dir.path().join("config.toml"));
    let candidate = seed_skill(&store, dir.path())?;
    start(&store, &target)?;
    let (_, scored) = anchor(&store, &settings, &target, candidate)?;
    let first = prompt(&target, "owner", 3);
    store.reserve_and_claim_prompt(&first)?;
    store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        catalog_revision: 1,
        ..claim(&first, 2)
    })?;
    let mut second = prompt(&target, "acknowledgment", 4);
    second.substantive = false;
    store.reserve_and_claim_prompt(&second)?;
    let request = ClaimPromptOwnerRequest {
        catalog_revision: 1,
        ..claim(&second, 3)
    };

    // Act
    let outcome = store.claim_prompt_owner(&request)?;
    let state = store
        .load_session_snapshot(&target, 10_000)?
        .ok_or("Missing session")?;

    // Assert
    assert!(matches!(scored, FenceResult::Accepted(_)));
    assert_eq!(outcome, PromptOwnerOutcome::InFlight);
    assert!(!state.reset_pending);
    Ok(())
}

fn scored(
    req: &ClaimPromptOwnerRequest,
    controls: SemanticControls,
    candidate: &ScoredCandidateInput,
) -> ScoredTurnCommit {
    let policy = PolicyParams::default();
    ScoredTurnCommit {
        session: req.session.clone(),
        prompt_id: req.prompt_id.clone(),
        turn_seq: req.turn_seq,
        owner_token: Some(req.owner_token.clone()),
        catalog_revision: req.catalog_revision,
        policy_revision: 1,
        endpoint_key: "judge".into(),
        candidates: vec![candidate.clone()],
        policy,
        extra_footer_bytes: 0,
        explicit_reask: false,
        focus: None,
        used_strong_mask: 0,
        used_weak_mask: 0,
        consume_focus: true,
        topic_reset: false,
        goal_change: false,
        event_ts_ms: req.event_ts_ms,
        new_anchor: Some(SemanticAnchor {
            generation: req.session.generation,
            catalog_revision: req.catalog_revision,
            policy_revision: 1,
            endpoint_key: "judge".into(),
            unresolved_substantive: false,
            topic_hashes: vec!["t1:topic".into()],
            controls,
        }),
        invalidate_anchor: false,
        reset_pending: false,
    }
}

#[test]
fn score_requires_both_the_current_owner_and_an_identically_fenced_anchor() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let target = session()?;
    let candidate = seed_skill(&store, dir.path())?;
    start(&store, &target)?;
    let req = prompt(&target, "turn", 2);
    store.reserve_and_claim_prompt(&req)?;
    let owner = ClaimPromptOwnerRequest {
        catalog_revision: 1,
        ..claim(&req, 1)
    };
    store.claim_prompt_owner(&owner)?;
    let settings = CentralConfig::new(dir.path().join("config.toml"));
    let controls = SemanticControls::from(&settings.load_global_config()?);
    let valid = scored(&owner, controls, &candidate);
    let mut stale = scored(&owner, controls, &candidate);
    stale.owner_token = Some("wrong".into());
    let mut no_consume = scored(&owner, controls, &candidate);
    no_consume.consume_focus = false;
    let anchor_updates: [fn(&mut SemanticAnchor); 4] = [
        |anchor| anchor.endpoint_key = "other".into(),
        |anchor| anchor.generation += 1,
        |anchor| anchor.catalog_revision += 1,
        |anchor| anchor.policy_revision += 1,
    ];
    let invalid = |alter: fn(&mut SemanticAnchor)| -> TestResult<FenceResult<_>> {
        let mut request = scored(&owner, controls, &candidate);
        alter(
            request
                .new_anchor
                .as_mut()
                .ok_or("Missing fixture anchor")?,
        );
        Ok(store.commit_scored_turn(&request)?)
    };

    // Act
    let wrong_owner = store.commit_scored_turn(&stale)?;
    let no_consume = store.commit_scored_turn(&no_consume)?;
    let wrong_anchors = anchor_updates
        .map(invalid)
        .into_iter()
        .collect::<TestResult<Vec<_>>>()?;
    let accepted = store.commit_scored_turn(&valid)?;

    // Assert
    assert_eq!(
        [wrong_owner, no_consume],
        std::array::from_fn(|_| FenceResult::StaleFence)
    );
    assert_eq!(wrong_anchors, vec![FenceResult::StaleFence; 4]);
    assert!(matches!(accepted, FenceResult::Accepted(_)));
    Ok(())
}
