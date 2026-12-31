use super::*;

fn queue(id: &str, job: OperationKind) -> ControlAction {
    ControlAction::Queue {
        operation_id: id.into(),
        job,
    }
}

#[test]
fn operation_receipt_is_scoped_to_route_and_rejects_changed_body() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let request = queue("first", OperationKind::Reindex { full: false });
    let first = apply(&store, "key", request.clone())?;
    clock.set(10_001);

    // Act
    let replay = apply(&store, "key", request)?;
    let changed = apply(
        &store,
        "key",
        queue("second", OperationKind::Reindex { full: true }),
    )?;
    let different = apply(
        &store,
        "key",
        queue(
            "third",
            OperationKind::Doctor {
                probe_scorer: false,
            },
        ),
    )?;

    // Assert
    assert_eq!(
        (
            first.status,
            replay.status,
            changed.status,
            different.status
        ),
        (202, 202, 409, 202)
    );
    assert_eq!(replay.body, first.body);
    assert_eq!(changed.body["error"]["code"], "IDEMPOTENCY_KEY_REUSED");
    assert_eq!(different.body["operation_id"], "third");
    Ok(())
}

fn complete(status: u16) -> TestResult<(serde_json::Value, Vec<StateEvent>)> {
    let (_dir, store, clock) = database()?;
    apply(
        &store,
        "key",
        queue("job", OperationKind::Doctor { probe_scorer: true }),
    )?;
    let job = store
        .claim_ui_operation("operator")?
        .ok_or("Missing queued job")?;
    if !matches!(job.kind, OperationKind::Doctor { probe_scorer: true }) {
        return Err("Incorrect recovered operation payload".into());
    }
    clock.set(10_001);
    let body = json!({"outcome": "checked"});
    store.finish_ui_operation(
        &job,
        ControlResponse {
            status,
            body: body.clone(),
        },
    )?;
    store.finish_ui_operation(&job, ControlResponse { status: 500, body })?;
    let stored = store
        .ui_operation("operator", &job.id)?
        .ok_or("Missing finished job")?;
    Ok((stored, events(store.replay_state_events(Some(1))?)?))
}

#[test]
fn completion_persists_terminal_result_and_emits_one_event() -> TestResult {
    // Arrange
    let expected = json!({"operation_id":"job","status":"succeeded","created_at_ms":10000,
        "updated_at_ms":10001,"result":{"outcome":"checked"}});

    // Act
    let (stored, events) = complete(200)?;

    // Assert
    assert_eq!(stored, expected);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "operation_completed");
    assert_eq!(events[0].payload["status"], "succeeded");
    Ok(())
}

#[test]
fn operation_conflict_requires_confirmation() -> TestResult {
    // Arrange
    let status = 409;

    // Act
    let (stored, _) = complete(status)?;

    // Assert
    assert_eq!(stored["status"], "needs_confirmation");
    Ok(())
}

#[test]
fn startup_recovery_marks_a_running_job_as_needing_confirmation() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    apply(
        &store,
        "key",
        queue("job", OperationKind::Reindex { full: false }),
    )?;
    let job = store
        .claim_ui_operation("operator")?
        .ok_or("Missing running job")?;
    clock.set(10_001);

    // Act
    store.recover_ui_operations("operator")?;
    let operation = store.ui_operation("operator", &job.id)?;
    let completed = events(store.replay_state_events(Some(1))?)?;

    // Assert
    assert_eq!(
        operation,
        Some(json!({
            "operation_id":"job", "status":"needs_confirmation", "created_at_ms":10000,
            "updated_at_ms":10001, "result":{"error":{
                "code":"OPERATION_INTERRUPTED",
                "message":"Inspect the live target before retrying the interrupted operation"
            }}
        }))
    );
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].event_type, "operation_completed");
    assert_eq!(
        completed[0].payload,
        json!({"operation_id":"job","status":"needs_confirmation"})
    );
    Ok(())
}
