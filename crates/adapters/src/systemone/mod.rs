//! Blocking SystemOne transport adapter.

mod loopback;
mod phase;
mod reply;

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};

use skill_issue_application::{
    ports::{
        ChoiceGroupRequest, ClockPort, DoctorProbeRequest, NoulChunkRequest, ProbeMode,
        ScoredCandidateItem, ScorerPhaseDriver, ScorerWireOutcome, SystemOneEndpointConfig,
        SystemOneScorerPort, TransportDenial,
    },
    scoring::key_builder::{encode_choice_wire_body, encode_noul_wire_body},
};
use skill_issue_domain::governor::CommittedPermit;
use ureq::{
    Agent,
    http::{Response, Uri},
    tls::{RootCerts, TlsConfig},
};

use crate::clock::SystemClock;

const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

/// Sends exactly one preflight-authorized wire body for each consumed permit.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemOneClient;

impl SystemOneClient {
    /// Checks the static transport policy before a caller claims a lease or spends a permit.
    pub fn check_transport(endpoint: &SystemOneEndpointConfig) -> Result<(), ScorerWireOutcome> {
        allowed_transport(&endpoint.request_url()).map(|_| ())
    }
}

struct WireRequest<'a> {
    endpoint: &'a SystemOneEndpointConfig,
    permit: &'a CommittedPermit,
    body: &'a str,
    allow_auth: bool,
    deadline_ms: u64,
}

impl WireRequest<'_> {
    fn send(&self) -> Result<Vec<u8>, ScorerWireOutcome> {
        let url = self.endpoint.request_url();
        let tls = allowed_transport(&url)?;
        if !self.permit.consumed {
            return Err(denied("SystemOne requires a consumed POST permit"));
        }
        let remaining = self.deadline_ms.saturating_sub(SystemClock.now_ms());
        if remaining == 0 {
            return Err(ScorerWireOutcome::Timeout);
        }
        let config = Agent::config_builder()
            .https_only(tls)
            .tls_config(platform_tls())
            .proxy(tls_proxy(tls))
            .http_status_as_error(false)
            .max_idle_connections(0)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_millis(remaining)))
            .build();
        let agent = if tls {
            config.new_agent()
        } else {
            loopback::agent(config)
        };
        let mut request = agent.post(&url).header("Content-Type", "application/json");
        if tls
            && self.allow_auth
            && let Some(key) = self.endpoint.api_key()
        {
            request = request.header("Authorization", format!("Bearer {}", key.expose()));
        }
        let mut response = request
            .send(self.body.as_bytes())
            .map_err(transport_error)?;
        classify_status(&response)?;
        response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(transport_error)
    }
}

pub(crate) fn platform_tls() -> TlsConfig {
    TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build()
}

fn tls_proxy(tls: bool) -> Option<ureq::Proxy> {
    tls.then(ureq::Proxy::try_from_env)
        .flatten()
        .filter(|proxy| proxy.username().is_none() && proxy.password().is_none())
}

pub(crate) fn literal_loopback(host: &str) -> bool {
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    matches!(
        host.parse::<IpAddr>(),
        Ok(IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(Ipv6Addr::LOCALHOST))
    )
}

fn allowed_transport(url: &str) -> Result<bool, ScorerWireOutcome> {
    let uri = url
        .parse::<Uri>()
        .map_err(|_| denied("Invalid scorer URI"))?;
    match uri.scheme_str() {
        Some("https") => Ok(true),
        Some("http") if uri.host().is_some_and(literal_loopback) => Ok(false),
        _ => Err(denied(
            "SystemOne cleartext transport requires a literal loopback address",
        )),
    }
}

fn denied(detail: &str) -> ScorerWireOutcome {
    ScorerWireOutcome::TransportPolicyDenied(TransportDenial::BeforeSend(detail.into()))
}

fn transport_error(error: ureq::Error) -> ScorerWireOutcome {
    match error {
        ureq::Error::Timeout(_) => ScorerWireOutcome::Timeout,
        ureq::Error::Io(ref error) if error.kind() == std::io::ErrorKind::TimedOut => {
            ScorerWireOutcome::Timeout
        }
        ureq::Error::Io(ref error) if error.kind() == std::io::ErrorKind::InvalidData => {
            denied("SystemOne TLS negotiation failed")
        }
        ureq::Error::Rustls(_) | ureq::Error::Tls(_) | ureq::Error::TlsRequired => {
            denied("SystemOne TLS verification failed")
        }
        ureq::Error::BodyExceedsLimit(_) => {
            ScorerWireOutcome::ParseError("SystemOne response exceeds 1 MiB".into())
        }
        ureq::Error::Http(_) | ureq::Error::Protocol(_) => {
            ScorerWireOutcome::ParseError("SystemOne returned invalid HTTP framing".into())
        }
        _ => {
            ScorerWireOutcome::Transport("SystemOne request failed before a usable response".into())
        }
    }
}

fn classify_status(response: &Response<ureq::Body>) -> Result<(), ScorerWireOutcome> {
    let status = response.status().as_u16();
    let detail = || format!("SystemOne returned HTTP {status}");
    let outcome = match status {
        200 => return Ok(()),
        300..=399 => ScorerWireOutcome::TransportPolicyDenied(TransportDenial::Redirect(status)),
        401 | 403 => ScorerWireOutcome::AuthError {
            status,
            detail: detail(),
        },
        429 => ScorerWireOutcome::Http429 {
            retry_after_raw: response
                .headers()
                .get("retry-after")
                .map(|header| String::from_utf8_lossy(header.as_bytes()).into_owned()),
        },
        400 | 404 | 405 | 415 | 422 => ScorerWireOutcome::Unsupported {
            status,
            detail: detail(),
        },
        408 | 500 | 502 | 503 | 504 => ScorerWireOutcome::Http5xx {
            status,
            detail: detail(),
        },
        _ => ScorerWireOutcome::ParseError(detail()),
    };
    Err(outcome)
}

impl SystemOneScorerPort for SystemOneClient {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        let wire = WireRequest {
            endpoint: &req.endpoint,
            permit: &req.permit,
            body: &req.wire_body,
            allow_auth: req.allow_auth,
            deadline_ms: req.deadline_ms,
        };
        reply::decode(wire.send(), ProbeMode::Noul, 0, &req.candidates)
    }

    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        let wire = WireRequest {
            endpoint: &req.endpoint,
            permit: &req.permit,
            body: &req.wire_body,
            allow_auth: req.allow_auth,
            deadline_ms: req.deadline_ms,
        };
        reply::decode(
            wire.send(),
            ProbeMode::Choice,
            req.group_id,
            &req.candidates,
        )
    }

    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome {
        let candidates = [ScoredCandidateItem {
            handle: 0,
            scope_root_id: String::new(),
            skill_id: String::new(),
            name: "Connectivity probe".into(),
            description: "Tests scorer availability".into(),
            fingerprint: String::new(),
        }];
        let encode = match req.mode {
            ProbeMode::Noul => encode_noul_wire_body,
            ProbeMode::Choice => encode_choice_wire_body,
        };
        let body = encode(
            req.endpoint.model_pin(),
            "CURRENT REQUEST:\nConnectivity probe",
            &candidates,
        );
        let wire = WireRequest {
            endpoint: &req.endpoint,
            permit: &req.permit,
            body: &body,
            allow_auth: req.allow_auth,
            deadline_ms: req.deadline_ms,
        };
        let result = reply::decode(wire.send(), req.mode, 0, &candidates);
        match result {
            ScorerWireOutcome::Scores(ref chunk)
                if chunk
                    .observations
                    .first()
                    .is_none_or(|row| req.mode == ProbeMode::Choice && row.none_bps.is_none()) =>
            {
                ScorerWireOutcome::ParseError(
                    "SystemOne probe did not return a usable score".into(),
                )
            }
            _ => result,
        }
    }

    fn drive_phase(&self, driver: &mut dyn ScorerPhaseDriver, parallelism: usize) {
        phase::run(self, driver, parallelism);
    }
}
