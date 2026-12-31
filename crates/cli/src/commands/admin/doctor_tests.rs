use skill_issue_harness::HarnessId;
use skill_issue_setup::io::{DetectedFile, Detection};

use super::*;

#[test]
fn project_only_installation_is_detected_and_ready() {
    // Arrange
    let detection = Detection {
        harness: HarnessId::Codex,
        project: vec![DetectedFile {
            path: ".codex/hooks.json".into(),
            exists: true,
            configured: true,
            diagnostic: None,
        }],
        user: vec![],
        divergent_skill_roots: vec![],
        project_diagnostic: None,
        user_diagnostic: None,
    };

    // Act
    let readiness = harness_json(&readiness(&detection));

    // Assert
    assert_eq!(
        readiness,
        json!({
            "harness_id":"codex",
            "detected":true,
            "installed":true,
            "scope":"project",
            "divergent_skill_roots":[],
            "remediation_hint":null,
        })
    );
}

#[test]
fn unavailable_runtime_reports_the_probe_as_unattempted() {
    // Arrange
    let failure = Failure::new(5, "PERMISSION_DENIED", "Operation denied");

    // Act
    let report = unavailable_report(&failure);

    // Assert
    assert_eq!(report["schema_version"], "1");
    assert_eq!(report["store_healthy"], Value::Null);
    assert_eq!(report["posts_sent"], 0);
    assert_eq!(
        report["probe"],
        json!({"status":"not_run","reason":"PERMISSION_DENIED"})
    );
}
