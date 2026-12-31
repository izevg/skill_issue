use super::*;

fn mark(session: &skill_issue_domain::session::SessionRef) -> DebounceMark {
    DebounceMark {
        generation: session.generation,
        batch_digest: "v2:matched".into(),
        admitted_ms: 10_000,
    }
}

#[test]
fn malformed_debounce_marks_do_not_debit_a_live_session() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let valid = mark(&target);
    let mut missing = target.clone();
    missing.scope.worktree_id = "/different".into();
    let mut wrong_scope = bound_debounce_req(&target, valid.clone(), 10_000);
    wrong_scope.debounce = Some((missing, valid.clone()));
    let stale = DebounceMark {
        generation: valid.generation + 1,
        ..valid.clone()
    };
    let empty = DebounceMark {
        batch_digest: String::new(),
        ..valid
    };

    // Act
    let outcomes = [
        store.admit_and_consume_post_permit(&bound_debounce_req(&target, stale, 10_000))?,
        store.admit_and_consume_post_permit(&bound_debounce_req(&target, empty, 10_000))?,
        store.admit_and_consume_post_permit(&wrong_scope)?,
    ];
    let stored = store.load_debounce_mark(&target)?;

    // Assert
    assert_eq!(
        outcomes,
        std::array::from_fn(|_| PermitAdmission::Denied(SkipReason::Duplicate))
    );
    assert_eq!(stored, None);
    Ok(())
}

#[test]
fn debounce_expires_at_the_boundary_and_applies_only_to_adaptive() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let mut request = bound_debounce_req(&target, mark(&target), 10_000);
    request.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    request.grant.deadline_ms = 20_000;
    spent(store.admit_and_consume_post_permit(&request)?)?;
    let mut every = request.clone();
    every.grant.config.profile = InvocationProfile::EveryTurn;

    // Act
    clock.set(11_499);
    let during = store.admit_and_consume_post_permit(&request)?;
    clock.set(11_500);
    let released = store.admit_and_consume_post_permit(&request)?;
    let unconditional = store.admit_and_consume_post_permit(&every)?;

    // Assert
    assert_eq!(during, PermitAdmission::Denied(SkipReason::Debounced));
    assert!(matches!(released, PermitAdmission::Admitted(_)));
    assert!(matches!(unconditional, PermitAdmission::Admitted(_)));
    Ok(())
}

#[test]
fn bound_search_rejects_each_inconsistent_session_fence() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let mut bad_id = bound_debounce_req(&target, mark(&target), 10_000);
    bad_id.grant.scope = OperationScope::BoundSearch {
        session_id: "different-session".into(),
        operation_id: "search".into(),
        turn_seq: None,
    };
    let mut bad_turn = bound_debounce_req(&target, mark(&target), 10_000);
    bad_turn.session_fence = DebitSessionFence::BoundSearch {
        session: target,
        turn_seq: Some(1),
    };

    // Act
    let outcomes = [
        store.admit_and_consume_post_permit(&bad_id)?,
        store.admit_and_consume_post_permit(&bad_turn)?,
    ];

    // Assert
    assert_eq!(
        outcomes,
        std::array::from_fn(|_| PermitAdmission::Denied(SkipReason::BreakerDenied))
    );
    Ok(())
}

#[test]
fn prompt_debit_rejects_the_wrong_session_id_or_turn_sequence() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let prompt = ReservePromptRequest {
        session: target.clone(),
        prompt_id: "turn".into(),
        owner_token: "owner".into(),
        host_turn_id: None,
        request_digest: "digest".into(),
        event_ts_ms: 2,
        substantive: true,
        reset_pending: false,
    };
    store.reserve_and_claim_prompt(&prompt)?;
    store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: target.clone(),
        prompt_id: prompt.prompt_id.clone(),
        turn_seq: 1,
        catalog_revision: 0,
        owner_token: prompt.owner_token.clone(),
        owner_lease_ms: 500,
        substantive: true,
        reset_pending: false,
        event_ts_ms: 2,
    })?;
    let scope = OperationScope::PromptTurn {
        session_id: target.key.canonical_session_id(),
        turn_seq: 1,
    };
    let fence = |turn_seq| DebitSessionFence::PromptTurn {
        session: target.clone(),
        prompt_id: prompt.prompt_id.clone(),
        turn_seq,
        owner_token: prompt.owner_token.clone(),
    };
    let bad_turn = permit_request(scope.clone(), fence(2), 10_000);
    let wrong_scope = OperationScope::PromptTurn {
        session_id: "wrong".into(),
        turn_seq: 1,
    };
    let bad_id = permit_request(wrong_scope, fence(1), 10_000);
    let good = permit_request(scope.clone(), fence(1), 10_000);
    let bad_owner = permit_request(
        scope,
        DebitSessionFence::PromptTurn {
            session: target,
            prompt_id: prompt.prompt_id,
            turn_seq: 1,
            owner_token: String::new(),
        },
        10_000,
    );
    let db = rusqlite::Connection::open(store.path())?;

    // Act
    let bad_turn = store.admit_and_consume_post_permit(&bad_turn)?;
    let bad_id = store.admit_and_consume_post_permit(&bad_id)?;
    let accepted = store.admit_and_consume_post_permit(&good)?;
    db.execute("UPDATE turn_reservations SET scorer_owner = ''", [])?;
    let empty_owner = store.admit_and_consume_post_permit(&bad_owner)?;

    // Assert
    assert_eq!(
        [bad_turn, bad_id, empty_owner],
        std::array::from_fn(|_| PermitAdmission::Denied(SkipReason::BreakerDenied))
    );
    assert!(matches!(accepted, PermitAdmission::Admitted(_)));
    Ok(())
}
