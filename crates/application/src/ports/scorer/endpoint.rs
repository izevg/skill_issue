//! Canonical endpoint validation and redacted authorization credentials.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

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

/// Validated mandatory SystemOne scoring endpoint configuration.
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
        let canonical_id = format!(
            "{}:{base_url}|{}:{}",
            base_url.len(),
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

    /// Canonical full endpoint URL without trailing slash.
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

    /// Exact full scoring request URL.
    pub fn request_url(&self) -> String {
        self.base_url.clone()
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
    if trimmed.is_empty() || bad_char || !trimmed.is_ascii() {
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
    let ends_in_number = host.rsplit('.').next().is_some_and(|label| {
        label.bytes().all(|byte| byte.is_ascii_digit())
            || label.strip_prefix("0x").is_some_and(|hex| {
                !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    });
    let valid = if ends_in_number {
        host.parse::<Ipv4Addr>().is_ok()
    } else {
        host.len() <= 253 && host.split('.').all(valid_dns_label)
    };
    if !valid {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must include a valid host".into(),
        ));
    }
    Ok(())
}

fn valid_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    bytes.len() <= 63
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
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
    let ip = ipv6.parse::<Ipv6Addr>().map_err(|_| {
        ApplicationError::ScorerConfigInvalid("SYSTEMONE_MODEL_URL has an invalid IPv6 host".into())
    })?;
    Ok((format!("[{ip}]"), port))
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
    if !host.starts_with('[') {
        validate_host_bytes(&host)?;
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    match port_opt {
        Some(p) if p != default_port => Ok(format!("{host}:{p}")),
        Some(_) | None => Ok(host),
    }
}

fn validate_path(path: &str) -> Result<String, ApplicationError> {
    let bytes = path.as_bytes();
    let valid_byte = |(i, byte): (usize, &u8)| {
        byte.is_ascii_alphanumeric()
            || b"/-._~!$&'()*+,;=:@".contains(byte)
            || (*byte == b'%'
                && bytes
                    .get(i + 1..i + 3)
                    .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)))
    };
    if !bytes.iter().enumerate().all(valid_byte) {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL has an invalid path".into(),
        ));
    }
    let clean_path = path.trim_end_matches('/');
    if clean_path.split('/').any(|seg| seg == "..") {
        return Err(ApplicationError::ScorerConfigInvalid(
            "SYSTEMONE_MODEL_URL must not contain path traversal".into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! invalid_url {
        ($name:ident, $url:literal, $diagnostic:literal) => {
            #[test]
            fn $name() {
                // Arrange
                let url = $url;

                // Act
                let result = SystemOneEndpointConfig::validate_new(url, "scorer-v1", None);

                // Assert
                assert_eq!(
                    result,
                    Err(ApplicationError::ScorerConfigInvalid(
                        concat!("SYSTEMONE_MODEL_URL ", $diagnostic).into()
                    ))
                );
            }
        };
    }

    invalid_url!(
        empty_url,
        "",
        "must be non-empty without whitespace or control chars"
    );
    invalid_url!(
        embedded_space,
        "https://scorer.example/v1 /score",
        "must be non-empty without whitespace or control chars"
    );
    invalid_url!(
        embedded_control,
        "https://scorer.example/v1\u{7f}/score",
        "must be non-empty without whitespace or control chars"
    );
    invalid_url!(
        non_ascii_path,
        "https://scorer.example/café",
        "must be non-empty without whitespace or control chars"
    );
    invalid_url!(
        credentials_in_authority,
        "https://example@example.com/",
        "must include a host without embedded credentials"
    );
    invalid_url!(
        empty_authority,
        "https:///v1/systemone",
        "must include a host without embedded credentials"
    );
    invalid_url!(
        empty_port,
        "https://scorer.example:/",
        "has an invalid port"
    );
    invalid_url!(
        nondigit_port,
        "https://scorer.example:+80/",
        "has an invalid port"
    );
    invalid_url!(
        truncated_escape,
        "https://scorer.example/v1/%a",
        "has an invalid path"
    );
    invalid_url!(
        query_in_configured_url,
        "https://scorer.example/v1/systemone?mode=default",
        "must not contain query or fragment"
    );
    invalid_url!(
        invalid_escape,
        "https://scorer.example/v1/%aG",
        "has an invalid path"
    );

    #[test]
    fn canonical_url_preserves_encoded_path() -> Result<(), ApplicationError> {
        // Arrange
        let url = " HTTPS://Scorer.Example:443/v1/pin%20name/ ";

        // Act
        let endpoint = SystemOneEndpointConfig::validate_new(url, "scorer-v1", None)?;
        let base_url = endpoint.base_url();

        // Assert
        assert_eq!(base_url, "https://scorer.example/v1/pin%20name");
        Ok(())
    }

    #[test]
    fn api_key_debug_renders_a_redaction_marker() {
        // Arrange
        let key = SecretApiKey::new("example-token".into());

        // Act
        let debug = format!("{key:?}");

        // Assert
        assert_eq!(debug, "[REDACTED]");
    }
}
