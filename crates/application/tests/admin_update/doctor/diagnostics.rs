use super::*;
use crate::fixtures::make_skill_record;
use skill_issue_application::admin::doctor::DuplicateSkillDiagnostic;
use skill_issue_application::ports::SkillIssueRecord;
use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};

fn auth_breaker(open_until_ms: i64) -> BreakerState {
    BreakerState {
        mode: BreakerMode::Open,
        open_until_ms,
        trip_origin: Some(TripOrigin::Auth),
        ..BreakerState::closed()
    }
}

#[test]
fn read_only_doctor_reports_auth_open_without_posting() -> Result<(), String> {
    // Arrange
    let h = DoctorHarness::new(ProbeMode::Noul, ScorerWireOutcome::Timeout)?;
    h.store.breakers.set(FIRST.into(), auth_breaker(1_001));

    // Act
    let output = h.readiness();

    // Assert
    assert!(matches!(output, Err(ApplicationError::ScorerAuthFailed(_))));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn read_only_doctor_succeeds_once_auth_cooldown_expires() -> Result<(), String> {
    // Arrange
    let h = DoctorHarness::new(ProbeMode::Noul, ScorerWireOutcome::Timeout)?;
    h.store.breakers.set(FIRST.into(), auth_breaker(1_000));

    // Act
    let report = h.readiness().map_err(|err| err.to_string())?;

    // Assert
    assert_eq!(report.probe_status, ProbeStatus::NotRun);
    assert_eq!(report.posts_sent, 0);
    Ok(())
}

#[test]
fn auth_open_probes_fail_before_claiming_a_lease() -> Result<(), String> {
    // Arrange
    let h = DoctorHarness::new(ProbeMode::Noul, ScorerWireOutcome::Timeout)?;
    h.store.breakers.set(FIRST.into(), auth_breaker(1_001));
    h.store.probe_replies.set((FIRST.into(), 1_000), None);

    // Act
    let output = h.run("auth-open", false, None);

    // Assert
    assert!(matches!(output, Err(ApplicationError::ScorerAuthFailed(_))));
    assert!(h.store.claim_probe_calls.borrow().is_empty());
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

fn issue(scope: &str, path: &str, code: SkillIssueCode) -> SkillIssueRecord {
    SkillIssueRecord {
        scope_root_id: scope.into(),
        path: path.into(),
        skill_id: Some("formatter".into()),
        severity: SkillIssueSeverity::Error,
        code,
        message: "Duplicate skill ID".into(),
        pre_image_sha256: "a".repeat(64),
    }
}

#[test]
fn duplicate_reports_use_the_active_winner_only_for_its_own_scope() -> Result<(), String> {
    // Arrange
    let mut h = DoctorHarness::new(ProbeMode::Noul, ScorerWireOutcome::Timeout)?;
    h.cfg.global_root_present = true;
    let mut winner = make_skill_record("formatter", "Formats source");
    winner.key.scope_root_id = "local".into();
    winner.rel_path = "first/SKILL.md".into();
    h.store.skills.replace(vec![winner]);
    let duplicate = SkillIssueCode::DuplicateSkillId;
    h.store.issues.replace(vec![
        issue("local", "second/SKILL.md", duplicate),
        issue("external", "third/SKILL.md", duplicate),
    ]);

    // Act
    let report = h.readiness().map_err(|err| err.to_string())?;

    // Assert
    assert_eq!(
        report.duplicate_skill_ids,
        [
            DuplicateSkillDiagnostic {
                code: "DUPLICATE_SKILL_ID",
                scope_root_id: "external".into(),
                skill_id: "formatter".into(),
                paths: vec!["third/SKILL.md".into()],
            },
            DuplicateSkillDiagnostic {
                code: "DUPLICATE_SKILL_ID",
                scope_root_id: "local".into(),
                skill_id: "formatter".into(),
                paths: vec!["first/SKILL.md".into(), "second/SKILL.md".into()],
            },
        ]
    );
    assert_eq!(
        report.readiness_warnings,
        [DoctorReadinessWarning::DuplicateSkillId]
    );
    Ok(())
}

#[test]
fn explicit_choice_mode_runs_without_probe_flag_or_strict_mode() -> Result<(), String> {
    // Arrange
    let h = DoctorHarness::new(ProbeMode::Choice, MockScorer::choice_single(0, 5000, 1000))?;
    h.store.permit(FIRST, doctor("explicit"), 1, 1, 1_000);
    let request = DoctorRequest {
        project_root: PROJECT_ROOT.into(),
        operation_id: "explicit".into(),
        strict: false,
        probe_scorer: false,
        probe_mode: Some(ProbeMode::Choice),
    };

    // Act
    let report = run_doctor(&h.deps(), &request).map_err(|err| err.to_string())?;

    // Assert
    assert_eq!(report.probe_status, ProbeStatus::Ok(ProbeMode::Choice));
    assert_eq!(report.posts_sent, 1);
    Ok(())
}
