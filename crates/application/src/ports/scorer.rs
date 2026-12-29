//! Scorer transport DTOs and the synchronous scheduling boundary.

use skill_issue_domain::{
    breaker::CompletionOutcome,
    governor::{CachedObservation, SkipReason},
};

mod endpoint;
pub use endpoint::{SecretApiKey, SystemOneEndpointConfig};

/// Per-endpoint outbound context-sharing privacy policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointPrivacyPolicy {
    /// Policy revision embedded in scorer cache keys.
    pub policy_revision: u32,
    /// Permit redacted current prompt/query text.
    pub allow_current_request: bool,
    /// Permit redacted catalog skill names/descriptions under opaque handles.
    pub allow_catalog_metadata: bool,
    /// Permit redacted project instructions (`AGENT ROLE:`).
    pub allow_project_instructions: bool,
    /// Permit redacted recent dialogue turns (`RECENT DIALOGUE:`).
    pub allow_dialogue_history: bool,
    /// Permit changed file path metadata (`CHANGED PATHS:`).
    pub allow_changed_paths: bool,
    /// Explicit opt-in for allowlisted `READ DOMAINS:` tags from `TouchSet`.
    pub allow_read_signals: bool,
    /// Permit synthetic `ProbeLiteral` doctor probes.
    pub allow_doctor_probe: bool,
    /// Permit `Authorization: Bearer` header on verified HTTPS endpoints.
    pub allow_auth: bool,
    /// Additional operator-configured literal secrets to redact.
    pub extra_secrets: Vec<String>,
}

impl Default for EndpointPrivacyPolicy {
    fn default() -> Self {
        Self {
            policy_revision: 1,
            allow_current_request: true,
            allow_catalog_metadata: true,
            allow_project_instructions: false,
            allow_dialogue_history: false,
            allow_changed_paths: false,
            allow_read_signals: false,
            allow_doctor_probe: true,
            allow_auth: true,
            extra_secrets: Vec::new(),
        }
    }
}

/// Opaque handle-addressed candidate sent to `/v1/systemone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoredCandidateItem {
    /// Opaque handle index (`s<handle>`).
    pub handle: u32,
    /// Winning catalog scope root ID (kept local, never sent as identifier).
    pub scope_root_id: String,
    /// Stable skill ID (kept local).
    pub skill_id: String,
    /// Approved redacted display name.
    pub name: String,
    /// Approved redacted description text.
    pub description: String,
    /// Content fingerprint used in cache keys.
    pub fingerprint: String,
}

/// Request payload for a single `noul` scoring chunk (at most 64 candidates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoulChunkRequest {
    /// Validated endpoint config (credentials redacted in `Debug`).
    pub endpoint: SystemOneEndpointConfig,
    /// Pre-redacted and budgeted judge state.
    pub state: String,
    /// Ordered opaque-handle candidates.
    pub candidates: Vec<ScoredCandidateItem>,
    /// Exact authorized canonical wire body matching the cache key.
    pub wire_body: String,
    /// Inclusive operation deadline in milliseconds.
    pub deadline_ms: u64,
    /// Committed, consumed permit for this exact dispatch.
    pub permit: skill_issue_domain::governor::CommittedPermit,
    /// Breaker fence under which the permit was admitted.
    pub fence: super::storage::BreakerFence,
    /// Whether auth header is authorized for this endpoint.
    pub allow_auth: bool,
}

/// Request payload for a single `choice` + `__none__` group (at most 15 candidates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceGroupRequest {
    /// Validated endpoint config (credentials redacted in `Debug`).
    pub endpoint: SystemOneEndpointConfig,
    /// Pre-redacted and budgeted judge state.
    pub state: String,
    /// Zero-based group index.
    pub group_id: u32,
    /// Ordered opaque-handle candidates.
    pub candidates: Vec<ScoredCandidateItem>,
    /// Exact authorized canonical wire body matching the cache key.
    pub wire_body: String,
    /// Inclusive operation deadline in milliseconds.
    pub deadline_ms: u64,
    /// Committed, consumed permit for this exact dispatch.
    pub permit: skill_issue_domain::governor::CommittedPermit,
    /// Breaker fence under which the permit was admitted.
    pub fence: super::storage::BreakerFence,
    /// Whether auth header is authorized for this endpoint.
    pub allow_auth: bool,
}

/// Synthetic `doctor` probe primitive selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeMode {
    /// Single synthetic `noul` probe (default).
    Noul,
    /// Single synthetic `choice` + `__none__` probe.
    Choice,
}

/// Request payload for a single synthetic `doctor` preflight probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorProbeRequest {
    /// Validated endpoint config (credentials redacted in `Debug`).
    pub endpoint: SystemOneEndpointConfig,
    /// Selected probe primitive.
    pub mode: ProbeMode,
    /// Inclusive deadline in milliseconds.
    pub deadline_ms: u64,
    /// Committed, consumed permit for this exact dispatch.
    pub permit: skill_issue_domain::governor::CommittedPermit,
    /// Breaker fence under which the permit was admitted.
    pub fence: super::storage::BreakerFence,
    /// Whether auth header is authorized for this endpoint.
    pub allow_auth: bool,
}

/// Validated numeric chunk result returned by the `/v1/systemone` adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScorerChunkResult {
    /// Quantized numeric observations (with `none_bps` populated on `choice` mode).
    pub observations: Vec<CachedObservation>,
}

/// A transport policy refusal, distinguished by whether an HTTP response arrived.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportDenial {
    /// The request was blocked before the HTTP body could be sent.
    #[error("{0}")]
    BeforeSend(String),
    /// A response arrived, but the client must never follow its location.
    #[error("HTTP {0}: SystemOne redirects are disabled")]
    Redirect(u16),
}

impl TransportDenial {
    pub(crate) fn completion(&self) -> CompletionOutcome {
        match self {
            Self::Redirect(_) => CompletionOutcome::Http3xx,
            Self::BeforeSend(_) => CompletionOutcome::LocalPolicyDenied,
        }
    }
}

/// Exhaustive wire outcome returned by `SystemOneScorerPort`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScorerWireOutcome {
    /// An outer physical governor refused admission before the transport ran.
    Skipped(SkipReason),
    /// HTTP 200 parsed into valid numeric observations.
    Scores(ScorerChunkResult),
    /// HTTP 400, 404, 405, 415, or 422 indicating unsupported primitive.
    Unsupported {
        /// Observed HTTP status code.
        status: u16,
        /// Short diagnostic detail.
        detail: String,
    },
    /// HTTP 429 rate-limit response with optional raw `Retry-After` header value.
    Http429 {
        /// Raw `Retry-After` header if present.
        retry_after_raw: Option<String>,
    },
    /// HTTP 401 or 403 authentication/authorization denial.
    AuthError {
        /// Observed HTTP status code.
        status: u16,
        /// Short diagnostic detail.
        detail: String,
    },
    /// HTTP 408, 500, 502, 503, or 504 transient upstream failure.
    Http5xx {
        /// Observed HTTP status code.
        status: u16,
        /// Short diagnostic detail.
        detail: String,
    },
    /// Connect or read timeout.
    Timeout,
    /// DNS, TCP, TLS transport error.
    Transport(String),
    /// Local transport policy blocked redirect, cleartext HTTP, or TLS verification.
    TransportPolicyDenied(TransportDenial),
    /// Malformed UTF-8/JSON, missing answers, or invalid HTTP shape.
    ParseError(String),
}

impl ScorerWireOutcome {
    /// Counts attempted POSTs, including failed sends and redirects, once.
    pub fn attempted(&self) -> bool {
        !matches!(
            self,
            Self::Skipped(_) | Self::TransportPolicyDenied(TransportDenial::BeforeSend(_))
        )
    }
}

/// One permitted wire request ready for physical dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScorerPost {
    /// A primary scoring chunk.
    Noul(NoulChunkRequest),
    /// A fallback group.
    Choice(ChoiceGroupRequest),
}

impl ScorerPost {
    /// Estimated outbound token cost of the authorized request body.
    pub fn token_estimate(&self) -> u64 {
        let wire_body = match self {
            Self::Noul(req) => &req.wire_body,
            Self::Choice(req) => &req.wire_body,
        };
        (wire_body.len() as u64).div_ceil(4)
    }

    /// Unique consumed permit identifier for reply correlation.
    pub fn permit_id(&self) -> u64 {
        match self {
            Self::Noul(req) => req.permit.id,
            Self::Choice(req) => req.permit.id,
        }
    }

    /// Dispatches this admitted POST through the corresponding transport primitive.
    pub fn dispatch(self, scorer: &(impl SystemOneScorerPort + ?Sized)) -> ScorerWireOutcome {
        match self {
            Self::Noul(req) => scorer.score_noul_chunk(&req),
            Self::Choice(req) => scorer.score_choice_group(&req),
        }
    }
}

/// Synchronous callbacks for bounded transport scheduling and completion.
pub trait ScorerPhaseDriver {
    /// Requests one permit immediately before starting a send. Ends scheduling on `None`.
    fn next_post(&mut self) -> Option<ScorerPost>;
    /// Reports a completed send by its permit ID, even after admission stops.
    fn observe(&mut self, permit_id: u64, wire: ScorerWireOutcome);
}

/// Single `/v1/systemone` transport port (object-safe, synchronous).
pub trait SystemOneScorerPort {
    /// Dispatches one batched `noul` chunk (up to 64 candidates).
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome;
    /// Dispatches one `choice` + `__none__` group (up to 15 candidates).
    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome;
    /// Dispatches one synthetic `ProbeLiteral` request for `doctor`.
    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome;

    /// Schedules no more than `parallelism` sends at once, reports each reply before
    /// scheduling its replacement, and drains all started replies before returning.
    /// The default serial driver supports synchronous transports without a concurrent engine.
    fn drive_phase(&self, driver: &mut dyn ScorerPhaseDriver, parallelism: usize) {
        drive_serial_phase(self, driver, parallelism);
    }
}

/// Default serial phase dispatch, also usable after draining a concurrent window.
pub fn drive_serial_phase<S: SystemOneScorerPort + ?Sized>(
    scorer: &S,
    driver: &mut dyn ScorerPhaseDriver,
    _parallelism: usize,
) {
    while let Some(post) = driver.next_post() {
        let permit = post.permit_id();
        driver.observe(permit, post.dispatch(scorer));
    }
}
