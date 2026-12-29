use super::*;
use skill_issue_domain::session::{
    PendingSlot, TerminalPayload, TerminalReport, TransitionOutcome,
};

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
    assert!(
        store
            .registry
            .borrow()
            .snapshot_focus(&session, 2_000)
            .is_none()
    );
    Ok(())
}

#[test]
fn workspace_touch_replay_is_deduplicated_by_tool_id() -> Result<(), String> {
    let session = root_session("touch-replay")?;
    let store = started_store(Vec::new(), &session)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(2_000));
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let request = workspace_read(session.clone());
    let first = handle_tool_observed(&deps, &request);
    let original_focus = store.registry.borrow().snapshot_focus(&session, 2_000);

    let replay = handle_tool_observed(&deps, &request);

    assert!(matches!(first, ToolObserveOutcome::TouchRecorded { .. }));
    assert_eq!(replay, ToolObserveOutcome::NoOp);
    assert_eq!(
        store.registry.borrow().snapshot_focus(&session, 2_000),
        original_focus
    );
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
    assert!(
        store
            .registry
            .borrow()
            .snapshot_focus(&session, 2_000)
            .is_none()
    );
    Ok(())
}

fn native_slot(
    session: &SessionRef,
    record: &skill_issue_application::ports::IndexedSkillRecord,
) -> PendingSlot {
    PendingSlot {
        invocation_id: 7,
        channel: DeliveryChannel::Native,
        version_hash: record.key.version_hash.clone(),
        generation: session.generation,
        expected_bytes: record.bytes,
        expected_digest: record.digest.clone(),
        deadline_ms: 2_000,
        whole_file: true,
        tool_id: Some("late-tool".into()),
    }
}

#[test]
fn late_pending_origin_cannot_replay_as_unsolicited_delivery() -> Result<(), String> {
    let session = root_session("late-native")?;
    let record = make_skill_record("sql-opt", "SQL tuning");
    let store = started_store(vec![record.clone()], &session)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(3_000));
    seed_artifact(&fs);
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let staged = store.registry.borrow_mut().request_load(
        &session,
        &record.key,
        native_slot(&session, &record),
        1_000,
        1_000,
    );
    let timeout = store.registry.borrow_mut().apply_load_terminal(
        TerminalReport {
            target: &session,
            key: &record.key,
            invocation_id: 7,
            channel: DeliveryChannel::Native,
            payload: TerminalPayload::TimedOut { sampled_ms: 2_100 },
            native_witness: None,
        },
        2_100,
        2_100,
    );
    let request = ToolObserveRequest {
        session: session.clone(),
        tool_id: "late-tool".into(),
        input: ToolInput::ShellCommand {
            command: format!("cat {SKILL_PATH}"),
            success: Some(true),
            visible: Visibility::Complete,
        },
        workspace_rel_path: None,
        host_receipt: Some(receipt_with_digest(&record.digest, 2_500)),
        event_ts_ms: 3_000,
    };

    let outcome = handle_tool_observed(&deps, &request);

    assert_eq!(staged, TransitionOutcome::Applied);
    assert_eq!(timeout, TransitionOutcome::Applied);
    assert_eq!(outcome, ToolObserveOutcome::NoOp);
    assert_eq!(
        store.registry.borrow().sessions[&session.key].bindings[&record.key.slot_id()].status,
        BindingStatus::LoadUnknown
    );
    Ok(())
}
