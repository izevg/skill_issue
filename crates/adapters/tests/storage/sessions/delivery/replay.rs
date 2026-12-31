use super::*;
use skill_issue_adapters::sqlite_store::ReplayLoadWriter;
use skill_issue_application::ApplicationError;

#[test]
fn scoped_dashboard_keeps_only_the_selected_session_settings_and_bindings() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let [first, second] = pair(&store, root, target.clone(), &row)?;
    store.stage_load_request(&first.stage)?;
    store.stage_load_request(&second.stage)?;
    let pk = session_primary_key(&target.key);

    // Act
    let dashboard = store.read_ui_dashboard("/unused", Some(&pk))?;
    let keys =
        |map: &std::collections::BTreeMap<String, _>| map.keys().cloned().collect::<Vec<_>>();
    let settings = keys(&dashboard.snapshot.skill_settings);
    let metadata = dashboard
        .snapshot
        .skill_metadata
        .keys()
        .cloned()
        .collect::<Vec<_>>();

    // Assert
    assert_eq!(settings, std::slice::from_ref(&pk));
    assert_eq!(metadata, [pk]);
    assert_eq!(dashboard.snapshot.sessions.len(), 1);
    assert_eq!(dashboard.snapshot.sessions[0].session_ref(), &target);
    Ok(())
}

fn plan(root: ScopedSkillRoot, target: SessionRef, row: &IndexedSkillRecord) -> ReplayLoadWriter {
    let stage = stage(root, target.clone(), row);
    let receipt = LoadTerminalCommit {
        session: target,
        key: row.key.clone(),
        invocation_id: stage.slot.invocation_id,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::FullSuccess {
            digest: row.digest.clone(),
            bytes: row.bytes,
            receipt_ts_ms: 5,
            whole_untransformed: true,
        },
        mcp_tool_id: None,
        native_witness: None,
        event_ts_ms: 5,
    };
    ReplayLoadWriter { stage, receipt }
}

fn pair(
    store: &SqliteStore,
    root: ScopedSkillRoot,
    first: SessionRef,
    row: &IndexedSkillRecord,
) -> TestResult<[ReplayLoadWriter; 2]> {
    let second = SessionRef::try_root(first.key.harness.clone(), first.scope.clone(), "other")?;
    crate::start(store, &second)?;
    Ok([plan(root.clone(), first, row), plan(root, second, row)])
}

#[test]
fn wal_readers_see_only_committed_deliveries_at_each_checkpoint() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let [first, second] = pair(&store, root, target.clone(), &row)?;
    let other = second.stage.session.clone();
    let mut stale = target.clone();
    stale.generation += 1;

    // Act
    let replay = store.replay_wal(&first, &second, |reader| {
        Ok((
            reader.eligible_catalog(&target)?,
            reader.eligible_catalog(&stale),
        ))
    })?;
    let (visible, rejected) = replay.read_while_held?;
    let integrity = store.replay_integrity_check()?;

    // Assert
    assert_eq!(replay.journal_mode, "wal");
    assert!(replay.writer_waiting_for_release);
    assert_eq!(integrity, "ok");
    assert_eq!(
        visible.into_iter().map(|r| r.key).collect::<Vec<_>>(),
        [row.key]
    );
    assert!(matches!(
        rejected,
        Err(ApplicationError::SessionBindingConflict(_))
    ));
    assert_eq!(
        replay.snapshots,
        [
            vec![(target.clone(), vec![]), (other.clone(), vec![])],
            vec![
                (target.clone(), vec!["format".to_owned()]),
                (other.clone(), vec![])
            ],
            vec![
                (target, vec!["format".to_owned()]),
                (other, vec!["format".to_owned()])
            ],
        ]
    );
    Ok(())
}

#[test]
fn wal_writer_rejects_refused_stage_and_rolls_back_unmatched_terminal() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let [mut first, second] = pair(&store, root, target.clone(), &row)?;
    let bytes = first.stage.slot.expected_bytes;
    first.stage.slot.expected_bytes += 1;

    // Act
    let bad_stage = store.replay_wal(&first, &second, |_| Ok(()));
    first.stage.slot.expected_bytes = bytes;
    first.receipt.invocation_id += 1;
    let bad_terminal = store.replay_wal(&first, &second, |_| Ok(()));
    let snapshot = store
        .load_session_snapshot(&target, 5)?
        .ok_or("Missing session")?;

    // Assert
    assert!(matches!(
        bad_stage,
        Err(ApplicationError::SessionBindingConflict(_))
    ));
    assert!(matches!(
        bad_terminal,
        Err(ApplicationError::SessionBindingConflict(_))
    ));
    assert!(snapshot.bindings.is_empty());
    Ok(())
}

#[test]
fn replay_fts_tokenizes_unicode_in_order_and_ranks_weighted_aliases() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let fts = store.replay_fts()?;
    fts.insert("body", "guide", "", "café", "")?;
    fts.insert("alias", "guide", "", "", "café")?;
    fts.insert("other", "guide", "", "", "archive")?;

    // Act
    let tokens = fts.tokenize("Café, RÉSUMÉ café!")?;
    let ranked = fts.rank(&tokens[0])?;

    // Assert
    assert_eq!(tokens, ["cafe", "resume", "cafe"]);
    assert_eq!(ranked, ["alias", "body"]);
    Ok(())
}
