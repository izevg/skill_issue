use serde_json::{Value, json};
use skill_issue_application::ApplicationError as App;
use skill_issue_domain::retrieval::redact_secrets;

/// Serialize trusted error codes with public messages rather than port diagnostics.
pub fn error_envelope(error: &App) -> Value {
    let (code, message, retryable) = classification(error);
    let details = match error {
        App::OverlayRecovery {
            backup_id,
            refresh,
            restore,
        } => json!({
            "rolled_back": false,
            "recovery_backup_id": backup_id,
            "refresh_error": classification(refresh).0,
            "rollback_error": classification(restore).0,
        }),
        App::AmbiguousResource { candidates, .. } => {
            let candidates: Vec<_> = candidates
                .iter()
                .map(|path| redact_secrets(path, &[]))
                .collect();
            json!({ "candidates": candidates })
        }
        App::ScorerUnavailable { reason, .. } => json!({ "reason": scorer_reason(reason) }),
        _ => json!({}),
    };
    json!({
        "schema_version": "1",
        "error": { "code": code, "message": message, "retryable": retryable, "details": details }
    })
}

fn classification(error: &App) -> (&'static str, &'static str, bool) {
    if let Some(result) = scorer(error) {
        return result;
    }
    match error {
        App::ContainmentDenied { code, .. } => containment(code),
        App::SkillNotFound(_) => ("SKILL_NOT_FOUND", "Skill was not found", false),
        App::ResourceNotFound(_) => ("RESOURCE_NOT_FOUND", "Resource was not found", false),
        App::AmbiguousResource { .. } => (
            "AMBIGUOUS_RESOURCE",
            "Multiple resources match the section",
            false,
        ),
        App::InvalidArgs(_) | App::Domain(_) => ("INVALID_ARGS", "Invalid tool arguments", false),
        App::FingerprintMismatch(_) => {
            ("FINGERPRINT_MISMATCH", "Content fingerprint changed", false)
        }
        App::SessionBindingConflict(_) => (
            "SESSION_BINDING_CONFLICT",
            "Session binding could not be verified",
            false,
        ),
        _ => storage(error),
    }
}

fn scorer(error: &App) -> Option<(&'static str, &'static str, bool)> {
    Some(match error {
        App::ScorerAuthFailed(_) => ("SCORER_AUTH_FAILED", "Scorer authentication failed", false),
        App::ScorerUnavailable { .. } => ("SCORER_UNAVAILABLE", "Scorer is unavailable", true),
        App::ScorerConfigInvalid(_) => (
            "SCORER_CONFIG_INVALID",
            "Scorer configuration is invalid",
            false,
        ),
        App::ScorerModelPinMissing(_) => (
            "SCORER_MODEL_PIN_MISSING",
            "Scorer model pin is missing or invalid",
            false,
        ),
        App::ScorerTransportPolicyDenied(_) => (
            "SCORER_TRANSPORT_POLICY_DENIED",
            "Scorer transport was denied",
            false,
        ),
        App::PrivacyPolicyBlocked(_) => (
            "PRIVACY_POLICY_BLOCKED",
            "Outbound context was denied",
            false,
        ),
        _ => return None,
    })
}

fn storage(error: &App) -> (&'static str, &'static str, bool) {
    match error {
        App::OverlayRecovery { .. } => (
            "OVERLAY_RECOVERY_REQUIRED",
            "Overlay recovery requires operator action",
            false,
        ),
        App::StoreUnavailable(_) => ("STORE_BUSY", "State store is unavailable", true),
        App::StoreCorrupt(_) => ("STORE_CORRUPT", "State store integrity check failed", false),
        App::PreImageMismatch(_) => ("PRE_IMAGE_MISMATCH", "Original content changed", false),
        App::PostImageMismatch(_) => (
            "POST_IMAGE_MISMATCH",
            "Written content failed verification",
            false,
        ),
        App::GuardedWriteRequired(_) => (
            "GUARDED_WRITE_REQUIRED",
            "Guarded replacement is required",
            false,
        ),
        _ => ("INTERNAL_ERROR", "Operation failed", false),
    }
}

fn containment(code: &str) -> (&'static str, &'static str, bool) {
    let code = match code {
        "PATH_TRAVERSAL" => "PATH_TRAVERSAL",
        "SYMLINK_ESCAPE" => "SYMLINK_ESCAPE",
        "SYMLINK_LOOP" => "SYMLINK_LOOP",
        "DEPTH_EXCEEDED" => "DEPTH_EXCEEDED",
        "PERMISSION_DENIED" => "PERMISSION_DENIED",
        "INVALID_FILE_TYPE" => "INVALID_FILE_TYPE",
        _ => "INTERNAL_ERROR",
    };
    (code, "Resource access denied", false)
}

fn scorer_reason(reason: &str) -> &'static str {
    [
        "invocation_budget",
        "noul_unsupported",
        "transport",
        "breaker_open",
        "timeout",
        "bad_response",
    ]
    .into_iter()
    .find(|known| *known == reason)
    .unwrap_or("unavailable")
}
