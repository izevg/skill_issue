#![cfg(unix)]

mod controls;
mod launch;
mod projections;
mod security;

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::{ChildStdout, Command, Stdio},
    time::Duration,
};

use serde_json::{Value, json};

use super::support::{Running, Sandbox, TestResult};

pub(crate) struct Dashboard {
    child: Running,
    host: String,
    token: String,
    discovery: PathBuf,
    stdout: BufReader<ChildStdout>,
}

impl Dashboard {
    pub(crate) fn start(sandbox: &Sandbox) -> TestResult<Self> {
        let mut command = sandbox.command();
        command.arg("ui");
        Self::from_command(command)
    }

    fn from_command(command: Command) -> TestResult<Self> {
        Self::read_ready(Self::spawn_ephemeral(command)?)
    }

    fn spawn_ephemeral(mut command: Command) -> TestResult<(Running, BufReader<ChildStdout>)> {
        command.args(["--port", "0", "--json-ready"]);
        spawn_dashboard(command)
    }

    fn ready(command: Command) -> TestResult<Self> {
        Self::read_ready(spawn_dashboard(command)?)
    }

    fn read_ready((child, mut stdout): (Running, BufReader<ChildStdout>)) -> TestResult<Self> {
        let line = startup_line(&mut stdout)?;
        let ready: Value = serde_json::from_str(&line)?;
        if ready["schema_version"] != "1" || ready["pid"] != child.0.id() {
            return Err("Invalid dashboard ready frame".into());
        }
        let url = ready["url"].as_str().ok_or("dashboard URL")?;
        let discovery = PathBuf::from(ready["token_file"].as_str().ok_or("discovery file path")?);
        Self::from_discovery(child, stdout, url, discovery)
    }

    fn from_discovery(
        child: Running,
        stdout: BufReader<ChildStdout>,
        url: &str,
        discovery: PathBuf,
    ) -> TestResult<Self> {
        let host = url.strip_prefix("http://").ok_or("HTTP URL")?.to_owned();
        let session: Value = serde_json::from_slice(&fs::read(&discovery)?)?;
        let token = session["token"]
            .as_str()
            .ok_or("dashboard token")?
            .to_owned();
        Ok(Self {
            child,
            host,
            token,
            discovery,
            stdout,
        })
    }

    fn extra_output(&mut self) -> TestResult<String> {
        let mut remaining = String::new();
        self.stdout.read_to_string(&mut remaining)?;
        Ok(remaining)
    }

    fn raw(&self, request: &str) -> TestResult<TcpStream> {
        let mut socket = TcpStream::connect(&self.host)?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.write_all(request.as_bytes())?;
        Ok(socket)
    }

    pub(crate) fn get(&self, path: &str) -> TestResult<Http> {
        self.get_with(path, &self.token)
    }

    pub(crate) fn get_unsigned(&self, path: &str) -> TestResult<Http> {
        self.complete(&format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n",
            self.host
        ))
    }

    fn get_with(&self, path: &str, token: &str) -> TestResult<Http> {
        self.complete(&format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\r\n",
            self.host, token
        ))
    }

    fn stream(&self, cursor: &str) -> TestResult<BufReader<TcpStream>> {
        let socket = self.raw(&format!(
            "GET /api/v1/events/stream HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nLast-Event-ID: {cursor}\r\n\r\n",
            self.host, self.token
        ))?;
        Ok(BufReader::new(socket))
    }

    pub(crate) fn wait_operation(&self, accepted: &Http) -> TestResult<Value> {
        let body = accepted.json()?;
        let id = body["operation_id"]
            .as_str()
            .ok_or("Expected a queued operation ID")?;
        let path = format!("/api/v1/operations/{id}");
        (0..80)
            .map(|_| {
                std::thread::sleep(Duration::from_millis(20));
                self.get(&path).and_then(|http| http.json())
            })
            .find(|result| {
                result.as_ref().map_or(true, |body| {
                    ["succeeded", "failed", "needs_confirmation"]
                        .iter()
                        .any(|status| body["status"] == *status)
                })
            })
            .ok_or("Operation did not reach a terminal state")?
    }

    fn complete(&self, request: &str) -> TestResult<Http> {
        let mut socket = self.raw(request)?;
        let mut bytes = Vec::new();
        socket.read_to_end(&mut bytes)?;
        let boundary = bytes
            .windows(4)
            .position(|value| value == b"\r\n\r\n")
            .ok_or("HTTP header delimiter")?;
        let header = std::str::from_utf8(&bytes[..boundary])?;
        let status = header
            .split_whitespace()
            .nth(1)
            .ok_or("HTTP status")?
            .parse()?;
        let headers = header
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        Ok(Http {
            status,
            headers,
            body: bytes[boundary + 4..].to_vec(),
        })
    }

    fn reindex(&self, full: bool) -> TestResult<Http> {
        self.post("/api/v1/library/reindex", 1, json!({"full":full}))
    }

    pub(crate) fn post(&self, path: &str, key: u32, body: Value) -> TestResult<Http> {
        self.post_json(path, key, body, "application/json")
    }

    fn post_json(&self, path: &str, key: u32, body: Value, media: &str) -> TestResult<Http> {
        let body = body.to_string();
        let length = body.len();
        let host = &self.host;
        let token = &self.token;
        self.complete(&format!(
            concat!(
                "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n",
                "Idempotency-Key: 693465ab-7043-40af-9c5b-{:012x}\r\nContent-Type: {}\r\n",
                "Content-Length: {}\r\n\r\n{}"
            ),
            path, host, token, key, media, length, body
        ))
    }
}

fn spawn_dashboard(mut command: Command) -> TestResult<(Running, BufReader<ChildStdout>)> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut child = Running(child);
    let stdout = child.0.stdout.take().ok_or("dashboard stdout pipe")?;
    Ok((child, BufReader::new(stdout)))
}

fn startup_line(stdout: &mut impl BufRead) -> TestResult<String> {
    let mut line = String::new();
    if stdout.read_line(&mut line)? == 0 {
        return Err("Dashboard stdout closed before readiness output".into());
    }
    Ok(line)
}

#[test]
fn dashboard_readiness_reports_early_clean_child_exit() -> TestResult {
    // Arrange
    let command = {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        command
    };

    // Act
    let (mut child, mut stdout) = spawn_dashboard(command)?;
    let result = startup_line(&mut stdout).map_err(|error| error.to_string());
    let status = child.0.wait()?;

    // Assert
    assert_eq!(status.code(), Some(0));
    assert_eq!(
        result,
        Err("Dashboard stdout closed before readiness output".into())
    );
    Ok(())
}

pub(crate) struct Http {
    pub(crate) status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Http {
    pub(crate) fn json(&self) -> TestResult<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

#[test]
fn dashboard_requires_the_exact_authority_and_bearer() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let unauthenticated = dashboard.complete(&format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: {}\r\n\r\n",
        dashboard.host
    ))?;
    let invalid_host =
        dashboard.complete("GET /api/v1/health HTTP/1.1\r\nHost: localhost:1234\r\n\r\n")?;
    let invalid_origin = dashboard.complete(&format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: {}\r\nOrigin: https://invalid.test\r\n\r\n",
        dashboard.host
    ))?;
    let query_auth = dashboard.get("/api/v1/health?token=ignored")?;
    let health = dashboard.get("/api/v1/health")?;

    // Assert
    assert_eq!(unauthenticated.status, 401);
    assert_eq!(invalid_host.status, 400);
    assert_eq!(invalid_origin.status, 403);
    assert_eq!(query_auth.status, 400);
    assert_eq!(health.status, 200);
    assert_eq!(health.json()?["schema_version"], "1");
    Ok(())
}

#[test]
fn dashboard_catalog_and_snapshot_use_the_persistent_cli_index() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let indexed = sandbox.run(&["index", "refresh"])?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let sessions = dashboard.get("/api/v1/sessions")?;
    let snapshot = dashboard.get("/api/v1/snapshot")?;
    let catalog = dashboard.get("/api/v1/skills")?;
    let doctor = dashboard.get("/api/v1/doctor")?;
    let icon = dashboard.get("/favicon.svg")?;

    // Assert
    assert!(indexed.status.success());
    assert_eq!(sessions.json()?["sessions"], json!([]));
    assert_eq!(snapshot.json()?["catalog_revision"], 1);
    assert_eq!(catalog.json()?["skills"][0]["skill_id"], "pdf-extract");
    assert_eq!(doctor.json()?["indexed_skills"], 1);
    assert_eq!(
        icon.body,
        include_bytes!("../../../../../docs/assets/icon.svg")
    );
    Ok(())
}

#[test]
fn dashboard_replays_durable_event_ids_and_detects_a_missing_cursor() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let index = sandbox.run(&["index", "refresh", "--json"])?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let first = first_event(dashboard.stream("0")?)?;
    let second_index = sandbox.run(&["index", "refresh", "--json"])?;
    let resumed = first_event(dashboard.stream(&first.0)?)?;
    let resync = dashboard.get("/api/v1/events/stream")?;
    let resync = String::from_utf8(resync.body)?;

    // Assert
    assert!(index.status.success());
    assert!(second_index.status.success());
    assert_library_event(first, 1);
    assert_library_event(resumed, 2);
    assert!(resync.starts_with("event: resync_required\n"));
    Ok(())
}

fn first_event(reader: impl BufRead) -> TestResult<(String, String, Value)> {
    let mut lines = reader.lines();
    lines
        .by_ref()
        .find(|line| line.as_ref().is_ok_and(String::is_empty))
        .ok_or("Missing HTTP header terminator")??;
    let id = lines.next().ok_or("Missing SSE id")??;
    let event = lines.next().ok_or("Missing SSE event")??;
    let data = lines.next().ok_or("Missing SSE data")??;
    let end = lines.next().ok_or("Missing SSE frame terminator")??;
    end.is_empty()
        .then_some(())
        .ok_or("Invalid SSE frame terminator")?;
    Ok((
        id.strip_prefix("id: ").ok_or("Missing id field")?.into(),
        event,
        serde_json::from_str(data.strip_prefix("data: ").ok_or("Missing data field")?)?,
    ))
}

fn assert_library_event((id, event, data): (String, String, Value), sequence: u64) {
    assert_eq!(event, "event: library_updated");
    assert_eq!(id, sequence.to_string());
    assert_eq!(
        data,
        json!({
            "schema_version":"1","event_type":"library_updated","event_seq":sequence,
            "catalog_revision":sequence,"session_pk":null,
        })
    );
}

#[test]
fn dashboard_control_receipts_survive_retry_and_reject_a_changed_request() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let accepted = dashboard.reindex(false)?;
    let repeated = dashboard.reindex(false)?;
    let changed = dashboard.reindex(true)?;
    let receipt = accepted.json()?;
    let operation = dashboard.get(&format!(
        "/api/v1/operations/{}",
        receipt["operation_id"].as_str().ok_or("operation handle")?
    ))?;

    // Assert
    assert_eq!(accepted.status, 202);
    assert_eq!(repeated.status, 202);
    assert_eq!(repeated.json()?, receipt);
    assert_eq!(changed.status, 409);
    assert_eq!(changed.json()?["error"]["code"], "IDEMPOTENCY_KEY_REUSED");
    assert_eq!(operation.json()?["operation_id"], receipt["operation_id"]);
    Ok(())
}
