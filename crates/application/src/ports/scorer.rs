//! Single `/v1/systemone` endpoint validation, privacy policy, and scorer transport port.

use skill_issue_domain::governor::CachedObservation;

use crate::ApplicationError;

const FLOATING_PINS: &[&str] = &["latest", "default", "auto"];

/// Validated mandatory `/v1/systemone` endpoint configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemOneEndpointConfig {
    /// Canonical base URL without trailing slash or `/v1/systemone` suffix.
    pub base_url: String,
    /// Exact trimmed non-floating model pin.
    pub model_pin: String,
    /// Optional operator-supplied API credential (never logged or persisted).
    pub api_key: Option<String>,
}

impl SystemOneEndpointConfig {
    /// Validates URL, model pin, and optional API key in strict specification order.
    pub fn validate_new(
        raw_url: &str,
        raw_pin: &str,
        raw_api_key: Option<&str>,
    ) -> Result<Self, ApplicationError> {
        let base_url = validate_base_url(raw_url)?;
        let model_pin = validate_model_pin(raw_pin)?;
        let api_key = validate_api_key(raw_api_key)?;
        Ok(Self {
            base_url,
            model_pin,
            api_key,
        })
    }

    /// Full scoring request URL (`{base_url}/v1/systemone`).
    pub fn request_url(&self) -> String {
        format!("{}/v1/systemone", self.base_url)
    }

    /// Length-prefixed canonical identity tuple used for breaker/cache scoping.
    pub fn canonical_identity(&self) -> String {
        let req = self.request_url();
        format!(
            "{}:{req}|{}:{}",
            req.len(),
            self.model_pin.len(),
            self.model_pin
        )
    }
}

fn validate_url_chars(trimmed: &str) -> Result<(), ApplicationError> {
    let bad_char = trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control());
    if trimmed.is_empty() || bad_char {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must be non-empty without whitespace or control chars".into(),
        ));
    }
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must not contain query or fragment".into(),
        ));
    }
    Ok(())
}

fn split_scheme_and_rest(trimmed: &str) -> Result<(&str, &str), ApplicationError> {
    if let Some(rest) = trimmed.strip_prefix("https://") {
        Ok(("https", rest))
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        Ok(("http", rest))
    } else {
        Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must use http:// or https://".into(),
        ))
    }
}

fn validate_authority_and_path(rest: &str) -> Result<(), ApplicationError> {
    let (authority, path) = match rest.split_once('/') {
        Some((auth, p)) => (auth, p),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must include a non-empty host".into(),
        ));
    }
    if authority.contains('@') {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must not embed credentials".into(),
        ));
    }
    let clean_path = path.trim_end_matches('/');
    if clean_path.split('/').any(|seg| seg == "..") {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must not contain path traversal".into(),
        ));
    }
    if clean_path == "v1/systemone" || clean_path.ends_with("/v1/systemone") {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must not include /v1/systemone suffix".into(),
        ));
    }
    Ok(())
}

fn validate_base_url(raw_url: &str) -> Result<String, ApplicationError> {
    let trimmed = raw_url.trim();
    validate_url_chars(trimmed)?;
    let (scheme, rest) = split_scheme_and_rest(trimmed)?;
    validate_authority_and_path(rest)?;
    let normalized_rest = rest.trim_end_matches('/');
    Ok(format!("{scheme}://{normalized_rest}"))
}

fn validate_model_pin(raw_pin: &str) -> Result<String, ApplicationError> {
    let trimmed = raw_pin.trim();
    if trimmed.is_empty() {
        return Err(ApplicationError::ScorerModelPinMissing(
            "SYSTEMONE_MODEL_PIN is required".into(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ApplicationError::ScorerModelPinMissing(
            "SYSTEMONE_MODEL_PIN must not contain control characters".into(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if FLOATING_PINS.contains(&lower.as_str()) || lower.ends_with("-latest") {
        return Err(ApplicationError::ScorerModelPinMissing(format!(
            "SYSTEMONE_MODEL_PIN must not be floating: {trimmed}"
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_api_key(raw_key: Option<&str>) -> Result<Option<String>, ApplicationError> {
    let Some(key) = raw_key else {
        return Ok(None);
    };
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_API_KEY contains control characters".into(),
        ));
    }
    Ok(Some(trimmed.to_string()))
}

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
    /// Validated endpoint config.
    pub endpoint: SystemOneEndpointConfig,
    /// Pre-redacted and budgeted judge state.
    pub state: String,
    /// Ordered opaque-handle candidates.
    pub candidates: Vec<ScoredCandidateItem>,
    /// Inclusive operation deadline in milliseconds.
    pub deadline_ms: u64,
    /// Whether auth header is authorized for this endpoint.
    pub allow_auth: bool,
}

/// Request payload for a single `choice` + `__none__` group (at most 15 candidates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceGroupRequest {
    /// Validated endpoint config.
    pub endpoint: SystemOneEndpointConfig,
    /// Pre-redacted and budgeted judge state.
    pub state: String,
    /// Zero-based group index.
    pub group_id: u32,
    /// Ordered opaque-handle candidates.
    pub candidates: Vec<ScoredCandidateItem>,
    /// Inclusive operation deadline in milliseconds.
    pub deadline_ms: u64,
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
    /// Validated endpoint config.
    pub endpoint: SystemOneEndpointConfig,
    /// Selected probe primitive.
    pub mode: ProbeMode,
    /// Inclusive deadline in milliseconds.
    pub deadline_ms: u64,
    /// Whether auth header is authorized for this endpoint.
    pub allow_auth: bool,
}

/// Validated numeric chunk result returned by the `/v1/systemone` adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScorerChunkResult {
    /// Quantized numeric observations (with `none_bps` populated on `choice` mode).
    pub observations: Vec<CachedObservation>,
}

/// Exhaustive wire outcome returned by `SystemOneScorerPort`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScorerWireOutcome {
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
    TransportPolicyDenied(String),
    /// Malformed UTF-8/JSON, missing answers, or invalid HTTP shape.
    ParseError(String),
}

/// Single `/v1/systemone` transport port (object-safe, synchronous).
pub trait SystemOneScorerPort {
    /// Dispatches one batched `noul` chunk (up to 64 candidates).
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome;
    /// Dispatches one `choice` + `__none__` group (up to 15 candidates).
    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome;
    /// Dispatches one synthetic `ProbeLiteral` request for `doctor`.
    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome;
}
