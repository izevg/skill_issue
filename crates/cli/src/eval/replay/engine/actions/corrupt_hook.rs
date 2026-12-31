use std::{
    io::{self, Write},
    net::{Ipv4Addr, TcpListener},
    process::{Command, Output, Stdio},
};

use serde_json::{Value, json};

use crate::output::Failure;

use super::{Engine, field};

pub(in crate::eval::replay::engine) fn observe_corrupt_hook(
    engine: &Engine<'_>,
    event: &Value,
) -> Result<Value, Failure> {
    let judge = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    judge.set_nonblocking(true)?;
    let output = invoke(engine, event, &format!("http://{}", judge.local_addr()?))?;
    let calls = observed_calls(judge.accept().map(|_| ()))?;
    report(output, calls)
}

fn observed_calls(accepted: io::Result<()>) -> Result<u64, Failure> {
    match accepted {
        Ok(()) => Ok(1),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(0),
        Err(error) => Err(error.into()),
    }
}

fn report(output: Output, calls: u64) -> Result<Value, Failure> {
    let frame = String::from_utf8(output.stdout)
        .map_err(|_| Failure::unavailable("Replay hook returned non-UTF-8 output"))?;
    let body = frame.trim_end_matches('\n');
    let stderr = String::from_utf8_lossy(&output.stderr);
    let parsed = serde_json::from_str::<Value>(body);
    let valid = parsed.as_ref().is_ok_and(|value| value.is_object());
    let injected = parsed.map_or(0, |value| {
        value["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .map_or(0, |text| text.chars().count())
    });
    Ok(json!({
        "scorer_calls_delta":calls,"exit_code":output.status.code(),"stdout_valid_protocol_json":valid,
        "stray_stdout_bytes":frame.len().saturating_sub(body.len() + 1),"stdout_json_exact":body,
        "injected_chars":injected,"diagnostic_code":stderr.contains("STORE_CORRUPT").then_some("index_corrupt"),
    }))
}

fn invoke(engine: &Engine<'_>, event: &Value, url: &str) -> Result<Output, Failure> {
    let base = &engine.base;
    let mut command = Command::new(std::env::current_exe()?);
    let id = field(event, "session_id")?;
    let prompt = field(event, "prompt")?;
    command
        .env_clear()
        .current_dir(base)
        .env("HOME", base)
        .env("USERPROFILE", base)
        .env("XDG_CONFIG_HOME", base.join("config"))
        .env("APPDATA", base.join("config"))
        .env("LOCALAPPDATA", base.join("data"))
        .env("SKILL_ISSUE_DATA_DIR", base.join("data"))
        .env("SKILL_ISSUE_CACHE_DIR", base.join("cache"))
        .env("SKILL_ISSUE_DB", engine.store.path())
        .env("SKILL_ISSUE_NO_UPDATE", "1")
        .env("SYSTEMONE_MODEL_URL", url)
        .env("SYSTEMONE_MODEL_PIN", "fixture@1.0.0")
        .args(["hook", "codex"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    forward_system_env(&mut command);
    let mut child = command.spawn()?;
    let payload =
        json!({"hook_event_name":"UserPromptSubmit","session_id":id,"cwd":base,"prompt":prompt});
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Failure::unavailable("Replay hook has no input pipe"))?;
    let written = stdin.write_all(payload.to_string().as_bytes());
    drop(stdin);
    let output = child.wait_with_output()?;
    written?;
    Ok(output)
}

#[cfg(windows)]
fn forward_system_env(command: &mut Command) {
    for key in ["SystemRoot", "WINDIR", "COMSPEC"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::error_code;

    #[test]
    fn an_accept_failure_cannot_be_reported_as_zero_scorer_calls() {
        // Arrange
        let accept = Err(io::Error::from(io::ErrorKind::PermissionDenied));

        // Act
        let code = error_code(observed_calls(accept));

        // Assert
        assert_eq!(code, "PERMISSION_DENIED");
    }
}
