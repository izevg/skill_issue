use skill_issue_application::ApplicationError;
use skill_issue_application::admin::{
    DoctorDeps, DoctorReport, DoctorRequest, ProbeStatus, run_doctor,
};
use skill_issue_application::ports::{ProbeMode, ScorerWireOutcome, SystemOneEndpointConfig};

use crate::fixtures::PROJECT_ROOT;
use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::mock_scorer::MockScorer;
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};

struct DoctorHarness {
    store: MemoryStore,
    scorer: MockScorer,
    cfg: StaticConfig,
    clock: FixedClock,
}

impl DoctorHarness {
    fn new(queued: ScorerWireOutcome) -> Result<Self, String> {
        let scorer = MockScorer::default();
        scorer.probe_queue.borrow_mut().push_back(queued);
        Ok(Self {
            store: MemoryStore::default(),
            scorer,
            cfg: StaticConfig::valid()?,
            clock: FixedClock::at(1_000),
        })
    }

    fn run(&self, strict: bool, mode: Option<ProbeMode>) -> Result<DoctorReport, ApplicationError> {
        let deps = DoctorDeps {
            store: &self.store,
            scorer: &self.scorer,
            config: &self.cfg,
            clock: &self.clock,
        };
        run_doctor(
            &deps,
            &DoctorRequest {
                project_root: PROJECT_ROOT.into(),
                operation_id: "doc-1".into(),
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
fn doctor_noul_404_sends_strictly_one_post_and_warns_non_strict() -> Result<(), String> {
    let h = DoctorHarness::new(ScorerWireOutcome::Unsupported {
        status: 404,
        detail: "no noul".into(),
    })?;

    let report = h.run(false, None).map_err(|e| e.to_string())?;

    assert_eq!(report.posts_sent, 1);
    assert_eq!(h.scorer.total_posts(), 1);
    assert_eq!(
        report.probe_status,
        ProbeStatus::NoulUnsupported { status: 404 }
    );
    Ok(())
}

#[test]
fn doctor_strict_fails_on_noul_unsupported() -> Result<(), String> {
    let h = DoctorHarness::new(ScorerWireOutcome::Unsupported {
        status: 404,
        detail: "no noul".into(),
    })?;

    let res = h.run(true, None);

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "noul_unsupported"
    ));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn doctor_explicit_choice_probe_sends_single_choice_post() -> Result<(), String> {
    let h = DoctorHarness::new(MockScorer::choice_single(0, 5_000, 1_000))?;

    let report = h
        .run(true, Some(ProbeMode::Choice))
        .map_err(|e| e.to_string())?;

    assert_eq!(report.posts_sent, 1);
    assert_eq!(h.scorer.last_probe_mode(), Some(ProbeMode::Choice));
    assert_eq!(report.probe_status, ProbeStatus::Ok(ProbeMode::Choice));
    Ok(())
}
