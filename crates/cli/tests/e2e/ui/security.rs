use super::{Dashboard, Sandbox, TestResult, launch::interactive};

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
    let expected_csp = "default-src 'none'";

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
                .is_some_and(|value| value.starts_with(expected_csp))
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
