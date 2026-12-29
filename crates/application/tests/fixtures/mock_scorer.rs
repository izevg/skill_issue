//! Keyed deterministic `SystemOneScorerPort` fake (fails explicitly on unkeyed calls).

use std::cell::RefCell;
use std::collections::BTreeMap;

use skill_issue_application::ports::{
    CacheLookupError, ChoiceGroupRequest, DoctorProbeRequest, NoulChunkRequest, ProbeMode,
    ScorerCachePort, ScorerChunkResult, ScorerPhaseDriver, ScorerWireOutcome, SystemOneScorerPort,
    drive_serial_phase,
};
use skill_issue_domain::governor::{AbstractCacheKey, CacheBatch, CachedObservation};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum WireKey {
    Noul(Vec<u32>),
    Choice(u32, Vec<u32>),
    Probe(u8),
}

impl WireKey {
    pub fn probe(mode: ProbeMode) -> Self {
        Self::Probe(u8::from(mode == ProbeMode::Choice))
    }
}

#[derive(Default)]
pub struct MockScorer {
    pub routes: RefCell<BTreeMap<WireKey, ScorerWireOutcome>>,
    pub noul_calls: RefCell<Vec<NoulChunkRequest>>,
    pub choice_calls: RefCell<Vec<ChoiceGroupRequest>>,
    pub start_initial_window: RefCell<bool>,
    pub probe_calls: RefCell<Vec<DoctorProbeRequest>>,
}

impl MockScorer {
    pub fn set_noul(&self, handles: Vec<u32>, outcome: ScorerWireOutcome) {
        self.routes
            .borrow_mut()
            .insert(WireKey::Noul(handles), outcome);
    }

    pub fn set_choice(&self, group_id: u32, handles: Vec<u32>, outcome: ScorerWireOutcome) {
        self.routes
            .borrow_mut()
            .insert(WireKey::Choice(group_id, handles), outcome);
    }

    pub fn set_probe(&self, mode: ProbeMode, outcome: ScorerWireOutcome) {
        self.routes
            .borrow_mut()
            .insert(WireKey::probe(mode), outcome);
    }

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

    fn lookup(&self, key: WireKey) -> ScorerWireOutcome {
        let routes = self.routes.borrow();
        assert!(
            routes.contains_key(&key),
            "unregistered scorer fixture route {key:?}"
        );
        routes[&key].clone()
    }
}

impl SystemOneScorerPort for MockScorer {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        self.noul_calls.borrow_mut().push(req.clone());
        let handles: Vec<u32> = req.candidates.iter().map(|c| c.handle).collect();
        self.lookup(WireKey::Noul(handles))
    }

    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.choice_calls.borrow_mut().push(req.clone());
        let handles: Vec<u32> = req.candidates.iter().map(|c| c.handle).collect();
        self.lookup(WireKey::Choice(req.group_id, handles))
    }

    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome {
        self.probe_calls.borrow_mut().push(req.clone());
        self.lookup(WireKey::probe(req.mode))
    }
    fn drive_phase(&self, driver: &mut dyn ScorerPhaseDriver, parallelism: usize) {
        let concurrent = *self.start_initial_window.borrow() && parallelism == 2;
        let started: Vec<_> = (0..2)
            .filter(|_| concurrent)
            .map_while(|_| driver.next_post())
            .collect();
        started
            .into_iter()
            .for_each(|post| driver.observe(post.permit_id(), post.dispatch(self)));
        drive_serial_phase(self, driver, parallelism);
    }
}

#[derive(Default)]
pub struct MemoryCache {
    pub entries: RefCell<Vec<CacheBatch>>,
    pub get_calls: RefCell<usize>,
    pub put_calls: RefCell<usize>,
    pub fail_reads: RefCell<bool>,
}

impl ScorerCachePort for MemoryCache {
    fn get_cached_batch(
        &self,
        key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError> {
        *self.get_calls.borrow_mut() += 1;
        (!*self.fail_reads.borrow())
            .then_some(())
            .ok_or_else(|| CacheLookupError {
                detail: "corrupt cache".into(),
            })?;
        Ok(self
            .entries
            .borrow()
            .iter()
            .find(|b| b.key == *key)
            .cloned())
    }

    fn put_cached_batch(&self, batch: &CacheBatch) -> Result<(), CacheLookupError> {
        *self.put_calls.borrow_mut() += 1;
        self.entries.borrow_mut().push(batch.clone());
        Ok(())
    }
}

pub struct NoulCallback<'a> {
    pub scorer: &'a MockScorer,
    pub before_reply: &'a dyn Fn(&NoulChunkRequest),
}

impl SystemOneScorerPort for NoulCallback<'_> {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        (self.before_reply)(req);
        self.scorer.score_noul_chunk(req)
    }

    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.scorer.score_choice_group(req)
    }

    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome {
        self.scorer.probe_endpoint(req)
    }
}
