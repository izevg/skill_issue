use super::*;

const URL: &str = "http://127.0.0.1:4242";

#[test]
fn announcement_is_a_json_line_with_discovery_coordinates() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("ui-session.json");
    let discovery = Discovery {
        path: path.clone(),
        _lock: None,
    };
    let mut output = Vec::new();

    // Act
    discovery.announce(&mut output, URL, None)?;

    // Assert
    let expected = json!({
        "schema_version": "1", "url": URL, "pid": process::id(), "token_file": path,
    });
    assert_eq!(output, format!("{expected}\n").as_bytes());
    Ok(())
}

#[test]
fn close_reports_a_discovery_file_replaced_by_a_directory() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let discovery = Discovery {
        path: temp.path().to_path_buf(),
        _lock: None,
    };

    // Act
    let result = discovery.close().map_err(|error| error.exit);

    // Assert
    assert!(matches!(result, Err(1 | 5)));
    Ok(())
}

#[test]
fn dropping_discovery_removes_its_published_file() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let credentials = Credentials::new(false, true)?;
    let discovery = Discovery::publish(temp.path(), URL, &credentials, 4242, false)?;
    let path = discovery.path.clone();

    // Act
    drop(discovery);
    let result = fs::metadata(path).map_err(|error| error.kind());

    // Assert
    assert!(matches!(result, Err(io::ErrorKind::NotFound)));
    Ok(())
}

#[test]
fn stale_session_file_names_require_a_complete_url_safe_nonce() {
    // Arrange
    let valid = format!("ui-session-42-{}.json", "x".repeat(43));
    let invalid_chars = format!("ui-session-42-{}%.json", "x".repeat(42));
    let names = [valid.as_str(), "ui-session-42-short.json", &invalid_chars];

    // Act
    let pids = names.map(|name| session_pid(Path::new(name)));

    // Assert
    assert_eq!(pids, [Some("42"), None, None]);
}

#[cfg(any(unix, windows))]
#[test]
fn live_process_snapshot_contains_the_current_pid() -> io::Result<()> {
    // Arrange
    let current_pid = process::id();

    // Act
    let pids = live_pids()?;

    // Assert
    assert!(pids.contains(&current_pid));
    Ok(())
}

#[cfg(unix)]
#[test]
fn process_snapshot_parses_a_padded_pid() -> io::Result<()> {
    // Arrange
    let line = "  4242 ";

    // Act
    let pid = process_id(line)?;

    // Assert
    assert_eq!(pid, 4242);
    Ok(())
}

#[cfg(unix)]
#[test]
fn discovery_restricts_an_existing_file_to_owner_read_and_write() -> io::Result<()> {
    // Arrange
    use std::os::unix::fs::PermissionsExt;
    let file = tempfile::NamedTempFile::new()?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;

    // Act
    restrict_permissions(file.as_file(), file.path())?;
    let mode = file.as_file().metadata()?.permissions().mode() & 0o777;

    // Assert
    assert_eq!(mode, 0o600);
    Ok(())
}
