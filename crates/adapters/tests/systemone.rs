#[path = "systemone/boundaries.rs"]
mod boundaries;
#[path = "systemone/debounce.rs"]
mod debounce;
mod support;

use std::collections::VecDeque;

use skill_issue_adapters::{clock::SystemClock, systemone::SystemOneClient};
use skill_issue_application::ports::{
    BreakerFence, ChoiceGroupRequest, ClockPort, NoulChunkRequest, ScoredCandidateItem,
    ScorerChunkResult, ScorerPhaseDriver, ScorerPost, ScorerWireOutcome, SystemOneEndpointConfig,
    SystemOneScorerPort,
};
use skill_issue_domain::{
    breaker::BreakerState,
    governor::{CachedObservation, CommittedPermit, OperationScope},
};
use support::{TestResult, accept, joined, read_request, reply, server};

const NOUL: &[u8] =
    br#"{"answers":{"s0":{"type":"noul","noul":0.35005},"s99":{"type":"noul","noul":1}}}"#;
const CHOICE: &[u8] =
    br#"{"answers":{"skills":{"type":"choice","choice":{"s0":0.64995,"__none__":0.35005}}}}"#;

fn request(url: &str, id: u64) -> TestResult<NoulChunkRequest> {
    let candidate = ScoredCandidateItem {
        handle: 0,
        scope_root_id: "global".into(),
        skill_id: "skill".into(),
        name: "Skill".into(),
        description: "An approved description".into(),
        fingerprint: "fingerprint".into(),
    };
    Ok(NoulChunkRequest {
        endpoint: SystemOneEndpointConfig::validate_new(url, "judge@1.2.3", Some("test-secret"))?,
        state: "CURRENT REQUEST:\nRun test".into(),
        candidates: vec![candidate],
        wire_body: "{}".into(),
        deadline_ms: SystemClock.now_ms() + 5_000,
        permit: CommittedPermit {
            id,
            scope: OperationScope::UnboundSearch {
                operation_id: "test".into(),
            },
            charged_ms: SystemClock.now_ms(),
            consumed: true,
        },
        fence: BreakerFence::capture(&BreakerState::closed()),
        allow_auth: true,
    })
}

fn exchange(
    code: u16,
    headers: &'static str,
    body: &'static [u8],
) -> TestResult<(
    NoulChunkRequest,
    std::thread::JoinHandle<TestResult<support::Request>>,
)> {
    let (addr, worker) = server(move |listener| {
        let mut stream = accept(&listener)?;
        let request = read_request(&mut stream)?;
        reply(&mut stream, code, headers, body)?;
        Ok(request)
    })?;
    Ok((request(&format!("http://{addr}"), 1)?, worker))
}

#[test]
fn noul_preserves_decimal_rounding_and_only_requested_handles() -> TestResult {
    // Arrange
    let (request, worker) = exchange(200, "", NOUL)?;
    // Act
    let result = SystemOneClient.score_noul_chunk(&request);
    let sent = joined(worker)?;
    // Assert
    assert_eq!(sent.body, b"{}");
    assert_eq!(
        result,
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 0,
                group_id: 0,
                score_bps: 3501,
                none_bps: None
            },]
        })
    );
    Ok(())
}

#[test]
fn cleartext_loopback_omits_the_auth_header() -> TestResult {
    // Arrange
    let (request, worker) = exchange(200, "", NOUL)?;
    // Act
    SystemOneClient.score_noul_chunk(&request);
    let sent = joined(worker)?;
    // Assert
    assert!(!sent.head.to_ascii_lowercase().contains("authorization:"));
    Ok(())
}

#[test]
fn choice_keeps_the_sentinel_with_its_group() -> TestResult {
    // Arrange
    let (noul, worker) = exchange(200, "", CHOICE)?;
    let request = ChoiceGroupRequest {
        endpoint: noul.endpoint,
        state: noul.state,
        group_id: 4,
        candidates: noul.candidates,
        wire_body: noul.wire_body,
        deadline_ms: noul.deadline_ms,
        permit: noul.permit,
        fence: noul.fence,
        allow_auth: noul.allow_auth,
    };
    // Act
    let result = SystemOneClient.score_choice_group(&request);
    joined(worker)?;
    // Assert
    assert_eq!(
        result,
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 0,
                group_id: 4,
                score_bps: 6500,
                none_bps: Some(3501)
            },]
        })
    );
    Ok(())
}

fn response(code: u16, headers: &'static str) -> TestResult<ScorerWireOutcome> {
    let (request, worker) = exchange(code, headers, b"")?;
    let result = SystemOneClient.score_noul_chunk(&request);
    joined(worker)?;
    Ok(result)
}

#[test]
fn unauthorized_maps_to_auth_error() -> TestResult {
    // Arrange
    let status = 401;
    // Act
    let result = response(status, "")?;
    // Assert
    assert!(matches!(
        result,
        ScorerWireOutcome::AuthError { status: 401, .. }
    ));
    Ok(())
}

#[test]
fn rate_limiting_preserves_retry_after() -> TestResult {
    // Arrange
    let headers = "Retry-After: 71\r\n";
    // Act
    let result = response(429, headers)?;
    // Assert
    assert_eq!(
        result,
        ScorerWireOutcome::Http429 {
            retry_after_raw: Some("71".into())
        }
    );
    Ok(())
}

#[test]
fn not_found_maps_to_unsupported() -> TestResult {
    // Arrange
    let status = 404;
    // Act
    let result = response(status, "")?;
    // Assert
    assert!(matches!(
        result,
        ScorerWireOutcome::Unsupported { status: 404, .. }
    ));
    Ok(())
}

#[test]
fn redirect_is_denied_before_following_location() -> TestResult {
    // Arrange
    let location = "Location: http://127.0.0.1:1/second\r\n";
    // Act
    let result = response(302, location)?;
    // Assert
    assert!(matches!(
        result,
        ScorerWireOutcome::TransportPolicyDenied(_)
    ));
    Ok(())
}

#[test]
fn unavailable_maps_to_transient_failure() -> TestResult {
    // Arrange
    let status = 503;
    // Act
    let result = response(status, "")?;
    // Assert
    assert!(matches!(
        result,
        ScorerWireOutcome::Http5xx { status: 503, .. }
    ));
    Ok(())
}

#[test]
fn plaintext_hostnames_are_denied_even_when_local() -> TestResult {
    // Arrange
    let req = request("http://localhost:1", 1)?;
    // Act
    let result = SystemOneClient.score_noul_chunk(&req);
    // Assert
    assert!(matches!(
        result,
        ScorerWireOutcome::TransportPolicyDenied(_)
    ));
    Ok(())
}

struct Phase {
    pending: VecDeque<ScorerPost>,
    in_flight: usize,
    peak: usize,
    observed: Vec<(u64, ScorerWireOutcome)>,
}

impl ScorerPhaseDriver for Phase {
    fn next_post(&mut self) -> Option<ScorerPost> {
        let post = self.pending.pop_front()?;
        self.in_flight += 1;
        self.peak = self.peak.max(self.in_flight);
        Some(post)
    }

    fn observe(&mut self, id: u64, result: ScorerWireOutcome) {
        self.in_flight -= 1;
        self.observed.push((id, result));
    }
}

#[test]
fn phase_uses_two_live_sockets_and_observes_before_replacing_a_slot() -> TestResult {
    // Arrange
    let (addr, worker) = server(|listener| {
        let mut first = accept(&listener)?;
        let mut second = accept(&listener)?;
        read_request(&mut first)?;
        read_request(&mut second)?;
        reply(&mut second, 200, "", NOUL)?;
        reply(&mut first, 200, "", NOUL)?;
        let mut third = accept(&listener)?;
        read_request(&mut third)?;
        reply(&mut third, 200, "", NOUL)?;
        Ok(())
    })?;
    let url = format!("http://{addr}");
    let mut phase = Phase {
        pending: VecDeque::from([
            ScorerPost::Noul(request(&url, 1)?),
            ScorerPost::Noul(request(&url, 2)?),
            ScorerPost::Noul(request(&url, 3)?),
        ]),
        in_flight: 0,
        peak: 0,
        observed: Vec::new(),
    };
    // Act
    SystemOneClient.drive_phase(&mut phase, 2);
    joined(worker)?;
    let ids: Vec<_> = phase.observed.iter().map(|(id, _)| *id).collect();
    // Assert
    assert_eq!(phase.peak, 2);
    assert_eq!(ids, [1, 2, 3]);
    assert!(
        phase
            .observed
            .iter()
            .all(|(_, outcome)| matches!(outcome, ScorerWireOutcome::Scores(_)))
    );
    Ok(())
}
