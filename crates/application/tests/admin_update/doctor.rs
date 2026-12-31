use skill_issue_application::ApplicationError;
use skill_issue_application::admin::{
    DoctorDeps, DoctorReadinessWarning, DoctorReport, DoctorRequest, HarnessReadinessRecord,
    ProbeStatus, run_doctor,
};
use skill_issue_application::ports::{
    DoctorProbeRequest, ProbeMode, ScorerWireOutcome, SystemOneEndpointConfig,
};
use skill_issue_domain::breaker::{BreakerMode, BreakerState, TripOrigin};

use crate::fixtures::memory_store::{
    MemoryStore,
    routes::{FIRST, SECOND, doctor},
};
use crate::fixtures::mock_scorer::MockScorer;
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{PROJECT_ROOT, SYNTHETIC_SECRET};

struct DoctorHarness {
    store: MemoryStore,
    scorer: MockScorer,
    cfg: StaticConfig,
    clock: FixedClock,
}

mod admission;
mod diagnostics;
mod hosts;
mod wire;

#[test]
fn doctor_reports_a_missing_global_root_with_remediation() -> Result<(), String> {
    // Arrange
    let harness = DoctorHarness::new(ProbeMode::Noul, ScorerWireOutcome::Timeout)?;

    // Act
    let report = harness.readiness().map_err(|err| err.to_string())?;

    // Assert
    assert!(!report.global_root_present);
    assert_eq!(
        report.readiness_warnings,
        [DoctorReadinessWarning::MissingGlobalRoot]
    );
    assert_eq!(
        report.remediation_hints,
        ["Create ~/.agents as the unified global skill root."]
    );
    Ok(())
}

#[test]
fn doctor_aggregates_read_only_harness_root_divergence() -> Result<(), String> {
    // Arrange
    let mut harness = DoctorHarness::new(ProbeMode::Noul, ScorerWireOutcome::Timeout)?;
    harness.cfg.global_root_present = true;
    let detected = HarnessReadinessRecord {
        harness_id: "codex".into(),
        scope: "user".into(),
        detected: true,
        installed: true,
        divergent_skill_roots: vec!["~/.codex/skills".into(), "~/.codex/skills".into()],
        remediation_hint: Some("skill-issue library isolate".into()),
    };

    // Act
    let mut report = harness.readiness().map_err(|err| err.to_string())?;
    report.set_harness_readiness(vec![detected.clone()]);

    // Assert
    assert!(report.global_root_present);
    assert_eq!(report.harnesses, [detected]);
    assert_eq!(report.divergent_skill_roots, ["~/.codex/skills"]);
    assert_eq!(
        report.readiness_warnings,
        [DoctorReadinessWarning::DivergentSkillRoot]
    );
    assert_eq!(report.remediation_hints, ["skill-issue library isolate"]);
    Ok(())
}

#[test]
fn audit_endpoint_rejects_invalid_bracketed_ipv6() {
    let result = SystemOneEndpointConfig::validate_new("https://[abc]", "systemone-2026-10", None);

    assert!(matches!(
        result,
        Err(ApplicationError::ScorerConfigInvalid(_))
    ));
}

#[test]
fn equivalent_ipv6_forms_share_endpoint_identity() -> Result<(), String> {
    let expanded = SystemOneEndpointConfig::validate_new(
        "HTTPS://[2001:0DB8:0:0:0:0:0:1]:443",
        "systemone-2026-10",
        None,
    )
    .map_err(|error| error.to_string())?;

    let compressed =
        SystemOneEndpointConfig::validate_new("https://[2001:db8::1]", "systemone-2026-10", None)
            .map_err(|error| error.to_string())?;

    assert_eq!(
        expanded.canonical_identity(),
        compressed.canonical_identity()
    );
    assert_eq!(expanded.request_url(), "https://[2001:db8::1]");
    Ok(())
}

impl DoctorHarness {
    fn new(mode: ProbeMode, outcome: ScorerWireOutcome) -> Result<Self, String> {
        let scorer = MockScorer::default();
        scorer.set_probe(mode, outcome);
        Ok(Self {
            store: MemoryStore::healthy_empty(),
            scorer,
            cfg: StaticConfig::valid()?,
            clock: FixedClock::at(1_000),
        })
    }

    fn deps(&self) -> DoctorDeps<'_> {
        DoctorDeps {
            store: &self.store,
            scorer: &self.scorer,
            config: &self.cfg,
            clock: &self.clock,
        }
    }

    fn readiness(&self) -> Result<DoctorReport, ApplicationError> {
        run_doctor(
            &self.deps(),
            &DoctorRequest {
                project_root: PROJECT_ROOT.into(),
                operation_id: "readiness".into(),
                strict: false,
                probe_scorer: false,
                probe_mode: None,
            },
        )
    }

    fn run(
        &self,
        op_id: &str,
        strict: bool,
        mode: Option<ProbeMode>,
    ) -> Result<DoctorReport, ApplicationError> {
        run_doctor(
            &self.deps(),
            &DoctorRequest {
                project_root: PROJECT_ROOT.into(),
                operation_id: op_id.into(),
                strict,
                probe_scorer: true,
                probe_mode: mode,
            },
        )
    }
}

#[test]
fn floating_latest_model_pin_fails_fast() {
    let bad =
        SystemOneEndpointConfig::validate_new("https://scorer.example.com", "gpt-latest", None);

    assert!(matches!(
        bad,
        Err(ApplicationError::ScorerModelPinMissing(_))
    ));
}

#[test]
fn endpoint_debug_omits_api_key() -> Result<(), String> {
    let ep = SystemOneEndpointConfig::validate_new(
        "https://scorer.example.com",
        "systemone-2026-10",
        Some(SYNTHETIC_SECRET),
    )
    .map_err(|e| e.to_string())?;
    let req = DoctorProbeRequest {
        endpoint: ep.clone(),
        mode: ProbeMode::Noul,
        deadline_ms: 5_000,
        fence: skill_issue_application::ports::BreakerFence::capture(&BreakerState::closed()),
        permit: skill_issue_domain::governor::CommittedPermit {
            id: 1,
            scope: skill_issue_domain::governor::OperationScope::DoctorProbe {
                operation_id: "debug".into(),
            },
            charged_ms: 1_000,
            consumed: true,
        },
        allow_auth: true,
    };

    let ep_dbg = format!("{ep:?}");
    let req_dbg = format!("{req:?}");

    assert!(!ep_dbg.contains(SYNTHETIC_SECRET));
    assert!(!req_dbg.contains(SYNTHETIC_SECRET));
    assert!(req_dbg.contains("[REDACTED]"));
    Ok(())
}

#[test]
fn endpoint_rejects_hostless_url_with_port() {
    let bad = SystemOneEndpointConfig::validate_new(
        "https://:8080/v1/systemone",
        "systemone-2026-10",
        None,
    );

    assert!(matches!(bad, Err(ApplicationError::ScorerConfigInvalid(_))));
}

#[test]
fn endpoint_canonicalizes_scheme_host_and_default_port() -> Result<(), String> {
    let a = SystemOneEndpointConfig::validate_new(
        "HTTPS://SCORER.Example.COM:443",
        "systemone-2026-10",
        None,
    )
    .map_err(|e| e.to_string())?;
    let b = SystemOneEndpointConfig::validate_new(
        "https://scorer.example.com/",
        "systemone-2026-10",
        None,
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(a.canonical_identity(), b.canonical_identity());
    Ok(())
}

#[test]
fn doctor_noul_404_sends_strictly_one_post_and_warns_non_strict() -> Result<(), String> {
    let h = DoctorHarness::new(
        ProbeMode::Noul,
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    )?;

    h.store.permit(FIRST, doctor("doc-1"), 1, 1, 1_000);
    let report = h.run("doc-1", false, None).map_err(|e| e.to_string())?;

    assert_eq!(report.posts_sent, 1);
    assert_eq!(h.scorer.total_posts(), 1);
    assert_eq!(
        report.probe_status,
        ProbeStatus::NoulUnsupported { status: 404 }
    );
    Ok(())
}

#[test]
fn doctor_choice_unsupported_returns_distinct_reason() -> Result<(), String> {
    let h = DoctorHarness::new(
        ProbeMode::Choice,
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no choice".into(),
        },
    )?;

    h.store.permit(FIRST, doctor("doc-choice-404"), 1, 1, 1_000);
    let report = h
        .run("doc-choice-404", false, Some(ProbeMode::Choice))
        .map_err(|e| e.to_string())?;

    assert_eq!(report.posts_sent, 1);
    assert_eq!(h.scorer.total_posts(), 1);
    assert!(matches!(
        report.probe_status,
        ProbeStatus::Degraded {
            reason: "choice_unsupported",
            ..
        }
    ));
    Ok(())
}

#[test]
fn doctor_strict_fails_on_noul_unsupported() -> Result<(), String> {
    let h = DoctorHarness::new(
        ProbeMode::Noul,
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    )?;

    h.store.permit(FIRST, doctor("doc-strict"), 1, 1, 1_000);
    let res = h.run("doc-strict", true, None);

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "noul_unsupported"
    ));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn doctor_unhealthy_store_skips_probe_with_zero_posts() -> Result<(), String> {
    let h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 5_000))?;
    *h.store.wal_and_fts_ok.borrow_mut() = false;

    let report = h
        .run("doc-bad-db", false, None)
        .map_err(|e| e.to_string())?;

    assert!(!report.store_healthy);
    assert_eq!(report.probe_status, ProbeStatus::SkippedUnhealthyStore);
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn doctor_transport_open_breaker_warns_non_strict_fails_strict() -> Result<(), String> {
    let h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 5_000))?;
    let ep = h.cfg.endpoint.clone().map_err(|e| e.to_string())?;
    h.store.breakers.set(
        ep.canonical_identity().to_string(),
        BreakerState {
            mode: BreakerMode::Open,
            epoch: 2,
            consecutive_failures: 3,
            opened_at_ms: Some(1_000),
            open_until_ms: 61_000,
            retry_until_ms: 0,
            trip_origin: Some(TripOrigin::Transport),
        },
    );

    h.store.probe_replies.set((FIRST.into(), 1_000), None);
    let warn = h.run("doc-br-1", false, None).map_err(|e| e.to_string())?;
    let fail = h.run("doc-br-2", true, None);

    assert!(matches!(
        warn.probe_status,
        ProbeStatus::Degraded {
            reason: "breaker_open",
            ..
        }
    ));
    assert!(matches!(
        fail,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "breaker_open"
    ));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn doctor_explicit_choice_probe_sends_single_choice_post() -> Result<(), String> {
    let h = DoctorHarness::new(
        ProbeMode::Choice,
        MockScorer::choice_single(0, 5_000, 1_000),
    )?;

    h.store.permit(FIRST, doctor("doc-ch"), 1, 1, 1_000);
    let report = h
        .run("doc-ch", true, Some(ProbeMode::Choice))
        .map_err(|e| e.to_string())?;

    assert_eq!(report.posts_sent, 1);
    assert_eq!(h.scorer.last_probe_mode(), Some(ProbeMode::Choice));
    assert_eq!(report.probe_status, ProbeStatus::Ok(ProbeMode::Choice));
    Ok(())
}

#[test]
fn doctor_fails_fast_when_endpoint_missing_even_with_scorer_disabled() -> Result<(), String> {
    let mut h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 5_000))?;
    h.cfg.global.scorer_enabled = false;
    h.cfg.endpoint = Err(ApplicationError::ScorerConfigInvalid("missing url".into()));

    let outcome = h.run("doc-offline-missing", false, None);

    assert!(matches!(
        outcome,
        Err(ApplicationError::ScorerConfigInvalid(_))
    ));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn doctor_429_overflow_surfaces_bounded_code_without_raw_header() -> Result<(), String> {
    let raw = "999999999999999999999999999999";
    let h = DoctorHarness::new(
        ProbeMode::Noul,
        ScorerWireOutcome::Http429 {
            retry_after_raw: Some(raw.into()),
        },
    )?;

    h.store.permit(FIRST, doctor("doc-429-ovf"), 1, 1, 1_000);
    let report = h
        .run("doc-429-ovf", false, None)
        .map_err(|e| e.to_string())?;

    assert_eq!(
        report.probe_status,
        ProbeStatus::Degraded {
            reason: "rate_limited",
            detail: "HTTP 429 during doctor probe (retry_after_overflow_saturated)".into(),
        }
    );
    Ok(())
}

#[test]
fn doctor_429_malformed_retry_after_date_does_not_report_overflow() -> Result<(), String> {
    let h = DoctorHarness::new(
        ProbeMode::Noul,
        ScorerWireOutcome::Http429 {
            retry_after_raw: Some("not-a-valid-http-date".into()),
        },
    )?;

    h.store
        .permit(FIRST, doctor("doc-429-bad-date"), 1, 1, 1_000);
    let report = h
        .run("doc-429-bad-date", false, None)
        .map_err(|e| e.to_string())?;

    assert_eq!(
        report.probe_status,
        ProbeStatus::Degraded {
            reason: "rate_limited",
            detail: "HTTP 429 during doctor probe".into(),
        }
    );
    Ok(())
}
