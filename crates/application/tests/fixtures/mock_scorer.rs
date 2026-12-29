//! Deterministic in-memory `SystemOneScorerPort` fake recording calls and payloads.

use std::cell::RefCell;
use std::collections::VecDeque;

use skill_issue_application::ports::{
    ChoiceGroupRequest, DoctorProbeRequest, NoulChunkRequest, ProbeMode, ScorerChunkResult,
    ScorerWireOutcome, SystemOneScorerPort,
};
use skill_issue_domain::governor::CachedObservation;

#[derive(Default)]
pub struct MockScorer {
    pub noul_queue: RefCell<VecDeque<ScorerWireOutcome>>,
    pub choice_queue: RefCell<VecDeque<ScorerWireOutcome>>,
    pub probe_queue: RefCell<VecDeque<ScorerWireOutcome>>,
    pub noul_calls: RefCell<Vec<NoulChunkRequest>>,
    pub choice_calls: RefCell<Vec<ChoiceGroupRequest>>,
    pub probe_calls: RefCell<Vec<DoctorProbeRequest>>,
}

impl MockScorer {
    pub fn total_posts(&self) -> usize {
        self.noul_calls.borrow().len()
            + self.choice_calls.borrow().len()
            + self.probe_calls.borrow().len()
    }

    pub fn last_probe_mode(&self) -> Option<ProbeMode> {
        self.probe_calls.borrow().last().map(|p| p.mode)
    }

    pub fn score_single(handle: u32, score_bps: u16) -> ScorerWireOutcome {
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle,
                score_bps,
                group_id: 0,
                none_bps: None,
            }],
        })
    }

    pub fn choice_single(handle: u32, score_bps: u16, none_bps: u16) -> ScorerWireOutcome {
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle,
                score_bps,
                group_id: 0,
                none_bps: Some(none_bps),
            }],
        })
    }
}

impl SystemOneScorerPort for MockScorer {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        self.noul_calls.borrow_mut().push(req.clone());
        self.noul_queue
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| ScorerWireOutcome::Transport("no queued noul response".into()))
    }

    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.choice_calls.borrow_mut().push(req.clone());
        self.choice_queue
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| ScorerWireOutcome::Transport("no queued choice response".into()))
    }

    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome {
        self.probe_calls.borrow_mut().push(req.clone());
        self.probe_queue
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| ScorerWireOutcome::Transport("no queued probe response".into()))
    }
}
