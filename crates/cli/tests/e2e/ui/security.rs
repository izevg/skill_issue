use serde_json::{Value, json};

use super::{Dashboard, Http, Sandbox, TestResult, launch::interactive};

#[test]
fn browser_preconnect_can_send_the_shell_request_after_connecting() -> TestResult {
    use std::{
        io::{BufRead, BufReader, ErrorKind, Write},
        net::TcpStream,
        time::Duration,
    };

    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;
    let mut socket = TcpStream::connect(&dashboard.host)?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;

    // Act
    let early = socket.peek(&mut [0]).map_err(|error| error.kind());
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    write!(socket, "GET / HTTP/1.1\r\nHost: {}\r\n\r\n", dashboard.host)?;
    let mut status = String::new();
    BufReader::new(socket).read_line(&mut status)?;

    // Assert
    assert!(matches!(
        early,
        Err(ErrorKind::WouldBlock | ErrorKind::TimedOut)
    ));
    assert_eq!(status, "HTTP/1.1 200 Response\r\n");
    Ok(())
}

#[test]
fn dashboard_rejects_duplicate_authority_headers_and_ignores_cookie_auth() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;
    let host = &dashboard.host;
    let token = &dashboard.token;

    // Act
    let duplicate_host = dashboard.complete(&format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: {host}\r\nhost: {host}\r\nAuthorization: Bearer {token}\r\n\r\n"
    ))?;
    let duplicate_origin = dashboard.complete(&format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\norigin: http://{host}\r\nAuthorization: Bearer {token}\r\n\r\n"
    ))?;
    let cookie = dashboard.complete(&format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: {host}\r\nCookie: token={token}\r\n\r\n"
    ))?;
    let bearer_with_cookie = dashboard.complete(&format!(
        "GET /api/v1/health HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nCookie: token=ignored\r\n\r\n"
    ))?;
    let shell = dashboard.get("/")?;
    let health = dashboard.get("/api/v1/health")?;

    // Assert
    assert_eq!(duplicate_host.status, 400);
    assert_eq!(duplicate_origin.status, 400);
    assert_eq!(cookie.status, 401);
    assert_eq!(bearer_with_cookie.status, 200);
    for_protected_headers([&shell, &health, &cookie])?;
    Ok(())
}

fn for_protected_headers<const N: usize>(responses: [&super::Http; N]) -> TestResult {
    // Arrange
    let expected_csp = [
        "default-src 'none'",
        "script-src 'self'",
        "style-src 'self'",
        "img-src 'self'",
        "connect-src 'self'",
        "frame-ancestors 'none'",
        "base-uri 'none'",
        "form-action 'none'",
    ];

    // Act
    let protected = responses.iter().map(|reply| &reply.headers).all(|headers| {
        headers
            .get("referrer-policy")
            .is_some_and(|value| value == "no-referrer")
            && headers
                .get("cache-control")
                .is_some_and(|value| value == "no-store")
            && headers
                .get("content-security-policy")
                .is_some_and(|value| value.split("; ").eq(expected_csp))
            && headers
                .keys()
                .all(|key| !key.starts_with("access-control-"))
    });

    // Assert
    protected
        .then_some(())
        .ok_or_else(|| "Missing security header or unexpected CORS header".into())
}

#[test]
fn public_dashboard_assets_have_the_expected_media_types_and_security_headers() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let shell = dashboard.get_unsigned("/")?;
    let app = dashboard.get_unsigned("/app.js")?;
    let views = dashboard.get_unsigned("/dashboard.js")?;
    let css = dashboard.get_unsigned("/app.css")?;
    let audit = dashboard.get_unsigned("/views/governance/audit.js")?;
    let facets = dashboard.get_unsigned("/views/governance/facets.js")?;
    let keywords = dashboard.get_unsigned("/views/repair/keywords.js")?;
    let format = dashboard.get_unsigned("/views/metrics/format.js")?;
    let ring = dashboard.get_unsigned("/views/metrics/ring.js")?;
    let visuals = dashboard.get_unsigned("/views/metrics/visuals.css")?;
    let assets = [
        &shell, &app, &views, &css, &audit, &facets, &keywords, &format, &ring, &visuals,
    ];
    let media = assets.map(|response| response.headers.get("content-type").map(String::as_str));
    let html = std::str::from_utf8(&shell.body)?;

    // Assert
    assert_eq!(assets.map(|response| response.status), [200; 10]);
    assert_eq!(
        media,
        [
            Some("text/html; charset=utf-8"),
            Some("text/javascript; charset=utf-8"),
            Some("text/javascript; charset=utf-8"),
            Some("text/css; charset=utf-8"),
            Some("text/javascript; charset=utf-8"),
            Some("text/javascript; charset=utf-8"),
            Some("text/javascript; charset=utf-8"),
            Some("text/javascript; charset=utf-8"),
            Some("text/javascript; charset=utf-8"),
            Some("text/css; charset=utf-8"),
        ]
    );
    assert!(html.contains("<form id=\"handoff\""));
    for_protected_headers(assets)?;
    Ok(())
}

#[test]
fn t3_setup_snippet_requires_a_bearer_and_matches_the_dashboard_action() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;
    let path = "/api/v1/setup/t3";

    // Act
    let unsigned = dashboard.get_unsigned(path)?;
    let authenticated = dashboard.get(path)?;
    let document = authenticated.json()?;
    let snippet: Value = serde_json::from_str(document["snippet"].as_str().ok_or("T3 snippet")?)?;

    // Assert
    assert_eq!(unsigned.status, 401);
    assert_eq!(unsigned.json()?.get("snippet"), None);
    assert_eq!(authenticated.status, 200);
    assert_eq!(
        snippet,
        json!({"scripts":[{
            "name":"Skill Issue Dashboard","command":"skill-issue ui --port 43217","icon":"lint",
            "stopOnSettle":true,"previewUrl":"http://127.0.0.1:43217","autoOpenPreview":true
        }]})
    );
    Ok(())
}

#[test]
#[cfg(debug_assertions)]
fn bootstrap_rejects_expired_capability_without_issuing_a_bearer() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command();
    command
        .arg("ui")
        .env("SKILL_ISSUE_UI_TEST_BOOTSTRAP_TTL_MS", "0");
    let (dashboard, _, capability) = interactive(&sandbox, command)?;
    let origin = format!("http://{}", dashboard.host);

    // Act
    let response = dashboard.bootstrap(&capability, &origin)?;

    // Assert
    assert_bootstrap_denied(&response, 401, "UNAUTHORIZED")?;
    Ok(())
}

#[test]
fn bootstrap_rejects_missing_and_empty_capabilities_without_a_bearer() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command();
    command.arg("ui");
    let (dashboard, _, _) = interactive(&sandbox, command)?;
    let origin = format!("http://{}", dashboard.host);

    // Act
    let missing = dashboard.bootstrap_json(json!({}), &origin)?;
    let empty = dashboard.bootstrap("", &origin)?;

    // Assert
    assert_bootstrap_denied(&missing, 400, "INVALID_ARGS")?;
    assert_bootstrap_denied(&empty, 401, "UNAUTHORIZED")?;
    Ok(())
}

#[test]
fn bootstrap_rejects_capabilities_in_json_ready_mode_without_browser_open() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;
    let origin = format!("http://{}", dashboard.host);

    // Act
    let response = dashboard.bootstrap(&dashboard.token, &origin)?;

    // Assert
    assert_bootstrap_denied(&response, 401, "UNAUTHORIZED")?;
    Ok(())
}

fn assert_bootstrap_denied(response: &Http, status: u16, code: &str) -> TestResult {
    let document = response.json()?;
    assert_eq!(response.status, status);
    assert_eq!(document["error"]["code"], code);
    assert!(
        document.get("token").is_none(),
        "Rejected bootstrap returned a bearer"
    );
    Ok(())
}

#[test]
fn bootstrap_requires_origin_and_preserves_an_unconsumed_handoff() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command();
    command.arg("ui");
    let (dashboard, _, capability) = interactive(&sandbox, command)?;
    let origin = format!("http://{}", dashboard.host);
    let body = serde_json::json!({"capability":capability}).to_string();
    let length = body.len();
    let host = &dashboard.host;

    // Act
    let missing_origin = dashboard.complete(&format!(
        "POST /bootstrap HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
    ))?;
    let wrong_origin = dashboard.bootstrap(&capability, "http://localhost")?;
    let correct_origin = dashboard.bootstrap(&capability, &origin)?;

    // Assert
    assert_eq!(missing_origin.status, 403);
    assert_eq!(missing_origin.json()?["error"]["code"], "INVALID_ORIGIN");
    assert_eq!(wrong_origin.status, 403);
    assert_eq!(correct_origin.status, 200);
    Ok(())
}

#[test]
fn ipc_handoff_mints_browser_capability_and_ui_lookup_scores_offline() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.run(&["index", "refresh"])?;
    let mut command = sandbox.command();
    command.arg("ui");
    let (dashboard, _, capability) = interactive(&sandbox, command)?;
    let origin = format!("http://{}", dashboard.host);
    let browser = dashboard.bootstrap(&capability, &origin)?.json()?["token"]
        .as_str()
        .ok_or("expected browser token")?
        .to_owned();

    // Act
    let ipc_handoff = dashboard.post("/api/v1/auth/browser-handoff", 1, serde_json::json!({}))?;
    let browser_denied = dashboard.complete(&format!(
        "POST /api/v1/auth/browser-handoff HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {browser}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}",
        dashboard.host
    ))?;
    let lookup = dashboard.post(
        "/api/v1/skills/lookup",
        2,
        serde_json::json!({"query": "PDF tables", "offline": true, "limit": 5}),
    )?;

    // Assert
    let handoff_json = ipc_handoff.json()?;
    let lookup_json = lookup.json()?;
    assert_eq!(ipc_handoff.status, 200);
    assert!(
        handoff_json["url"]
            .as_str()
            .is_some_and(|url| url.starts_with(&format!("{origin}/#bootstrap=")))
    );
    assert_eq!(browser_denied.status, 403);
    assert_eq!(lookup.status, 200);
    assert_eq!(lookup_json["count"], 1);
    assert_eq!(lookup_json["results"][0]["skill_id"], "pdf-extract");
    Ok(())
}
