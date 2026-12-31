use std::{io::ErrorKind, net::TcpListener};

use skill_issue_adapters::{clock::SystemClock, systemone::SystemOneClient};
use skill_issue_application::ports::{
    ChoiceGroupRequest, ClockPort, DoctorProbeRequest, ProbeMode, ScorerChunkResult,
    ScorerWireOutcome, SystemOneScorerPort,
};
use skill_issue_domain::governor::CachedObservation;

use super::{CHOICE, TestResult, accept, exchange, joined, read_request, reply, request, server};

fn choice(noul: super::NoulChunkRequest) -> ChoiceGroupRequest {
    ChoiceGroupRequest {
        endpoint: noul.endpoint,
        state: noul.state,
        group_id: 4,
        candidates: noul.candidates,
        wire_body: noul.wire_body,
        deadline_ms: noul.deadline_ms,
        permit: noul.permit,
        fence: noul.fence,
        allow_auth: noul.allow_auth,
    }
}

#[test]
fn choice_probabilities_object_parses_winning_label_and_sentinel() -> TestResult {
    // Arrange
    let body = br#"{"answers":{"skills":{"type":"choice","choice":"s0","probabilities":{"s0":1,"__none__":0},"confidence":1}}}"#;
    let (req, worker) = exchange(200, "", body)?;
    // Act
    let wire = SystemOneClient.score_choice_group(&choice(req));
    joined(worker)?;
    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 0,
                score_bps: 10_000,
                group_id: 4,
                none_bps: Some(0),
            }],
        })
    );
    Ok(())
}

#[test]
fn choice_without_a_sentinel_is_a_parse_error() -> TestResult {
    // Arrange
    let body = br#"{"answers":{"skills":{"type":"choice","choice":{"s0":0.9}}}}"#;
    let (req, worker) = exchange(200, "", body)?;
    // Act
    let wire = SystemOneClient.score_choice_group(&choice(req));
    joined(worker)?;
    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::ParseError("SystemOne choice sentinel is missing or invalid".into())
    );
    Ok(())
}

#[test]
fn choice_with_a_string_sentinel_is_a_parse_error() -> TestResult {
    // Arrange
    let body = br#"{"answers":{"skills":{"type":"choice","choice":{"s0":0.9,"__none__":"0.1"}}}}"#;
    let (req, worker) = exchange(200, "", body)?;
    // Act
    let wire = SystemOneClient.score_choice_group(&choice(req));
    joined(worker)?;
    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::ParseError("SystemOne choice sentinel is missing or invalid".into())
    );
    Ok(())
}

#[test]
fn upstream_error_takes_precedence_over_answers_in_a_success_status() -> TestResult {
    // Arrange
    let body = br#"{"error":{"code":"upstream"},"answers":{"s0":{"type":"noul","noul":0.9}}}"#;
    let (req, worker) = exchange(200, "", body)?;
    // Act
    let wire = SystemOneClient.score_noul_chunk(&req);
    joined(worker)?;
    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::ParseError("SystemOne returned an upstream error".into())
    );
    Ok(())
}

#[test]
fn one_mib_response_limit_rejects_an_oversized_document() -> TestResult {
    // Arrange
    let (addr, worker) = server(|listener| {
        let mut stream = accept(&listener)?;
        read_request(&mut stream)?;
        let mut bytes = super::NOUL.to_vec();
        bytes.resize(1024 * 1024 + 1, b' ');
        Ok(reply(&mut stream, 200, "", &bytes))
    })?;
    let req = request(&format!("http://{addr}"), 2)?;
    // Act
    let wire = SystemOneClient.score_noul_chunk(&req);
    let sent = joined(worker)?;
    // Assert
    assert!(
        sent.is_ok()
            || sent.is_err_and(|error| matches!(
                error.kind(),
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
            ))
    );
    assert_eq!(
        wire,
        ScorerWireOutcome::ParseError("SystemOne response exceeds 1 MiB".into())
    );
    Ok(())
}

#[test]
fn doctor_choice_probe_posts_the_synthetic_question_and_reads_the_sentinel() -> TestResult {
    // Arrange
    let (noul, worker) = exchange(200, "", CHOICE)?;
    let req = DoctorProbeRequest {
        endpoint: noul.endpoint,
        mode: ProbeMode::Choice,
        deadline_ms: noul.deadline_ms,
        permit: noul.permit,
        fence: noul.fence,
        allow_auth: true,
    };
    // Act
    let wire = SystemOneClient.probe_endpoint(&req);
    let sent = joined(worker)?;
    let json: serde_json::Value = serde_json::from_slice(&sent.body)?;
    // Assert
    assert_eq!(json["questions"]["skills"]["type"], "choice");
    assert!(json["questions"]["skills"]["criteria"]["__none__"].is_string());
    assert_eq!(
        wire,
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 0,
                score_bps: 6500,
                group_id: 0,
                none_bps: Some(3501),
            }],
        })
    );
    Ok(())
}

fn listener() -> TestResult<(TcpListener, super::NoulChunkRequest)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let req = request(&format!("http://{}", listener.local_addr()?), 1)?;
    Ok((listener, req))
}

#[test]
fn expired_deadline_returns_timeout_without_connecting() -> TestResult {
    // Arrange
    let (listener, mut req) = listener()?;
    req.deadline_ms = SystemClock.now_ms().saturating_sub(1);
    // Act
    let wire = SystemOneClient.score_noul_chunk(&req);
    let socket = listener.accept();
    // Assert
    assert_eq!(wire, ScorerWireOutcome::Timeout);
    assert!(socket.is_err_and(|error| error.kind() == ErrorKind::WouldBlock));
    Ok(())
}

#[test]
fn unconsumed_permit_is_denied_without_connecting() -> TestResult {
    // Arrange
    let (listener, mut req) = listener()?;
    req.permit.consumed = false;
    // Act
    let wire = SystemOneClient.score_noul_chunk(&req);
    let socket = listener.accept();
    // Assert
    assert!(matches!(wire, ScorerWireOutcome::TransportPolicyDenied(_)));
    assert!(socket.is_err_and(|error| error.kind() == ErrorKind::WouldBlock));
    Ok(())
}

#[test]
fn a_probe_requires_a_score_for_its_requested_handle() -> TestResult {
    // Arrange
    let (noul, worker) = exchange(200, "", br#"{"answers":{"s99":{"type":"noul","noul":1}}}"#)?;
    let req = DoctorProbeRequest {
        endpoint: noul.endpoint,
        mode: ProbeMode::Noul,
        deadline_ms: noul.deadline_ms,
        permit: noul.permit,
        fence: noul.fence,
        allow_auth: false,
    };
    // Act
    let wire = SystemOneClient.probe_endpoint(&req);
    joined(worker)?;
    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::ParseError("SystemOne probe did not return a usable score".into())
    );
    Ok(())
}

#[test]
fn noul_probe_accepts_its_score_without_a_choice_sentinel() -> TestResult {
    // Arrange
    let (noul, worker) = exchange(200, "", super::NOUL)?;
    let req = DoctorProbeRequest {
        endpoint: noul.endpoint,
        mode: ProbeMode::Noul,
        deadline_ms: noul.deadline_ms,
        permit: noul.permit,
        fence: noul.fence,
        allow_auth: false,
    };
    // Act
    let wire = SystemOneClient.probe_endpoint(&req);
    joined(worker)?;
    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 0,
                score_bps: 3501,
                group_id: 0,
                none_bps: None,
            }],
        })
    );
    Ok(())
}

#[test]
fn one_mib_response_limit_accepts_a_document_at_the_limit() -> TestResult {
    // Arrange
    let (addr, worker) = server(|listener| {
        let mut stream = accept(&listener)?;
        read_request(&mut stream)?;
        let mut bytes = super::NOUL.to_vec();
        bytes.resize(1_048_576, b' ');
        reply(&mut stream, 200, "", &bytes)?;
        Ok(())
    })?;
    let req = request(&format!("http://{addr}"), 2)?;
    // Act
    let wire = SystemOneClient.score_noul_chunk(&req);
    joined(worker)?;
    // Assert
    assert_eq!(
        wire,
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 0,
                score_bps: 3501,
                group_id: 0,
                none_bps: None,
            }],
        })
    );
    Ok(())
}
