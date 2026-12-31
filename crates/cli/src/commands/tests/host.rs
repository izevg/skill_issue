use std::cell::Cell;

use super::*;
use crate::commands::tests::{TestResult, checked, runtime};

fn hint() -> SessionHint {
    SessionHint {
        harness_id: HarnessId::Codex,
        host_session_id: Some("host-session".into()),
        child_id_opt: None,
        is_subagent: false,
        cwd: None,
        roots: vec![],
        model: None,
        transcript: None,
    }
}

fn start() -> SkillEvent {
    SkillEvent::SessionStart {
        hint: hint(),
        source: Some("startup".into()),
    }
}

fn settings(no_update_env: bool, update_check: bool) -> TestResult<GlobalConfig> {
    let temp = tempfile::tempdir()?;
    let config = skill_issue_adapters::config::CentralConfig::new(temp.path().join("config.toml"));
    let mut settings = config.load_global_config()?;
    settings.no_update_env = no_update_env;
    settings.update_check = update_check;
    Ok(settings)
}

#[test]
fn session_start_requests_the_update_only_when_enabled() -> TestResult {
    // Arrange
    let event = start();
    let enabled = settings(false, true)?;
    let opted_out = settings(true, true)?;
    let disabled = settings(false, false)?;
    let requests = std::cell::RefCell::new(Vec::new());
    let record = |label| {
        let requests = &requests;
        move || {
            requests.borrow_mut().push(label);
            Ok(())
        }
    };

    // Act
    checked(schedule_update(&event, || Ok(enabled), record("enabled")))?;
    checked(schedule_update(
        &event,
        || Ok(opted_out),
        record("opted out"),
    ))?;
    checked(schedule_update(&event, || Ok(disabled), record("disabled")))?;

    // Assert
    assert_eq!(requests.into_inner(), ["enabled"]);
    Ok(())
}

#[test]
fn background_update_reports_a_missing_executable() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let executable = temp.path().join("missing.exe");

    // Act
    let error = spawn_background_update(&executable)
        .err()
        .ok_or("Expected a spawn error for the missing executable")?;

    // Assert
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    Ok(())
}

#[test]
fn non_start_event_does_not_read_update_configuration() -> TestResult {
    // Arrange
    let stop = SkillEvent::Stop {
        hint: hint(),
        already_continuing: false,
        eligible: true,
    };
    let config_error = ApplicationError::InvalidArgs("Unloaded update config".into());
    let requests = Cell::new(0);

    // Act
    checked(schedule_update(
        &stop,
        || Err(config_error),
        || {
            requests.set(requests.get() + 1);
            Ok(())
        },
    ))?;

    // Assert
    assert_eq!(requests.get(), 0);
    Ok(())
}

#[test]
fn hook_input_accepts_four_mib() -> TestResult {
    // Arrange
    let payload = " ".repeat(4_194_304);

    // Act
    let read = checked(read_hook_payload(payload.as_bytes()))?;

    // Assert
    assert_eq!(read, payload);
    Ok(())
}

#[test]
fn hook_input_rejects_the_first_byte_above_four_mib() -> TestResult {
    // Arrange
    let payload = " ".repeat(4_194_305);

    // Act
    let result = read_hook_payload(payload.as_bytes());
    let error = result.err().ok_or("Expected excess payload rejection")?;

    // Assert
    assert_eq!(error.envelope["error"]["code"], "INVALID_ARGS");
    Ok(())
}

struct ClosedWriter;

impl Write for ClosedWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn hook_with_no_diagnostics_does_not_touch_the_diagnostic_writer() {
    // Arrange
    let response = Response {
        exit_code: 0,
        stdout: "{}\n".into(),
        stderr: String::new(),
    };
    let mut output = Vec::new();
    let mut reports = Vec::new();

    // Act
    emit_hook_to(response, &mut output, ClosedWriter, |text| {
        reports.push(text.to_owned())
    });

    // Assert
    assert_eq!(output, b"{}\n");
    assert_eq!(reports, Vec::<String>::new());
}

#[test]
fn scope_frames_nonblank_child_ids() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let input = SessionHint {
        cwd: Some(temp.path().display().to_string()),
        child_id_opt: Some("child-2".into()),
        ..hint()
    };

    // Act
    let (_, key, _) = build_hook_scope(&input).ok_or("Expected a verified child scope")?;

    // Assert
    assert_eq!(
        key.host,
        HostIdentity::Child("12:host-sessionchild-2".into())
    );
    Ok(())
}

#[test]
fn scope_treats_a_whitespace_child_id_as_a_root_session() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let input = SessionHint {
        cwd: Some(temp.path().display().to_string()),
        child_id_opt: Some(" \t ".into()),
        ..hint()
    };

    // Act
    let (_, key, _) = build_hook_scope(&input).ok_or("Expected a root session scope")?;

    // Assert
    assert_eq!(key.host, HostIdentity::Root("host-session".into()));
    Ok(())
}

#[test]
fn startup_is_not_an_implicit_session_autostart() {
    // Arrange
    let event = start();

    // Act
    let autostart = should_autostart(&event);

    // Assert
    assert!(!autostart);
}

fn session(host: HostIdentity, scope: ScopeKey) -> SessionRef {
    SessionRef {
        key: SessionKey {
            harness: HarnessId::Codex.into(),
            host,
        },
        scope,
        generation: 1,
    }
}

#[test]
fn a_child_inherits_only_from_the_matching_host_in_its_own_worktree() {
    // Arrange
    let scope = ScopeKey::new("/project", "/worktree");
    let parent_host = HostIdentity::Root("root".into());
    let parent = session(parent_host.clone(), scope.clone());
    let other_worktree = session(parent_host, ScopeKey::new("/project", "/other-worktree"));
    let other_host = session(HostIdentity::Root("other".into()), scope.clone());
    let child = session(HostIdentity::Child("4:rootsubagent".into()), scope.clone());
    let sessions = [other_worktree, other_host, parent.clone()];

    // Act
    let resolved = resolve_parent(&sessions, &child.key, &scope, "root", Some("subagent"));

    // Assert
    assert_eq!(resolved, Some(parent));
}

#[test]
fn prompt_receipts_use_the_host_event_and_turn_ids() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = runtime(temp.path())?;
    let event = SkillEvent::PromptSubmit {
        hint: hint(),
        prompt: "Review the integration.".into(),
        prompt_id: Some("prompt-17".into()),
        turn_id: Some("turn-5".into()),
    };

    // Act
    let identity = hook_event_identity(&runtime, &event, 125);

    // Assert
    assert_eq!(identity, ("prompt-17".into(), Some("turn-5".into())));
    Ok(())
}
