use std::cell::RefCell;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    LifecycleCommitOutcome, LifecycleTransition, SessionEventMeta,
};
use skill_issue_application::push::{LifecycleDeps, LifecycleEvent, handle_lifecycle_event};
use skill_issue_domain::update::{Event as UpdateEvent, Target, UpdateState, Version};

use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::root_session;
use crate::fixtures::system_fakes::MockUpdate;

fn mock_update_with_notice(key: &str) -> Result<MockUpdate, String> {
    let mut state = UpdateState::default();
    let from = Version::parse("0.1.0").map_err(|e| e.to_string())?;
    let to = Version::parse("0.2.0").map_err(|e| e.to_string())?;
    state.record_updated(&from, &to);
    let notice = UpdateEvent::Updated {
        from: from.to_string(),
        to: to.to_string(),
    };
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
        notices: RefCell::new(std::collections::BTreeMap::from([(
            key.into(),
            Ok(Some(notice)),
        )])),
    })
}

struct Start {
    store: MemoryStore,
    updater: MockUpdate,
    key: String,
    command: LifecycleTransition,
    request: LifecycleEvent,
}

impl Start {
    fn new(outcome: Result<LifecycleCommitOutcome, ApplicationError>) -> Result<Self, String> {
        let session = root_session("notice")?;
        let key = format!("{}|7:start-1", session.canonical_bound_scope_key());
        let updater = mock_update_with_notice(&key)?;
        let store = MemoryStore::default();
        let command = LifecycleTransition::Start(SessionEventMeta {
            session: session.clone(),
            source_id: "start-1".into(),
            event_ts_ms: 100,
        });
        let request = LifecycleEvent::SessionStart {
            session,
            source_id: "start-1".into(),
            event_ts_ms: 100,
        };
        store.lifecycle.set(command.clone(), outcome);
        Ok(Self {
            store,
            updater,
            key,
            command,
            request,
        })
    }
    fn deps(&self) -> LifecycleDeps<'_> {
        LifecycleDeps {
            store: &self.store,
            update: Some(&self.updater),
        }
    }
}

#[test]
fn committed_start_replay_retries_the_same_notice_key() -> Result<(), String> {
    // Arrange
    let h = Start::new(Ok(LifecycleCommitOutcome::CommittedReplay))?;
    // Act
    let replay = handle_lifecycle_event(&h.deps(), h.request.clone()).map_err(|e| e.to_string())?;
    // Assert
    assert_eq!(*h.store.lifecycle_calls.borrow(), [h.command]);
    assert_eq!(*h.updater.claimed_keys.borrow(), [h.key]);
    assert_eq!(replay.transition, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(
        replay.update_notice,
        Some(UpdateEvent::Updated {
            from: "0.1.0".into(),
            to: "0.2.0".into()
        })
    );
    Ok(())
}

#[test]
fn committed_start_surfaces_claim_failure_and_preserves_the_notice() -> Result<(), String> {
    // Arrange
    let h = Start::new(Ok(LifecycleCommitOutcome::Applied))?;
    let err = ApplicationError::UpdateFailed("claim unavailable".into());
    h.updater
        .notices
        .borrow_mut()
        .insert(h.key.clone(), Err(err.clone()));
    // Act
    let outcome =
        handle_lifecycle_event(&h.deps(), h.request.clone()).map_err(|e| e.to_string())?;
    // Assert
    assert_eq!(*h.store.lifecycle_calls.borrow(), [h.command]);
    assert_eq!(*h.updater.claimed_keys.borrow(), [h.key]);
    assert_eq!(outcome.transition, LifecycleCommitOutcome::Applied);
    assert_eq!(outcome.update_notice_error, Some(err));
    assert_eq!(outcome.update_notice, None);
    Ok(())
}

#[test]
fn failed_session_start_preserves_pending_update_notice() -> Result<(), String> {
    // Arrange
    let err = ApplicationError::StoreUnavailable("busy".into());
    let h = Start::new(Err(err.clone()))?;
    // Act
    let res = handle_lifecycle_event(&h.deps(), h.request.clone());
    // Assert
    assert_eq!(res, Err(err));
    assert_eq!(*h.store.lifecycle_calls.borrow(), [h.command]);
    assert!(h.updater.claimed_keys.borrow().is_empty());
    Ok(())
}
