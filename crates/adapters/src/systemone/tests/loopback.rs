use std::net::{SocketAddr, TcpListener};

use ureq::{
    Timeout,
    http::Uri,
    unversioned::transport::time::{Duration as Budget, Instant},
};

use super::*;

fn expired() -> NextTimeout {
    NextTimeout {
        after: Budget::Exact(Duration::ZERO),
        ..NextTimeout::default()
    }
}

#[test]
fn expired_socket_budget_returns_timeout_before_io() {
    // Arrange
    let timeout = expired();
    // Act
    let duration = timeout_duration(timeout);
    // Assert
    assert!(matches!(duration, Err(Error::Timeout(Timeout::Global))));
}

#[test]
fn socket_timeouts_preserve_the_read_budget() {
    // Arrange
    let timeout = NextTimeout {
        reason: Timeout::PerRead,
        ..NextTimeout::default()
    };
    let kinds = [io::ErrorKind::WouldBlock, io::ErrorKind::TimedOut];
    // Act
    let errors = kinds.map(|kind| wire_error(kind.into(), timeout));
    // Assert
    assert!(matches!(
        errors,
        [
            Error::Timeout(Timeout::PerRead),
            Error::Timeout(Timeout::PerRead)
        ]
    ));
}

fn connect(uri: &Uri, peer: SocketAddr) -> Result<Option<LoopbackTransport>, Error> {
    let resolver = DefaultResolver::default();
    use ureq::unversioned::resolver::Resolver;
    let mut addrs = resolver.empty();
    addrs.push(peer);
    LoopbackConnector.connect(
        &ConnectionDetails {
            uri,
            addrs,
            config: &Config::default(),
            request_level: false,
            resolver: &resolver,
            now: Instant::now(),
            timeout: expired(),
            current_time: Arc::new(Instant::now),
            run_connector: Arc::new(|_| Err(Error::ConnectionFailed)),
            register_shutdown: Arc::new(|_| Ok(())),
        },
        None,
    )
}

#[test]
fn cleartext_requires_both_the_uri_and_the_peer_to_be_loopback()
-> Result<(), ureq::http::uri::InvalidUri> {
    // Arrange
    let named: Uri = "http://localhost:80".parse()?;
    let literal: Uri = "http://127.0.0.1:80".parse()?;
    let local = SocketAddr::from(([127, 0, 0, 1], 80));
    let remote = SocketAddr::from(([192, 0, 2, 1], 80));
    // Act
    let outcomes = [connect(&named, local), connect(&literal, remote)];
    // Assert
    assert!(outcomes.iter().all(|outcome| matches!(
        outcome,
        Err(Error::Tls(
            "The cleartext endpoint must be a literal loopback address"
        ))
    )));
    Ok(())
}

#[test]
fn loopback_connections_are_never_reused() -> io::Result<()> {
    // Arrange
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut transport = LoopbackTransport {
        stream: Arc::new(TcpStream::connect(listener.local_addr()?)?),
        buffers: LazyBuffers::new(64, 64),
    };
    // Act
    let reusable = transport.is_open();
    // Assert
    assert!(!reusable);
    Ok(())
}
