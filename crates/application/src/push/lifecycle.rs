//! Session lifecycle use cases: start, compact generation, fork, and retire.

use skill_issue_domain::session::{EventReceipt, SessionRef, TransitionOutcome};
use skill_issue_domain::update::Event as UpdateEvent;

use crate::ApplicationError;
use crate::ports::{StateStorePort, UpdatePort};

/// Injected ports required to process session lifecycle events.
pub struct LifecycleDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Optional updater state port used to surface one-time session-start notices.
    pub update: Option<&'a dyn UpdatePort>,
}

/// Normalized lifecycle event emitted by a trusted host bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// Start a new root session at generation 1.
    SessionStart {
        /// Target root session reference.
        session: SessionRef,
        /// Immutable host start event identifier.
        source_id: String,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
    /// Advance generation and reset `TouchFocus` on context compaction/clear.
    CompactGeneration {
        /// Target session reference carrying `expected_gen`.
        session: SessionRef,
        /// Expected current generation before increment.
        expected_gen: u64,
        /// Immutable compaction occurrence identifier.
        source_id: String,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
    /// Fork a fresh child session with empty bindings and empty focus.
    ForkSession {
        /// Existing live parent session reference.
        parent: SessionRef,
        /// New child session reference at generation 1.
        child: SessionRef,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
    /// Permanently retire a session while preserving rolling-minute debits.
    RetireSession {
        /// Target session reference to tombstone.
        session: SessionRef,
        /// Immutable retirement event identifier.
        source_id: String,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
}

/// Outcome of applying a lifecycle event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleOutcome {
    /// Whether the event mutated the session registry.
    pub transition: TransitionOutcome,
    /// Optional one-time pending self-update notice popped on `SessionStart`.
    pub update_notice: Option<UpdateEvent>,
}

fn pop_pending_update_notice(update_port: Option<&dyn UpdatePort>) -> Option<UpdateEvent> {
    let port = update_port?;
    let mut state = match port.load_update_state() {
        Ok(s) => s,
        Err(_err) => return None,
    };
    let notice = state.take_pending()?;
    match port.save_update_state(&state) {
        Ok(()) => Some(notice),
        Err(_err) => None,
    }
}

/// Applies one normalized session lifecycle event atomically to the durable store.
pub fn handle_lifecycle_event(
    deps: &LifecycleDeps<'_>,
    event: LifecycleEvent,
) -> Result<LifecycleOutcome, ApplicationError> {
    let mut registry = deps.store.load_registry()?;
    let (transition, update_notice) = match event {
        LifecycleEvent::SessionStart {
            session,
            source_id,
            event_ts_ms,
        } => {
            let receipt = EventReceipt::Start { source_id };
            let out = registry.start_session(session, receipt, event_ts_ms)?;
            let notice = if out == TransitionOutcome::Applied {
                pop_pending_update_notice(deps.update)
            } else {
                None
            };
            (out, notice)
        }
        LifecycleEvent::CompactGeneration {
            session,
            expected_gen,
            source_id,
            event_ts_ms,
        } => {
            let receipt = EventReceipt::Invalidate {
                generation: expected_gen,
                source_id,
            };
            let out = registry.compact_generation(&session, expected_gen, receipt, event_ts_ms)?;
            (out, None)
        }
        LifecycleEvent::ForkSession {
            parent,
            child,
            event_ts_ms,
        } => {
            let receipt = EventReceipt::Fork {
                generation: parent.generation,
                child: child.key.clone(),
            };
            let out = registry.fork_session(&parent, child, receipt, event_ts_ms);
            (out, None)
        }
        LifecycleEvent::RetireSession {
            session,
            source_id,
            event_ts_ms,
        } => {
            let receipt = EventReceipt::Retire {
                generation: session.generation,
                source_id,
            };
            let out = registry.retire_session(&session, receipt, event_ts_ms);
            (out, None)
        }
    };
    if transition == TransitionOutcome::Applied {
        deps.store.save_registry(&registry)?;
    }
    Ok(LifecycleOutcome {
        transition,
        update_notice,
    })
}
