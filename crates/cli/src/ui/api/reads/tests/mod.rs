use skill_issue_application::ports::{
    ClockPort, LifecycleCommitOutcome, LifecycleTransition, SessionEventMeta,
};
use skill_issue_domain::identity::{HarnessNamespace, ScopeKey, SessionRef};

use super::*;

fn start(runtime: &Runtime, project: &str, host: &str) -> Result<(), Failure> {
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new(project, project),
        host,
    )
    .map_err(|error| Failure::unavailable(&error.to_string()))?;
    let event_ts_ms = i64::try_from(runtime.clock.now_ms())
        .map_err(|_| Failure::unavailable("Session timestamp does not fit SQLite"))?;
    let outcome = runtime
        .store
        .apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
            session,
            source_id: format!("{host}-start"),
            event_ts_ms,
        }))?;
    match outcome {
        LifecycleCommitOutcome::Applied => Ok(()),
        _ => Err(Failure::unavailable("Session fixture was rejected")),
    }
}

#[test]
fn sessions_lists_only_the_requested_project() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = Runtime::open(crate::runtime::test_local(temp.path()))?;
    start(&runtime, "selected", "one")?;
    start(&runtime, "unrelated", "two")?;
    let request =
        Request::read(&b"GET /api/v1/sessions?project_key=selected HTTP/1.1\r\n\r\n"[..])?;

    // Act
    let response = sessions(&runtime, &request)?;
    let scopes = response["sessions"].as_array().map(|rows| {
        rows.iter()
            .map(|row| (row["project_key"].clone(), row["host_session_id"].clone()))
            .collect::<Vec<_>>()
    });

    // Assert
    assert_eq!(scopes, Some(vec![(json!("selected"), json!("one"))]));
    Ok(())
}

#[test]
fn metrics_accept_a_thirty_day_window() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = Runtime::open(crate::runtime::test_local(temp.path()))?;
    let request =
        Request::read(&b"GET /api/v1/metrics/summary?window_hours=720 HTTP/1.1\r\n\r\n"[..])?;

    // Act
    let response = metrics(&runtime, &request)?;

    // Assert
    assert_eq!(response["window_hours"], 720);
    Ok(())
}
