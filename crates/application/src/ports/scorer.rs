//! Single `/v1/systemone` endpoint validation, redacted secrets, and scorer transport port.

use std::fmt;

use skill_issue_domain::governor::CachedObservation;

use crate::ApplicationError;

const FLOATING_PINS: &[&str] = &["latest", "default", "auto"];

/// Credential wrapper that always redacts its value in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretApiKey(String);

impl SecretApiKey {
    /// Wraps a validated non-empty API credential.
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// Exposes the raw credential exclusively to the outbound HTTP transport edge.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Validated mandatory `/v1/systemone` endpoint configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct SystemOneEndpointConfig {
    base_url: String,
    model_pin: String,
    api_key: Option<SecretApiKey>,
    canonical_id: String,
}

impl fmt::Debug for SystemOneEndpointConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemOneEndpointConfig")
            .field("base_url", &self.base_url)
            .field("model_pin", &self.model_pin)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("canonical_id", &self.canonical_id)
            .finish()
    }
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
        let req_url = format!("{base_url}/v1/systemone");
        let canonical_id = format!(
            "{}:{req_url}|{}:{}",
            req_url.len(),
            model_pin.len(),
            model_pin
        );
        Ok(Self {
            base_url,
            model_pin,
            api_key,
            canonical_id,
        })
    }

    /// Canonical base URL without trailing slash or `/v1/systemone` suffix.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Exact trimmed non-floating model pin.
    pub fn model_pin(&self) -> &str {
        &self.model_pin
    }

    /// Optional validated API key wrapper (redacted in `Debug`).
    pub fn api_key(&self) -> Option<&SecretApiKey> {
        self.api_key.as_ref()
    }

    /// Full scoring request URL (`{base_url}/v1/systemone`).
    pub fn request_url(&self) -> String {
        format!("{}/v1/systemone", self.base_url)
    }

    /// Length-prefixed canonical identity tuple used for breaker/cache scoping.
    pub fn canonical_identity(&self) -> &str {
        &self.canonical_id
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

fn split_scheme_and_rest(trimmed: &str) -> Result<(&'static str, &str), ApplicationError> {
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") {
        Ok(("https", &trimmed[8..]))
    } else if lower.starts_with("http://") {
        Ok(("http", &trimmed[7..]))
    } else {
        Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must use http:// or https://".into(),
        ))
    }
}

fn parse_port(port_str: &str) -> Result<u16, ApplicationError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL has an invalid port".into(),
        ));
    }
    let port = port_str.parse::<u16>().map_err(|_| {
        ApplicationError::ScorerConfigInvalid("SYSTEMONE_MODEL_URL port out of range".into())
    })?;
    if port == 0 {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL port must be in 1..=65535".into(),
        ));
    }
    Ok(port)
}

fn validate_host_bytes(host: &str) -> Result<(), ApplicationError> {
    let valid = !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'));
    if !valid {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must include a valid host".into(),
        ));
    }
    Ok(())
}

fn parse_ipv6_authority(after_open: &str) -> Result<(String, Option<u16>), ApplicationError> {
    let Some((ipv6, rest)) = after_open.split_once(']') else {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL has an unclosed IPv6 host".into(),
        ));
    };
    let port = match rest.strip_prefix(':') {
        Some(p) => Some(parse_port(p)?),
        None if rest.is_empty() => None,
        None => {
            return Err(ApplicationError::ScorerConfigInvalid(
                "SYSTEMONE_MODEL_URL has invalid characters after IPv6 host".into(),
            ));
        }
    };
    Ok((format!("[{}]", ipv6.to_ascii_lowercase()), port))
}

fn split_host_and_port(authority: &str) -> Result<(String, Option<u16>), ApplicationError> {
    if let Some(after_open) = authority.strip_prefix('[') {
        parse_ipv6_authority(after_open)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        Ok((h.to_ascii_lowercase(), Some(parse_port(p)?)))
    } else {
        Ok((authority.to_ascii_lowercase(), None))
    }
}

fn parse_authority(authority: &str, scheme: &str) -> Result<String, ApplicationError> {
    if authority.is_empty() || authority.contains('@') {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must include a host without embedded credentials".into(),
        ));
    }
    let (host, port_opt) = split_host_and_port(authority)?;
    let check_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&host);
    validate_host_bytes(check_host)?;
    let default_port = if scheme == "https" { 443 } else { 80 };
    match port_opt {
        Some(p) if p != default_port => Ok(format!("{host}:{p}")),
        Some(_) | None => Ok(host),
    }
}

fn validate_path(path: &str) -> Result<String, ApplicationError> {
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
    if clean_path.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!("/{clean_path}"))
    }
}

fn validate_base_url(raw_url: &str) -> Result<String, ApplicationError> {
    let trimmed = raw_url.trim();
    validate_url_chars(trimmed)?;
    let (scheme, rest) = split_scheme_and_rest(trimmed)?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let canonical_auth = parse_authority(authority, scheme)?;
    let canonical_path = validate_path(path)?;
    Ok(format!("{scheme}://{canonical_auth}{canonical_path}"))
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

fn validate_api_key(raw_key: Option<&str>) -> Result<Option<SecretApiKey>, ApplicationError> {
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
    Ok(Some(SecretApiKey::new(trimmed.to_string())))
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
