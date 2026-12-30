//! Canonical TOML/JSON serialization and isolated per-entry decoding for `aliases.toml`.

use serde_json::{Map, Value};
use skill_issue_application::ApplicationError;
use skill_issue_domain::governance::{
    AliasOverlayEntry, AliasOverlayFile, EvidencePins, EvidenceStatus, QuarantineReason,
    QuarantinedAliasEntry,
};

const ALLOWED_TOP_KEYS: &[&str] = &["schema_version", "entries"];
const ALLOWED_ENTRY_KEYS: &[&str] = &[
    "namespace",
    "skill_id",
    "expected_text_digest",
    "aliases",
    "roles",
    "domain",
    "evidence_status",
    "approved_at_ms",
    "corpus_digest",
    "rules_digest",
    "alias_digest",
    "test_set_digest",
];

fn bad_entry(
    obj: Option<&Map<String, Value>>,
    reason: QuarantineReason,
    message: impl Into<String>,
) -> QuarantinedAliasEntry {
    let ns = obj
        .and_then(|m| m.get("namespace"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let skill_id = obj
        .and_then(|m| m.get("skill_id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    QuarantinedAliasEntry {
        namespace: ns,
        scope_root_id: None,
        skill_id,
        reason,
        message: message.into(),
    }
}

fn req_str(
    obj: &Map<String, Value>,
    key: &str,
    reason: QuarantineReason,
) -> Result<String, QuarantinedAliasEntry> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| bad_entry(Some(obj), reason, format!("missing or non-string {key}")))
}

fn opt_str(
    obj: &Map<String, Value>,
    key: &str,
    reason: QuarantineReason,
) -> Result<Option<String>, QuarantinedAliasEntry> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(bad_entry(
            Some(obj),
            reason,
            format!("non-string optional field {key}"),
        )),
    }
}

fn str_list(
    obj: &Map<String, Value>,
    key: &str,
    required: bool,
    reason: QuarantineReason,
) -> Result<Vec<String>, QuarantinedAliasEntry> {
    let Some(val) = obj.get(key) else {
        if required {
            return Err(bad_entry(Some(obj), reason, format!("missing {key} list")));
        }
        return Ok(Vec::new());
    };
    let Some(items) = val.as_array() else {
        return Err(bad_entry(
            Some(obj),
            reason,
            format!("{key} must be an array of strings"),
        ));
    };
    items
        .iter()
        .map(|item| {
            item.as_str().map(str::to_owned).ok_or_else(|| {
                bad_entry(
                    Some(obj),
                    reason,
                    format!("{key} must contain only strings"),
                )
            })
        })
        .collect()
}

fn decode_pins(obj: &Map<String, Value>) -> Result<EvidencePins, QuarantinedAliasEntry> {
    let r = QuarantineReason::InvalidApproval;
    Ok(EvidencePins {
        corpus_digest: opt_str(obj, "corpus_digest", r)?,
        rules_digest: opt_str(obj, "rules_digest", r)?,
        alias_digest: opt_str(obj, "alias_digest", r)?,
        test_set_digest: opt_str(obj, "test_set_digest", r)?,
    })
}

fn check_entry_keys(obj: &Map<String, Value>) -> Result<(), QuarantinedAliasEntry> {
    for key in obj.keys() {
        if !ALLOWED_ENTRY_KEYS.contains(&key.as_str()) {
            return Err(bad_entry(
                Some(obj),
                QuarantineReason::MalformedEntry,
                format!("unknown overlay entry field '{key}'"),
            ));
        }
    }
    Ok(())
}

fn decode_approval(
    obj: &Map<String, Value>,
) -> Result<(EvidenceStatus, u64, EvidencePins), QuarantinedAliasEntry> {
    let status_raw = req_str(obj, "evidence_status", QuarantineReason::InvalidApproval)?;
    let evidence_status = EvidenceStatus::parse(&status_raw).ok_or_else(|| {
        bad_entry(
            Some(obj),
            QuarantineReason::InvalidApproval,
            format!("invalid evidence_status '{status_raw}'"),
        )
    })?;
    let approved_at_ms = obj
        .get("approved_at_ms")
        .and_then(Value::as_u64)
        .filter(|ms| i64::try_from(*ms).is_ok())
        .ok_or_else(|| {
            bad_entry(
                Some(obj),
                QuarantineReason::InvalidApproval,
                "missing or invalid approved_at_ms",
            )
        })?;
    let pins = decode_pins(obj)?;
    Ok((evidence_status, approved_at_ms, pins))
}

fn decode_entry(value: &Value) -> Result<AliasOverlayEntry, QuarantinedAliasEntry> {
    let Some(obj) = value.as_object() else {
        return Err(bad_entry(
            None,
            QuarantineReason::MalformedEntry,
            "overlay entry must be a table/object",
        ));
    };
    check_entry_keys(obj)?;
    let namespace = req_str(obj, "namespace", QuarantineReason::InvalidNamespace)?;
    let skill_id = req_str(obj, "skill_id", QuarantineReason::InvalidSkillId)?;
    let expected_text_digest = req_str(
        obj,
        "expected_text_digest",
        QuarantineReason::InvalidTextDigest,
    )?;
    let aliases = str_list(obj, "aliases", true, QuarantineReason::InvalidAliases)?;
    let roles = str_list(obj, "roles", false, QuarantineReason::InvalidFacets)?;
    let domain = opt_str(obj, "domain", QuarantineReason::InvalidFacets)?;
    let (evidence_status, approved_at_ms, pins) = decode_approval(obj)?;
    Ok(AliasOverlayEntry {
        namespace,
        skill_id,
        expected_text_digest,
        aliases,
        roles,
        domain,
        evidence_status,
        approved_at_ms,
        pins,
    })
}

fn decode_document(value: Value) -> Result<AliasOverlayFile, ApplicationError> {
    let Some(obj) = value.as_object() else {
        return Err(ApplicationError::InvalidArgs(
            "Alias overlay document must be a TOML/JSON table".into(),
        ));
    };
    for key in obj.keys() {
        if !ALLOWED_TOP_KEYS.contains(&key.as_str()) {
            return Err(ApplicationError::InvalidArgs(format!(
                "Unknown alias overlay field '{key}'"
            )));
        }
    }
    let schema_raw = obj
        .get("schema_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            ApplicationError::InvalidArgs("Alias overlay requires integer schema_version".into())
        })?;
    let schema_version = u32::try_from(schema_raw).map_err(|_| {
        ApplicationError::InvalidArgs("Alias overlay schema_version out of range".into())
    })?;
    let mut entries = Vec::new();
    let mut malformed_entries = Vec::new();
    if let Some(raw_entries) = obj.get("entries") {
        let Some(items) = raw_entries.as_array() else {
            return Err(ApplicationError::InvalidArgs(
                "Alias overlay entries must be an array".into(),
            ));
        };
        for item in items {
            match decode_entry(item) {
                Ok(entry) => entries.push(entry),
                Err(quarantined) => malformed_entries.push(quarantined),
            }
        }
    }
    Ok(AliasOverlayFile {
        schema_version,
        entries,
        malformed_entries,
    })
}

pub(super) fn parse_toml(raw: &str) -> Result<AliasOverlayFile, ApplicationError> {
    let doc: Value = toml_edit::de::from_str(raw).map_err(|error| {
        ApplicationError::InvalidArgs(format!("Invalid alias overlay TOML: {}", error.message()))
    })?;
    decode_document(doc)
}

pub(super) fn parse_untrusted(raw: &str) -> Result<AliasOverlayFile, ApplicationError> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        let doc: Value = serde_json::from_str(trimmed).map_err(|error| {
            ApplicationError::InvalidArgs(format!("Invalid alias overlay JSON: {error}"))
        })?;
        return decode_document(doc);
    }
    parse_toml(raw)
}

fn toml_str(value: &str) -> Result<String, ApplicationError> {
    serde_json::to_string(value).map_err(|error| {
        ApplicationError::IoError(format!("Failed to encode TOML string: {error}"))
    })
}

fn toml_str_list(values: &[String]) -> Result<String, ApplicationError> {
    let encoded = values
        .iter()
        .map(|item| toml_str(item))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("[{}]", encoded.join(", ")))
}

fn push_opt_str(out: &mut String, key: &str, value: Option<&str>) -> Result<(), ApplicationError> {
    if let Some(text) = value {
        out.push_str(&format!("{key} = {}\n", toml_str(text)?));
    }
    Ok(())
}

fn render_pins(out: &mut String, pins: &EvidencePins) -> Result<(), ApplicationError> {
    push_opt_str(out, "corpus_digest", pins.corpus_digest.as_deref())?;
    push_opt_str(out, "rules_digest", pins.rules_digest.as_deref())?;
    push_opt_str(out, "alias_digest", pins.alias_digest.as_deref())?;
    push_opt_str(out, "test_set_digest", pins.test_set_digest.as_deref())
}

pub(super) fn render_toml(file: &AliasOverlayFile) -> Result<String, ApplicationError> {
    if !file.malformed_entries.is_empty() {
        return Err(ApplicationError::InvalidArgs(
            "Cannot render an overlay with malformed entries without losing data".into(),
        ));
    }
    let mut out = format!("schema_version = {}\n", file.schema_version);
    for entry in &file.entries {
        out.push_str("\n[[entries]]\n");
        out.push_str(&format!("namespace = {}\n", toml_str(&entry.namespace)?));
        out.push_str(&format!("skill_id = {}\n", toml_str(&entry.skill_id)?));
        out.push_str(&format!(
            "expected_text_digest = {}\n",
            toml_str(&entry.expected_text_digest)?
        ));
        out.push_str(&format!("aliases = {}\n", toml_str_list(&entry.aliases)?));
        if !entry.roles.is_empty() {
            out.push_str(&format!("roles = {}\n", toml_str_list(&entry.roles)?));
        }
        push_opt_str(&mut out, "domain", entry.domain.as_deref())?;
        out.push_str(&format!(
            "evidence_status = {}\n",
            toml_str(entry.evidence_status.as_str())?
        ));
        out.push_str(&format!("approved_at_ms = {}\n", entry.approved_at_ms));
        render_pins(&mut out, &entry.pins)?;
    }
    if out.len() > super::MAX_OVERLAY_BYTES || parse_toml(&out)? != *file {
        return Err(ApplicationError::InvalidArgs(
            "Rendered overlay exceeds the size limit or cannot round-trip through TOML".into(),
        ));
    }
    Ok(out)
}
