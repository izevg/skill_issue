use super::*;

fn workspace_read(session: SessionRef) -> ToolObserveRequest {
    ToolObserveRequest {
        session,
        tool_id: "workspace-read".into(),
        input: ToolInput::ReadFile {
            path: "/repo/db/schema.sql".into(),
            success: Some(true),
            visible: Visibility::Complete,
            has_range: false,
            has_filter: false,
        },
        workspace_rel_path: Some("db/schema.sql".into()),
        host_receipt: None,
        event_ts_ms: 2_000,
    }
}

#[test]
fn a_different_workspace_claim_cannot_replace_the_classified_operand() -> Result<(), String> {
    let session = root_session("mismatched-read")?;
    let store = started_store(Vec::new(), &session)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(2_000));
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let request = ToolObserveRequest {
        workspace_rel_path: Some("container/Dockerfile".into()),
        ..workspace_read(session.clone())
    };

    let outcome = handle_tool_observed(&deps, &request);

    assert_eq!(outcome, ToolObserveOutcome::NoOp);
    assert!(store.touch_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn empty_tool_id_and_configured_extra_skill_root_are_excluded_from_touch() -> Result<(), String> {
    let session = root_session("touch-exclude")?;
    let store = started_store(Vec::new(), &session)?;
    store
        .roots
        .borrow_mut()
        .push(skill_issue_application::ports::ScopedSkillRoot {
            scope_root_id: "extra:team".into(),
            scope_kind: skill_issue_application::ports::RootKind::Extra,
            project_key: None,
            root_path: "/repo/db".into(),
            priority: 50,
            portable_namespace: None,
        });
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(2_000));
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let empty_id_req = ToolObserveRequest {
        tool_id: String::new(),
        ..workspace_read(session.clone())
    };
    let inside_extra = workspace_read(session.clone());

    let empty_out = handle_tool_observed(&deps, &empty_id_req);
    let extra_out = handle_tool_observed(&deps, &inside_extra);

    assert_eq!(empty_out, ToolObserveOutcome::NoOp);
    assert_eq!(extra_out, ToolObserveOutcome::NoOp);
    assert!(store.touch_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn a_retained_native_origin_is_never_sent_as_unsolicited_delivery() -> Result<(), String> {
    // Arrange
    let (session, store, fs, clock) = native_fixture("late-native", 3_000)?;
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let mut evidence = receipt_with_digest("sha256:file-sql-opt", 2_500);
    evidence.pending_origin_retained = true;
    let request = artifact_read(session, "late-tool", evidence);
    // Act
    let out = handle_tool_observed(&deps, &request);
    // Assert
    assert_eq!(out, ToolObserveOutcome::NoOp);
    assert!(store.native_calls.borrow().is_empty());
    assert!(store.terminal_calls.borrow().is_empty());
    Ok(())
}
