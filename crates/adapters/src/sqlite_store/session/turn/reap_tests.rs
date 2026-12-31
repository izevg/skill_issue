use super::*;
use skill_issue_application::ports::{LifecycleTransition, SessionEventMeta, StateStorePort};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef};

#[test]
fn migration_fences_a_legacy_owner_before_normal_store_recovery()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let clock = std::sync::Arc::new(crate::sqlite_store::session::tests::FixedClock);
    let store =
        crate::sqlite_store::SqliteStore::open_with_clock(dir.path().join("state.db"), clock)?;
    let now = store.now_i64();
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project"),
        "legacy",
    )?;
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: target.clone(),
        source_id: "start".into(),
        event_ts_ms: now,
    }))?;
    store.reserve_and_claim_prompt(&ReservePromptRequest {
        session: target.clone(),
        prompt_id: "old".into(),
        request_digest: "digest".into(),
        host_turn_id: None,
        event_ts_ms: now,
        substantive: true,
        reset_pending: false,
        owner_token: "owner".into(),
    })?;
    let db = store.connect()?;
    db.execute(
        "UPDATE turn_reservations SET scorer_owner = 'legacy', owner_expires_ms = NULL",
        [],
    )?;
    let id = pk(&target.key);

    // Act
    let reg = state::selected_registry(&db, Some(&id))?;
    let stale = find_live_session(&reg, &id, target.generation + 1);
    fence_legacy_owners_v4(&db, now)?;
    let result: (Option<String>, bool) = db.query_row(
        "SELECT scorer_owner, finalized FROM turn_reservations",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    // Assert
    assert_eq!(stale, None);
    assert_eq!(result, (None, true));
    Ok(())
}
