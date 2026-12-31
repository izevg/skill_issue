use std::{cell::Cell, path::Path, time::Duration};

use serde_json::{Value, json};

use super::*;

#[test]
fn json_startup_announces_discovery_without_the_browser_capability() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = Runtime::open(crate::runtime::test_local(temp.path()))?;
    let args = Ui {
        port: 0,
        open: true,
        json_ready: true,
        install_t3: false,
        print_t3_json: false,
        install_vscode: false,
        install_cursor: false,
    };
    let mut ready = Vec::new();
    let browser = Cell::new(String::new());

    // Act
    run(
        args,
        |args| bind(args, runtime, || Ok(Arc::new(AtomicBool::new(false)))),
        |discovery, origin, handoff| discovery.announce(&mut ready, origin, handoff),
        |url| {
            browser.set(url.to_owned());
            Ok(())
        },
    )?;
    let frame = serde_json::from_slice::<Value>(&ready);
    let browser = browser.into_inner();

    // Assert
    let frame = frame.map_err(|_| Failure::unavailable("Expected JSON readiness"))?;
    assert_eq!(frame["schema_version"], "1");
    assert_eq!(frame["pid"], json!(std::process::id()));
    assert_eq!(
        browser.split_once("/#bootstrap=").map(|(origin, _)| origin),
        frame["url"].as_str()
    );
    let path = frame["token_file"].as_str().map(Path::new);
    assert_eq!(path.map(Path::exists), Some(false));
    Ok(())
}

#[test]
fn busy_runtime_retries_only_before_the_deadline() -> Result<(), Failure> {
    // Arrange
    let start = Instant::now();
    let elapsed = Cell::new(Duration::ZERO);
    let attempts = Cell::new(0);
    let delays = std::cell::RefCell::new(Vec::new());
    let temp = tempfile::tempdir()?;
    let runtime = Runtime::open(crate::runtime::test_local(temp.path()))?;
    let busy = || Failure::new(8, "STORE_BUSY", "Database is locked");
    let mut responses = [Err(busy()), Err(busy()), Ok(runtime)].into_iter();

    // Act
    let result = open_runtime(
        || {
            attempts.set(attempts.get() + 1);
            responses
                .next()
                .ok_or_else(|| Failure::unavailable("Retry fixture exhausted"))?
        },
        || start + elapsed.get(),
        |delay| {
            delays.borrow_mut().push(delay);
            elapsed.set(elapsed.get() + Duration::from_secs(2));
        },
    );

    // Assert
    assert_eq!(result.err().map(|error| error.exit), Some(8));
    assert_eq!(attempts.get(), 2);
    assert_eq!(delays.into_inner(), [Duration::from_millis(30)]);
    Ok(())
}

#[test]
fn non_busy_runtime_failure_is_returned_immediately() -> Result<(), Failure> {
    // Arrange
    let start = Instant::now();
    let elapsed = Cell::new(Duration::ZERO);
    let temp = tempfile::tempdir()?;
    let runtime = Runtime::open(crate::runtime::test_local(temp.path()))?;
    let invalid = Failure::new(3, "SCORER_CONFIG_INVALID", "Invalid scorer");
    let mut responses = [Err(invalid), Ok(runtime)].into_iter();

    // Act
    let result = open_runtime(
        || {
            responses
                .next()
                .ok_or_else(|| Failure::unavailable("Retry fixture exhausted"))?
        },
        || start + elapsed.get(),
        |_| elapsed.set(Duration::from_secs(3)),
    );

    // Assert
    assert_eq!(result.err().map(|error| error.exit), Some(3));
    assert_eq!(elapsed.get(), Duration::ZERO);
    Ok(())
}

#[test]
fn fatal_accept_failure_reaches_the_server() {
    // Arrange
    let error = io::ErrorKind::ConnectionAborted;

    // Act
    let accepted = accepted_socket(Err(error.into())).map_err(|error| error.kind());

    // Assert
    assert!(matches!(accepted, Err(io::ErrorKind::ConnectionAborted)));
}

#[test]
fn closing_a_connection_returns_its_slot() {
    // Arrange
    let active = Arc::new(AtomicUsize::new(2));
    let slot = ConnectionSlot(Arc::clone(&active));

    // Act
    drop(slot);
    let remaining = active.load(Ordering::Relaxed);

    // Assert
    assert_eq!(remaining, 1);
}

#[test]
fn expected_disconnections_are_silent_and_other_errors_are_reported() {
    // Arrange
    let kinds = [io::ErrorKind::BrokenPipe, io::ErrorKind::PermissionDenied];

    // Act
    let reports = kinds.map(|kind| {
        let mut message = None;
        report_connection(Err(kind.into()), |text| message = Some(text.to_owned()));
        message
    });

    // Assert
    assert_eq!(
        reports,
        [
            None,
            Some("skill-issue: dashboard connection failed".into())
        ]
    );
}
