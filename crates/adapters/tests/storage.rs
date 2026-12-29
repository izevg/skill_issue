#[path = "storage/cache.rs"]
mod cache;
#[path = "storage/permits.rs"]
mod permits;
#[path = "storage/prompts.rs"]
mod prompts;
#[path = "storage/sessions.rs"]
mod sessions;

use std::error::Error;

use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{LifecycleTransition, SessionEventMeta, StateStorePort};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn database() -> TestResult<(tempfile::TempDir, SqliteStore)> {
    let directory = tempfile::tempdir()?;
    let store = SqliteStore::open(directory.path().join("state.db"))?;
    Ok((directory, store))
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
