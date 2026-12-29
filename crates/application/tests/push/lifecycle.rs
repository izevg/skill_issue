use std::cell::RefCell;

use skill_issue_application::ApplicationError;
use skill_issue_application::push::{LifecycleDeps, LifecycleEvent, handle_lifecycle_event};
use skill_issue_domain::governor::{CommittedPermit, DebitLedger, OperationScope};
use skill_issue_domain::session::{SessionRef, SessionRegistry};
use skill_issue_domain::update::{Event as UpdateEvent, Target, UpdateState, Version};

use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::system_fakes::MockUpdate;
use crate::fixtures::{child_session, root_session};

fn mock_update_with_notice() -> Result<MockUpdate, String> {
    let mut state = UpdateState::default();
    let from = Version::parse("0.1.0").map_err(|e| e.to_string())?;
    let to = Version::parse("0.2.0").map_err(|e| e.to_string())?;
    state.record_updated(&from, &to);
    Ok(MockUpdate {
        current: to,
        target: Some(Target::MacArm64),
        exe_path: "/usr/local/bin/skill-issue".into(),
        state: RefCell::new(state),
        latest: Ok(to),
        checksums: String::new(),
        archive: Vec::new(),
        computed_sha256: String::new(),
        smoke_version: Ok(to),
        lock_entries: RefCell::new(0),
        fetch_calls: RefCell::new(0),
        smoke_calls: RefCell::new(0),
        install_calls: RefCell::new(Vec::new()),
        claimed_keys: RefCell::new(Vec::new()),
        notice_error: RefCell::new(None),
    })
}

fn start_ok(deps: &LifecycleDeps<'_>, session: &SessionRef, src: &str) -> Result<(), String> {
    let out = handle_lifecycle_event(
        deps,
        LifecycleEvent::SessionStart {
            session: session.clone(),
            source_id: src.into(),
            event_ts_ms: 100,
        },
    )
    .map_err(|e| e.to_string())?;
    (out.transition == skill_issue_application::ports::LifecycleCommitOutcome::Applied)
        .then_some(())
        .ok_or_else(|| format!("start returned {:?}", out.transition))
}

#[test]
fn committed_start_replay_retries_a_failed_notice_claim() -> Result<(), String> {
    use skill_issue_application::ports::LifecycleCommitOutcome;

    let store = MemoryStore::default();
    let updater = mock_update_with_notice()?;
    let error = ApplicationError::UpdateFailed("notice claim unavailable".into());
    *updater.notice_error.borrow_mut() = Some(error.clone());
    let deps = LifecycleDeps {
        store: &store,
        update: Some(&updater),
    };
    let request = LifecycleEvent::SessionStart {
        session: root_session("notice-replay")?,
        source_id: "start-1".into(),
        event_ts_ms: 100,
    };
    let first = handle_lifecycle_event(&deps, request.clone()).map_err(|err| err.to_string())?;

    let replay = handle_lifecycle_event(&deps, request).map_err(|err| err.to_string())?;

    assert_eq!(first.transition, LifecycleCommitOutcome::Applied);
    assert_eq!(first.update_notice_error, Some(error));
    assert_eq!(replay.transition, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(
        replay.update_notice,
        Some(UpdateEvent::Updated {
            from: "0.1.0".into(),
            to: "0.2.0".into(),
        })
    );
    assert_eq!(updater.claimed_keys.borrow().len(), 1);
    Ok(())
}

#[test]
fn session_start_pops_pending_update_notice_once() -> Result<(), String> {
    let store = MemoryStore::default();
    let updater = mock_update_with_notice()?;
    let deps = LifecycleDeps {
        store: &store,
        update: Some(&updater),
    };
    let s1 = root_session("life-1")?;
    let s2 = root_session("life-2")?;

    let first = handle_lifecycle_event(
        &deps,
        LifecycleEvent::SessionStart {
            session: s1,
            source_id: "src-1".into(),
            event_ts_ms: 100,
        },
    )
    .map_err(|e| e.to_string())?;
    let second = handle_lifecycle_event(
        &deps,
        LifecycleEvent::SessionStart {
            session: s2,
            source_id: "src-2".into(),
            event_ts_ms: 200,
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(
        first.transition,
        skill_issue_application::ports::LifecycleCommitOutcome::Applied
    );
    assert_eq!(
        first.update_notice,
        Some(UpdateEvent::Updated {
            from: "0.1.0".into(),
            to: "0.2.0".into()
        })
    );
    assert_eq!(second.update_notice, None);
    Ok(())
}

#[test]
fn failed_session_start_preserves_pending_update_notice() -> Result<(), String> {
    let store = MemoryStore::default();
    *store.fail_lifecycle.borrow_mut() = Some(ApplicationError::StoreUnavailable("busy".into()));
    let updater = mock_update_with_notice()?;
    let deps = LifecycleDeps {
        store: &store,
        update: Some(&updater),
    };
    let s1 = root_session("life-fail")?;

    let res = handle_lifecycle_event(
        &deps,
        LifecycleEvent::SessionStart {
            session: s1,
            source_id: "src-1".into(),
            event_ts_ms: 100,
        },
    );

    assert!(matches!(res, Err(ApplicationError::StoreUnavailable(_))));
    assert!(updater.state.borrow().pending.is_some());
    assert!(updater.claimed_keys.borrow().is_empty());
    Ok(())
}

#[test]
fn compact_generation_increments_generation() -> Result<(), String> {
    let store = MemoryStore::default();
    let deps = LifecycleDeps {
        store: &store,
        update: None,
    };
    let s1 = root_session("life-compact")?;
    start_ok(&deps, &s1, "st")?;

    let out = handle_lifecycle_event(
        &deps,
        LifecycleEvent::CompactGeneration {
            session: s1.clone(),
            expected_gen: 1,
            source_id: "cmp-1".into(),
            event_ts_ms: 200,
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(
        out.transition,
        skill_issue_application::ports::LifecycleCommitOutcome::Applied
    );
    let generation = store
        .registry
        .borrow()
        .sessions
        .get(&s1.key)
        .map(|s| s.session_ref().generation);
    assert_eq!(generation, Some(2));
    Ok(())
}

#[test]
fn fork_creates_fresh_child_session() -> Result<(), String> {
    let store = MemoryStore::default();
    let deps = LifecycleDeps {
        store: &store,
        update: None,
    };
    let parent = root_session("parent-1")?;
    let child = child_session("child-1")?;
    start_ok(&deps, &parent, "st")?;

    let out = handle_lifecycle_event(
        &deps,
        LifecycleEvent::ForkSession {
            parent: parent.clone(),
            child: child.clone(),
            event_ts_ms: 200,
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(
        out.transition,
        skill_issue_application::ports::LifecycleCommitOutcome::Applied
    );
    assert!(store.registry.borrow().sessions.contains_key(&child.key));
    Ok(())
}

#[test]
fn retire_tombstones_session_and_preserves_rolling_debits() -> Result<(), String> {
    let store = MemoryStore::default();
    let mut ledger = DebitLedger::empty();
    ledger.permits.push(CommittedPermit {
        id: 1,
        scope: OperationScope::PromptTurn {
            session_id: "ret-1".into(),
            turn_seq: 1,
        },
        charged_ms: 5_000,
        consumed: true,
    });
    *store.permit_ledger.borrow_mut() = ledger;
    store.permit_endpoints.borrow_mut().insert(1, "ep-1".into());
    let deps = LifecycleDeps {
        store: &store,
        update: None,
    };
    let s1 = root_session("ret-1")?;
    start_ok(&deps, &s1, "st")?;

    let out = handle_lifecycle_event(
        &deps,
        LifecycleEvent::RetireSession {
            session: s1.clone(),
            source_id: "bye".into(),
            event_ts_ms: 100 + skill_issue_domain::session::SESSION_RETIRE_TTL_MS,
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(
        out.transition,
        skill_issue_application::ports::LifecycleCommitOutcome::Applied
    );
    let reg: SessionRegistry = store.registry.borrow().clone();
    assert!(reg.tombstones.contains(&s1.key));
    assert_eq!(store.permit_count_for("ep-1"), 1);
    Ok(())
}
