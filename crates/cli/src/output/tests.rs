use std::path::PathBuf;

use super::*;

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    flushed: bool,
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushed = true;
        Ok(())
    }
}

#[test]
fn text_reaches_the_writer_and_is_flushed() -> io::Result<()> {
    // Arrange
    let mut output = Output::default();

    // Act
    write(&mut output, "dashboard ready\n")?;

    // Assert
    assert_eq!(output.bytes, b"dashboard ready\n");
    assert!(output.flushed);
    Ok(())
}

#[test]
fn json_is_one_flushed_line() -> io::Result<()> {
    // Arrange
    let mut output = Output::default();
    let value = json!({"ready": true});

    // Act
    write_json(&mut output, &value)?;

    // Assert
    assert_eq!(output.bytes, b"{\"ready\":true}\n");
    assert!(output.flushed);
    Ok(())
}

#[test]
fn human_content_is_written_as_plain_text() -> Result<(), Failure> {
    // Arrange
    let mut output = Vec::new();
    let content = ResultOutput::Content(json!({"content": "a skill\n"}));

    // Act
    Carrier::Human.emit_to(content, &mut output)?;

    // Assert
    assert_eq!(output, b"a skill\n");
    Ok(())
}

#[test]
fn flags_select_only_the_carrier_supported_by_the_command() {
    // Arrange
    let cases: [(&[&str], Carrier); 5] = [
        (&["ui", "--json-ready"], Carrier::StderrJson),
        (&["eval", "parity", "--jsonl"], Carrier::Human),
        (&["update", "--background"], Carrier::Background),
        (&["skills", "search", "--json"], Carrier::Human),
        (&["skills", "lookup", "--json"], Carrier::Json),
    ];

    // Act
    let actual = cases.map(|(args, _)| {
        let argv: Vec<_> = args.iter().map(OsString::from).collect();
        Carrier::detect(&argv)
    });

    // Assert
    assert_eq!(actual, cases.map(|(_, carrier)| carrier));
}

#[test]
fn application_failures_keep_distinct_exit_classes() {
    // Arrange
    let codes = ["PRIVACY_POLICY_BLOCKED", "STORE_CORRUPT", "UNKNOWN"];

    // Act
    let exits = codes.map(app_exit);

    // Assert
    assert_eq!(exits, [5, 8, 1]);
}

#[test]
fn setup_failures_keep_diagnostic_classes() {
    // Arrange
    let errors = [
        SetupError::GuardRequired,
        SetupError::BackupNotFound("archive".into()),
        SetupError::InvalidPort,
        SetupError::Io {
            path: PathBuf::from("configuration"),
            source: io::ErrorKind::PermissionDenied.into(),
        },
    ];

    // Act
    let failures = errors.map(Failure::from);
    let actual = failures.map(|failure| (failure.exit, failure.envelope["error"]["code"].clone()));

    // Assert
    assert_eq!(
        actual,
        [
            (6, json!("GUARDED_WRITE_REQUIRED")),
            (4, json!("BACKUP_NOT_FOUND")),
            (2, json!("INVALID_ARGS")),
            (5, json!("PERMISSION_DENIED")),
        ]
    );
}
