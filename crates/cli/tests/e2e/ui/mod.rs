#![cfg(unix)]

mod controls;
mod security;

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

use super::support::{Running, Sandbox, TestResult};

struct Dashboard {
    child: Running,
    host: String,
    token: String,
    discovery: PathBuf,
}

impl Dashboard {
    fn start(sandbox: &Sandbox) -> TestResult<Self> {
        let mut command = sandbox.command();
        command.arg("ui");
        Self::from_command(command)
    }

    fn from_command(mut command: Command) -> TestResult<Self> {
        let child = command
            .args(["--port", "0", "--json-ready"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut child = Running(child);
        let stdout = child.0.stdout.as_mut().ok_or("dashboard stdout pipe")?;
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line)?;
        let ready: Value = serde_json::from_str(&line)?;
        let host = ready["url"]
            .as_str()
            .ok_or("dashboard URL")?
            .strip_prefix("http://")
            .ok_or("HTTP URL")?
            .to_owned();
        let discovery = PathBuf::from(ready["token_file"].as_str().ok_or("discovery file path")?);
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
        })
    }

    fn raw(&self, request: &str) -> TestResult<TcpStream> {
        let mut socket = TcpStream::connect(&self.host)?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.write_all(request.as_bytes())?;
        Ok(socket)
    }

    fn get(&self, path: &str) -> TestResult<Http> {
        self.get_with(path, &self.token)
    }

    fn get_with(&self, path: &str, token: &str) -> TestResult<Http> {
        self.complete(&format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\r\n",
            self.host, token
        ))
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

    fn post(&self, path: &str, key: u32, body: Value) -> TestResult<Http> {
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

    fn bootstrap(&self, capability: &str, origin: &str) -> TestResult<Http> {
        let body = json!({"capability":capability}).to_string();
        self.complete(&format!(
            "POST /bootstrap HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.host, body.len()
        ))
    }
}

fn browser_launch(sandbox: &Sandbox) -> TestResult<(Command, PathBuf)> {
    let script =
        "#!/bin/sh\nprintf '%s' \"$1\" > \"$HANDOFF.tmp\"\n/bin/mv \"$HANDOFF.tmp\" \"$HANDOFF\"\n";
    let open = sandbox.write("bin/open", script)?;
    let xdg = sandbox.write("bin/xdg-open", script)?;
    fs::set_permissions(open, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(xdg, fs::Permissions::from_mode(0o700))?;
    let handoff = sandbox.path().join("browser-url");
    let mut command = sandbox.command();
    command
        .args(["ui", "--open"])
        .env("PATH", sandbox.path().join("bin"))
        .env("HANDOFF", &handoff);
    Ok((command, handoff))
}

fn browser_url(path: &Path) -> TestResult<String> {
    (0..100)
        .find_map(|_| match fs::read_to_string(path) {
            Ok(url) => Some(Ok(url)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                thread::sleep(Duration::from_millis(10));
                None
            }
            Err(error) => Some(Err(error.into())),
        })
        .ok_or("browser launch timeout")?
}

struct Http {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Http {
    fn json(&self) -> TestResult<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

#[test]
fn loopback_discovery_is_private_and_removed_on_graceful_exit() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut dashboard = Dashboard::start(&sandbox)?;
    let mode = fs::metadata(&dashboard.discovery)?.permissions().mode();

    // Act
    let exit = dashboard.child.stop()?;
    let removed = !dashboard.discovery.exists();

    // Assert
    assert_eq!(mode & 0o777, 0o600);
    assert!(exit.success());
    assert!(removed);
    assert!(dashboard.host.starts_with("127.0.0.1:"));
    Ok(())
}

#[test]
fn browser_bootstrap_requires_the_exact_origin_and_is_consumed_once() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let (command, handoff) = browser_launch(&sandbox)?;
    let dashboard = Dashboard::from_command(command)?;
    let browser_url = browser_url(&handoff)?;
    let (url, capability) = browser_url
        .split_once("/#bootstrap=")
        .ok_or("fragment handoff")?;

    // Act
    let wrong_origin = dashboard.bootstrap(capability, "http://localhost")?;
    let exchange = dashboard.bootstrap(capability, url)?;
    let browser = exchange.json()?;
    let bearer = browser["token"].as_str().ok_or("browser bearer")?;
    let health = dashboard.get_with("/api/v1/health", bearer)?;
    let replay = dashboard.bootstrap(capability, url)?;

    // Assert
    assert_eq!(url, format!("http://{}", dashboard.host));
    assert_eq!(wrong_origin.status, 403);
    assert_eq!(exchange.status, 200);
    assert!(bearer != dashboard.token);
    assert_eq!(health.status, 200);
    assert_eq!(replay.status, 401);
    Ok(())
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
    let index = sandbox.run(&["index", "refresh"])?;
    let dashboard = Dashboard::start(&sandbox)?;
    let request = format!(
        "GET /api/v1/events/stream HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nLast-Event-ID: 0\r\n\r\n",
        dashboard.host, dashboard.token
    );

    // Act
    let event = first_durable_id(BufReader::new(dashboard.raw(&request)?))?;
    let resync = dashboard.get("/api/v1/events/stream")?;
    let resync = String::from_utf8(resync.body)?;

    // Assert
    assert!(index.status.success());
    assert_eq!(event.as_deref(), Some("id: 1"));
    assert!(resync.starts_with("event: resync_required\n"));
    Ok(())
}

fn first_durable_id(reader: impl BufRead) -> TestResult<Option<String>> {
    for line in reader.lines() {
        let line = line?;
        if line.starts_with("id: ") {
            return Ok(Some(line));
        }
    }
    Ok(None)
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
