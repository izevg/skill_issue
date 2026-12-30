use serde::Deserialize;
use serde_json::{Map, Value};
use skill_issue_application::push::McpLoadPayload;

use crate::hooks::tool::merge_flag;

pub(super) struct ResponseFlags {
    pub is_error: bool,
    pub truncated: Option<bool>,
    pub ranged_or_partial: Option<bool>,
    pub diagnostic: Option<&'static str>,
}

pub(super) enum DecodeOutcome {
    Payload(Box<McpLoadPayload>),
    ErrorEnvelope,
    Malformed(&'static str),
    NotLoadSkill,
}

#[derive(Deserialize)]
struct RawLoadPayload {
    schema_version: String,
    session_binding: String,
    #[serde(default)]
    context_generation: Option<u64>,
    scope_root_id: String,
    skill_id: String,
    content: String,
    content_fingerprint: String,
    file_sha256: String,
    total_bytes: u64,
    offset_bytes: u64,
    returned_bytes: u64,
    next_offset: Option<u64>,
    truncated: bool,
    #[serde(default)]
    invocation_id: Option<u64>,
}

impl From<RawLoadPayload> for McpLoadPayload {
    fn from(raw: RawLoadPayload) -> Self {
        Self {
            schema_version: raw.schema_version,
            session_binding: raw.session_binding,
            context_generation: raw.context_generation,
            scope_root_id: raw.scope_root_id,
            skill_id: raw.skill_id,
            content: raw.content,
            content_fingerprint: raw.content_fingerprint,
            file_sha256: raw.file_sha256,
            total_bytes: raw.total_bytes,
            offset_bytes: raw.offset_bytes,
            returned_bytes: raw.returned_bytes,
            next_offset: raw.next_offset,
            truncated: raw.truncated,
            invocation_id: raw.invocation_id,
        }
    }
}

const KNOWN_ERROR_CODES: &[&str] = &[
    "SKILL_NOT_FOUND",
    "FINGERPRINT_MISMATCH",
    "INVALID_ARGS",
    "PATH_TRAVERSAL",
    "SYMLINK_ESCAPE",
    "SYMLINK_LOOP",
    "DEPTH_EXCEEDED",
    "PERMISSION_DENIED",
    "INVALID_FILE_TYPE",
    "SESSION_BINDING_CONFLICT",
    "STORE_BUSY",
    "STORE_CORRUPT",
    "RESOURCE_NOT_FOUND",
    "AMBIGUOUS_RESOURCE",
    "SCORER_CONFIG_INVALID",
    "SCORER_MODEL_PIN_MISSING",
    "SCORER_AUTH_FAILED",
    "SCORER_UNAVAILABLE",
    "PRIVACY_POLICY_BLOCKED",
    "SCORER_TRANSPORT_POLICY_DENIED",
    "INTERNAL_ERROR",
];

fn set_diag(flags: &mut ResponseFlags, diag: &'static str) {
    if flags.diagnostic.is_none() {
        flags.diagnostic = Some(diag);
    }
}

pub(super) fn inspect_flags(value: &Value, flags: &mut ResponseFlags) {
    let Some(obj) = value.as_object() else {
        return;
    };
    flags.is_error |= has_error_flag(obj);
    for key in ["truncated", "is_truncated", "isTruncated"] {
        if let Some(flag) = obj.get(key).map(|v| v.as_bool().unwrap_or(true)) {
            flags.truncated = merge_flag(flags.truncated, Some(flag));
        }
    }
    for key in [
        "ranged_or_partial",
        "partial",
        "isPartial",
        "is_partial",
        "rangedOrPartial",
    ] {
        if let Some(flag) = obj.get(key).map(|v| v.as_bool().unwrap_or(true)) {
            flags.ranged_or_partial = merge_flag(flags.ranged_or_partial, Some(flag));
        }
    }
}

fn has_error_flag(obj: &Map<String, Value>) -> bool {
    let error_bool = ["isError", "is_error", "failed"]
        .iter()
        .any(|key| obj.get(*key).is_some_and(|v| v.as_bool() != Some(false)));
    let nonzero_exit = ["exit_code", "exitCode"]
        .iter()
        .any(|key| obj.get(*key).is_some_and(|v| v.as_i64() != Some(0)));
    let error_field = obj.get("error").is_some_and(|err| match err {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        _ => true,
    });
    error_bool || nonzero_exit || error_field
}

fn parse_json_carrier(value: &Value, flags: &mut ResponseFlags) -> Result<Value, &'static str> {
    match value {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(parsed) => Ok(parsed),
            Err(_) => {
                set_diag(flags, "malformed_response_json");
                Err("malformed_response_json")
            }
        },
        other => Ok(other.clone()),
    }
}

fn unwrap_envelope(value: Value, flags: &mut ResponseFlags) -> Result<Value, &'static str> {
    inspect_flags(&value, flags);
    let Some(obj) = value.as_object() else {
        return Ok(value);
    };
    let inner = match (obj.get("result"), obj.get("output")) {
        (None, None) => return Ok(value),
        (Some(inner), None) | (None, Some(inner)) => inner,
        (Some(result), Some(output)) => {
            inspect_flags(result, flags);
            inspect_flags(output, flags);
            return Err("ambiguous_response_envelope");
        }
    };
    if ["schema_version", "content", "structuredContent"]
        .iter()
        .any(|k| obj.contains_key(*k))
    {
        return Err("ambiguous_response_envelope");
    }
    let parsed = parse_json_carrier(inner, flags)?;
    inspect_flags(&parsed, flags);
    Ok(parsed)
}

pub(super) fn decode_carrier(raw: &Value, flags: &mut ResponseFlags) -> DecodeOutcome {
    let first = match parse_json_carrier(raw, flags) {
        Ok(val) => val,
        Err(diag) => return DecodeOutcome::Malformed(diag),
    };
    let node = match unwrap_envelope(first, flags) {
        Ok(val) => val,
        Err(diag) => return DecodeOutcome::Malformed(diag),
    };
    decode_mcp_node(&node, flags)
}

fn decode_mcp_node(node: &Value, flags: &mut ResponseFlags) -> DecodeOutcome {
    if let Some(items) = node.as_array() {
        return decode_content_array(items, flags);
    }
    let Some(obj) = node.as_object() else {
        return DecodeOutcome::NotLoadSkill;
    };
    if obj.contains_key("result") || obj.contains_key("output") {
        return DecodeOutcome::Malformed("nested_response_envelope");
    }
    if obj.contains_key("schema_version") {
        return decode_payload_object(node, flags);
    }
    match (obj.get("content"), obj.get("structuredContent")) {
        (Some(content), Some(structured)) => decode_both_views(content, structured, flags),
        (Some(content), None) => decode_content_value(content, flags),
        (None, Some(structured)) => decode_payload_object(structured, flags),
        (None, None) => DecodeOutcome::NotLoadSkill,
    }
}

fn decode_both_views(
    content: &Value,
    structured: &Value,
    flags: &mut ResponseFlags,
) -> DecodeOutcome {
    inspect_flags(structured, flags);
    let from_content = decode_content_value(content, flags);
    let from_structured = decode_payload_object(structured, flags);
    match (from_content, from_structured) {
        (DecodeOutcome::Payload(left), DecodeOutcome::Payload(right)) if left == right => {
            DecodeOutcome::Payload(left)
        }
        (DecodeOutcome::ErrorEnvelope, DecodeOutcome::ErrorEnvelope) => {
            DecodeOutcome::ErrorEnvelope
        }
        (DecodeOutcome::Malformed(diag), _) => DecodeOutcome::Malformed(diag),
        _ => {
            flags.ranged_or_partial = merge_flag(flags.ranged_or_partial, Some(true));
            set_diag(flags, "conflicting_mcp_views");
            DecodeOutcome::Malformed("conflicting_mcp_views")
        }
    }
}

fn decode_content_value(content: &Value, flags: &mut ResponseFlags) -> DecodeOutcome {
    match content.as_array() {
        Some(items) => decode_content_array(items, flags),
        None => {
            set_diag(flags, "malformed_mcp_content");
            DecodeOutcome::Malformed("malformed_mcp_content")
        }
    }
}

fn decode_content_array(items: &[Value], flags: &mut ResponseFlags) -> DecodeOutcome {
    for item in items {
        inspect_flags(item, flags);
    }
    if items.len() != 1 {
        set_diag(flags, "unexpected_mcp_content_count");
        return DecodeOutcome::Malformed("unexpected_mcp_content_count");
    }
    let Some(item) = items.first().and_then(Value::as_object) else {
        set_diag(flags, "malformed_mcp_content_item");
        return DecodeOutcome::Malformed("malformed_mcp_content_item");
    };
    if ["result", "output", "content", "structuredContent"]
        .iter()
        .any(|k| item.contains_key(*k))
    {
        return DecodeOutcome::Malformed("ambiguous_mcp_content_item");
    }
    if item.get("type").and_then(Value::as_str) != Some("text") {
        return DecodeOutcome::NotLoadSkill;
    }
    let Some(text) = item.get("text").and_then(Value::as_str) else {
        set_diag(flags, "missing_mcp_content_text");
        return DecodeOutcome::Malformed("missing_mcp_content_text");
    };
    match serde_json::from_str::<Value>(text) {
        Ok(parsed) => decode_payload_object(&parsed, flags),
        Err(_) => {
            set_diag(flags, "malformed_mcp_text_json");
            DecodeOutcome::Malformed("malformed_mcp_text_json")
        }
    }
}

fn is_known_error_envelope(obj: &Map<String, Value>) -> bool {
    obj.get("schema_version").and_then(Value::as_str) == Some("1")
        && obj
            .get("error")
            .and_then(Value::as_object)
            .and_then(|err| err.get("code"))
            .and_then(Value::as_str)
            .is_some_and(|code| KNOWN_ERROR_CODES.contains(&code))
}

fn decode_payload_object(value: &Value, flags: &mut ResponseFlags) -> DecodeOutcome {
    inspect_flags(value, flags);
    let Some(obj) = value.as_object() else {
        set_diag(flags, "malformed_load_payload");
        return DecodeOutcome::Malformed("malformed_load_payload");
    };
    if ["structuredContent", "result", "output"]
        .iter()
        .any(|k| obj.contains_key(*k))
    {
        return DecodeOutcome::Malformed("ambiguous_load_payload");
    }
    if is_known_error_envelope(obj) {
        flags.is_error = true;
        return DecodeOutcome::ErrorEnvelope;
    }
    if obj.get("error").is_some_and(|err| !err.is_null()) {
        flags.is_error = true;
        set_diag(flags, "unrecognized_error_payload");
        return DecodeOutcome::Malformed("unrecognized_error_payload");
    }
    if !obj.contains_key("next_offset") {
        set_diag(flags, "missing_next_offset");
        return DecodeOutcome::Malformed("missing_next_offset");
    }
    match serde_json::from_value::<RawLoadPayload>(value.clone()) {
        Ok(raw) => DecodeOutcome::Payload(Box::new(McpLoadPayload::from(raw))),
        Err(_) => {
            set_diag(flags, "malformed_load_payload");
            DecodeOutcome::Malformed("malformed_load_payload")
        }
    }
}
