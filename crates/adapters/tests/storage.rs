#[path = "storage/cache.rs"]
mod cache;
#[path = "storage/controls/mod.rs"]
mod controls;
#[path = "storage/observability/mod.rs"]
mod observability;
#[path = "storage/permits.rs"]
mod permits;
#[path = "storage/prompts.rs"]
mod prompts;
#[path = "support/scored_turn.rs"]
mod scored_turn;
#[path = "storage/sessions.rs"]
mod sessions;

use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{
    ClockPort, LifecycleTransition, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

struct TestClock(AtomicU64);

impl TestClock {
    fn new(ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(ms)))
    }

    fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl ClockPort for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn database() -> TestResult<(tempfile::TempDir, SqliteStore, Arc<TestClock>)> {
    let directory = tempfile::tempdir()?;
    let clock = TestClock::new(10_000);
    let store = SqliteStore::open_with_clock(directory.path().join("state.db"), clock.clone())?;
    Ok((directory, store, clock))
}

fn session() -> TestResult<SessionRef> {
    Ok(SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project/worktree"),
        "host-session",
    )?)
}

fn start(store: &SqliteStore, session: &SessionRef) -> TestResult {
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: session.clone(),
        source_id: "session-start".into(),
        event_ts_ms: 1,
    }))?;
    Ok(())
}
