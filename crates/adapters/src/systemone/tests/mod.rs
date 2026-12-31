use std::io;

use skill_issue_application::ports::SystemOneEndpointConfig;
use ureq::{Error, Proxy, Timeout, tls::RootCerts};

use super::{ScorerWireOutcome, SystemOneClient, allowed_transport, tls_proxy, transport_error};

#[test]
fn https_uses_tls_with_platform_trust_roots() {
    // Arrange
    let url = "https://scorer.example/v1/systemone";
    // Act
    let allowed = allowed_transport(url);
    let config = super::platform_tls();
    // Assert
    assert_eq!(allowed, Ok(true));
    assert!(matches!(config.root_certs(), RootCerts::PlatformVerifier));
}

#[test]
fn preflight_rejects_plaintext_dns_names() -> Result<(), skill_issue_application::ApplicationError>
{
    // Arrange
    let endpoint =
        SystemOneEndpointConfig::validate_new("http://localhost:80", "judge@1.2.3", None)?;
    // Act
    let allowed = SystemOneClient::check_transport(&endpoint);
    // Assert
    assert_eq!(
        allowed,
        Err(super::denied(
            "SystemOne cleartext transport requires a literal loopback address"
        ))
    );
    Ok(())
}

#[test]
fn tls_accepts_an_unauthenticated_proxy() -> Result<(), Error> {
    // Arrange
    let proxy = Proxy::new("http://proxy.example:8080")?;
    // Act
    let selected = tls_proxy(true, || Some(proxy));
    // Assert
    assert_eq!(selected.as_ref().map(Proxy::host), Some("proxy.example"));
    Ok(())
}

#[test]
fn tls_disables_a_proxy_with_username_only() -> Result<(), Error> {
    // Arrange
    let proxy = Proxy::builder(ureq::ProxyProtocol::Http)
        .host("proxy.example")
        .username("operator")
        .build()?;
    // Act
    let selected = tls_proxy(true, || Some(proxy));
    // Assert
    assert!(selected.is_none());
    Ok(())
}

#[test]
fn timeouts_keep_their_outcome_across_ureq_and_io() {
    // Arrange
    let errors = [
        Error::Timeout(Timeout::Global),
        Error::Io(io::ErrorKind::TimedOut.into()),
    ];
    // Act
    let outcomes = errors.map(transport_error);
    // Assert
    assert_eq!(
        outcomes,
        [ScorerWireOutcome::Timeout, ScorerWireOutcome::Timeout]
    );
}

#[test]
fn tls_errors_are_policy_denials() {
    // Arrange
    let errors = [
        Error::Io(io::ErrorKind::InvalidData.into()),
        Error::TlsRequired,
    ];
    // Act
    let outcomes = errors.map(transport_error);
    // Assert
    assert_eq!(
        outcomes,
        [
            super::denied("SystemOne TLS negotiation failed"),
            super::denied("SystemOne TLS verification failed"),
        ]
    );
}

#[test]
fn connection_refusal_is_a_transport_failure() {
    // Arrange
    let error = Error::Io(io::ErrorKind::ConnectionRefused.into());
    // Act
    let outcome = transport_error(error);
    // Assert
    assert_eq!(
        outcome,
        ScorerWireOutcome::Transport("SystemOne request failed before a usable response".into())
    );
}

#[test]
fn malformed_http_is_a_parse_failure() -> Result<(), &'static str> {
    // Arrange
    let error = ureq::http::Request::builder()
        .header("not a header", "value")
        .body(())
        .err()
        .ok_or("invalid header name accepted")?;
    // Act
    let outcome = transport_error(Error::Http(error));
    // Assert
    assert_eq!(
        outcome,
        ScorerWireOutcome::ParseError("SystemOne returned invalid HTTP framing".into())
    );
    Ok(())
}
