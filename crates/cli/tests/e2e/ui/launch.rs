use std::{
    fs,
    io::{BufRead, Read},
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    thread,
    time::Duration,
};

use serde_json::{Value, json};

use super::{Dashboard, Http, Sandbox, TestResult, spawn_dashboard};

pub(super) fn available_port() -> TestResult<String> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port()
        .to_string())
}

pub(super) fn interactive(
    sandbox: &Sandbox,
    mut command: Command,
) -> TestResult<(Dashboard, String, String)> {
    command.args(["--port", &available_port()?]);
    let (child, mut stdout) = spawn_dashboard(command)?;
    let mut lines = stdout.by_ref().lines();
    let url = lines.next().ok_or("Interactive dashboard URL")??;
    let handoff = lines.next().ok_or("Interactive handoff URL")??;
    let capability = lines.next().ok_or("Interactive bootstrap capability")??;
    let handoff = handoff
        .strip_prefix("Browser handoff URL: ")
        .ok_or("Handoff URL label")?
        .into();
    let capability = capability
        .strip_prefix("Bootstrap capability: ")
        .ok_or("Capability label")?
        .into();
    let path = sandbox.path().join("cache/skill-issue/ui-session.json");
    let dashboard = Dashboard::from_discovery(child, stdout, &url, path)?;
    Ok((dashboard, handoff, capability))
}

impl Dashboard {
    pub(super) fn bootstrap(&self, capability: &str, origin: &str) -> TestResult<Http> {
        self.bootstrap_json(json!({"capability":capability}), origin)
    }

    pub(super) fn bootstrap_json(&self, body: Value, origin: &str) -> TestResult<Http> {
        let body = body.to_string();
        self.complete(&format!(
            "POST /bootstrap HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.host, body.len()
        ))
    }
}

#[test]
fn browser_open_failure_only_advertises_the_handoff_url_in_interactive_mode() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut interactive_command = sandbox.command();
    interactive_command
        .args(["ui", "--open"])
        .env("PATH", sandbox.path());
    let mut json_command = sandbox.command();
    json_command
        .args(["ui", "--open", "--port", &available_port()?, "--json-ready"])
        .env("PATH", sandbox.path());

    // Act
    let (mut interactive_dashboard, _, _) = interactive(&sandbox, interactive_command)?;
    let interactive_stderr = stop_and_read_stderr(&mut interactive_dashboard)?;
    let mut json_dashboard = Dashboard::ready(json_command)?;
    let json_stderr = stop_and_read_stderr(&mut json_dashboard)?;
    let extra_stdout = json_dashboard.extra_output()?;

    // Assert
    assert_eq!(
        interactive_stderr,
        "skill-issue: could not open browser; use the printed handoff URL\n"
    );
    assert_eq!(json_stderr, "skill-issue: could not open browser\n");
    assert_eq!(extra_stdout, "");
    Ok(())
}

fn stop_and_read_stderr(dashboard: &mut Dashboard) -> TestResult<String> {
    // Wait for the HTTP loop so shutdown cannot interrupt browser-launch diagnostics.
    dashboard.get_unsigned("/")?;
    let status = dashboard.child.stop()?;
    if !status.success() {
        return Err("Dashboard did not shut down cleanly".into());
    }
    let mut output = String::new();
    dashboard
        .child
        .0
        .stderr
        .take()
        .ok_or("Dashboard stderr pipe")?
        .read_to_string(&mut output)?;
    Ok(output)
}

#[test]
fn fixed_port_t3_shell_accepts_a_manual_one_use_handoff() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let index = sandbox.run(&["index", "refresh"])?;
    let mut command = sandbox.command();
    command.arg("ui");
    let (mut dashboard, handoff, capability) = interactive(&sandbox, command)?;
    let origin = format!("http://{}", dashboard.host);

    // Act
    let shell = dashboard.get_with("/", "")?;
    let unsigned = dashboard.get_with("/api/v1/snapshot", "")?;
    let denied = dashboard.bootstrap("invalid", &origin)?;
    let exchange = dashboard.bootstrap(&capability, &origin)?;
    let browser = exchange.json()?;
    let bearer = browser["token"].as_str().ok_or("Browser bearer")?;
    let snapshot = dashboard.get_with("/api/v1/snapshot", bearer)?;
    let health = dashboard.get_with("/api/v1/health", bearer)?;
    let replay = dashboard.bootstrap(&capability, &origin)?;
    let mode = fs::metadata(&dashboard.discovery)?.permissions().mode();
    let exit = dashboard.child.stop()?;

    // Assert
    assert!(index.status.success());
    assert_eq!(capability.len(), 43);
    assert_eq!(handoff, format!("{origin}/#bootstrap={capability}"));
    assert_eq!(shell.status, 200);
    assert!(!String::from_utf8(shell.body)?.contains("pdf-extract"));
    assert_eq!(unsigned.status, 401);
    assert_eq!(denied.status, 401);
    assert_eq!(denied.json()?.get("token"), None);
    assert_eq!(exchange.status, 200);
    assert_ne!(bearer, dashboard.token);
    assert_eq!(snapshot.json()?["library"][0]["skill_id"], "pdf-extract");
    assert_eq!(health.json()?["wal_and_fts_ok"], true);
    assert_eq!(replay.status, 401);
    assert_eq!(replay.json()?.get("token"), None);
    assert_eq!(mode & 0o777, 0o600);
    assert!(exit.success());
    assert!(!dashboard.discovery.exists());
    Ok(())
}

fn browser_launcher(sandbox: &Sandbox) -> TestResult<Command> {
    let script =
        "#!/bin/sh\nprintf '%s' \"$1\" > \"$HANDOFF.tmp\"\n/bin/mv \"$HANDOFF.tmp\" \"$HANDOFF\"\n";
    let open = sandbox.write("bin/open", script)?;
    let xdg = sandbox.write("bin/xdg-open", script)?;
    fs::set_permissions(open, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(xdg, fs::Permissions::from_mode(0o700))?;
    let mut command = sandbox.command();
    command
        .args(["ui", "--open"])
        .env("PATH", sandbox.path().join("bin"))
        .env("HANDOFF", sandbox.path().join("browser-url"));
    Ok(command)
}

fn opened_url(path: &Path) -> TestResult<String> {
    (0..100)
        .find_map(|_| match fs::read_to_string(path) {
            Ok(url) => Some(Ok(url)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                thread::sleep(Duration::from_millis(10));
                None
            }
            Err(error) => Some(Err(error.into())),
        })
        .ok_or("Browser launch timeout")?
}

#[test]
fn browser_open_launch_receives_the_printed_fragment_handoff() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let command = browser_launcher(&sandbox)?;

    // Act
    let (_dashboard, handoff, _) = interactive(&sandbox, command)?;
    let browser = opened_url(&sandbox.path().join("browser-url"))?;

    // Assert
    assert_eq!(browser, handoff);
    Ok(())
}

#[test]
fn multi_root_children_share_wal_and_remove_only_their_own_discovery() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let cache = sandbox.path().join("cache/skill-issue/ui-sessions");
    let stale = sandbox.write(
        &format!(
            "cache/skill-issue/ui-sessions/ui-session-{}-{}.json",
            u32::MAX,
            "x".repeat(43)
        ),
        "{}",
    )?;
    let other = sandbox.path().join("other-worktree");
    fs::create_dir(&other)?;
    let mut first = sandbox.command();
    first.arg("ui");
    let mut second = sandbox.command();
    second.arg("ui").current_dir(other);

    // Act
    let first = Dashboard::spawn_ephemeral(first)?;
    let second = Dashboard::spawn_ephemeral(second)?;
    let mut first = Dashboard::read_ready(first)?;
    let mut second = Dashboard::read_ready(second)?;
    let index = sandbox.run(&["index", "refresh"])?;
    let health = "/api/v1/health";
    let first_health = first.get(health)?.json()?;
    let second_health = second.get(health)?.json()?;
    let crossed = first.get_with(health, &second.token)?;
    let first_mode = fs::metadata(&first.discovery)?.permissions().mode() & 0o777;
    let second_mode = fs::metadata(&second.discovery)?.permissions().mode() & 0o777;
    let stopped = first.child.stop()?;
    let remaining = second.get(health)?.json()?;
    let first_removed = !first.discovery.exists();
    let second_live = second.discovery.exists();
    let second_exit = second.child.stop()?;
    let output = [first.extra_output()?, second.extra_output()?];

    // Assert
    assert!(index.status.success());
    assert!(!stale.exists());
    assert_eq!([first_mode, second_mode], [0o600, 0o600]);
    assert_eq!(
        [first.discovery.parent(), second.discovery.parent()],
        [Some(cache.as_path()); 2]
    );
    assert_ne!(first.discovery, second.discovery);
    assert_ne!(first.host, second.host);
    assert_eq!(crossed.status, 401);
    assert_eq!(first_health["wal_and_fts_ok"], true);
    assert_eq!(second_health["wal_and_fts_ok"], true);
    assert_eq!(first_health["catalog_revision"], 1);
    assert_eq!(second_health["catalog_revision"], 1);
    assert_eq!(remaining["catalog_revision"], 1);
    assert!(stopped.success() && second_exit.success());
    assert!(first_removed && second_live);
    assert!(!second.discovery.exists());
    assert_eq!(output, ["", ""]);
    Ok(())
}
