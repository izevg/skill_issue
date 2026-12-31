use super::*;

fn credentials(instant: Instant) -> Credentials {
    Credentials {
        ipc: "ipc".into(),
        browser: "browser".into(),
        bootstrap: Mutex::new(Some(Bootstrap {
            value: "launch".into(),
            expires: instant,
        })),
    }
}

fn exchange_request(capability: &str) -> Result<Request, Failure> {
    let body = json!({"capability": capability}).to_string();
    let raw = format!(
        "POST /bootstrap HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    Request::read(raw.as_bytes())
}

#[test]
fn interactive_credentials_produce_the_initial_handoff() -> Result<(), Failure> {
    // Arrange
    let credentials = credentials(Instant::now());

    // Act
    let handoff = credentials
        .handoff("http://127.0.0.1:1234")?
        .map(|handoff| (handoff.url, handoff.capability));

    // Assert
    assert_eq!(
        handoff,
        Some((
            "http://127.0.0.1:1234/#bootstrap=launch".into(),
            "launch".into(),
        ))
    );
    Ok(())
}

#[test]
fn a_capability_is_expired_at_its_deadline() -> Result<(), Failure> {
    // Arrange
    let now = Instant::now();
    let credentials = credentials(now);
    let request = exchange_request("launch")?;

    // Act
    let reply = credentials.exchange_at(&request, || now);

    // Assert
    assert_eq!(reply.status, 401);
    Ok(())
}

#[test]
fn the_new_handoff_can_be_exchanged_immediately() -> Result<(), Failure> {
    // Arrange
    let credentials = credentials(Instant::now());
    let handoff = credentials.mint_handoff("http://127.0.0.1:1234")?;
    let request = exchange_request(&handoff.capability)?;

    // Act
    let reply = credentials.exchange(&request);

    // Assert
    assert_eq!(reply.status, 200);
    Ok(())
}

#[test]
fn a_bearer_matching_both_slots_is_authorized() {
    // Arrange
    let mut credentials = credentials(Instant::now());
    credentials.browser.clone_from(&credentials.ipc);

    // Act
    let allowed = credentials.authorizes(Some("Bearer ipc"));

    // Assert
    assert!(allowed);
}
