//! Keyed deterministic `SystemOneScorerPort` and `ScorerCachePort` fakes.

use std::cell::RefCell;
use std::collections::BTreeMap;

use skill_issue_application::ports::{
    CacheLookupError, ChoiceGroupRequest, DoctorProbeRequest, NoulChunkRequest, ProbeMode,
    ScorerCachePort, ScorerChunkResult, ScorerWireOutcome, SystemOneScorerPort,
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
        self.routes.borrow().get(&key).cloned().unwrap_or_else(|| {
            ScorerWireOutcome::Transport(format!("unregistered scorer fixture route {key:?}"))
        })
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
}

#[derive(Default)]
pub struct MemoryCache {
    pub entries: RefCell<BTreeMap<String, Result<CacheBatch, CacheLookupError>>>,
    pub get_calls: RefCell<usize>,
    pub put_calls: RefCell<usize>,
}

impl ScorerCachePort for MemoryCache {
    fn batch_key_digest(&self, key: &AbstractCacheKey) -> String {
        format!(
            "v2:{}:{}:{}:{}:{}:{}:{}:{:?}",
            key.endpoint_key,
            key.model_pin,
            key.policy_revision,
            key.scope_digest,
            key.catalog_fingerprint,
            key.mode,
            key.rendered_state,
            key.authorized_request_bodies
        )
    }

    fn hash_topic_token(&self, scope_key: &str, token: &str) -> String {
        format!("t1:{scope_key}#{token}")
    }

    fn get_cached_batch(
        &self,
        key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError> {
        *self.get_calls.borrow_mut() += 1;
        let digest = self.batch_key_digest(key);
        self.entries.borrow().get(&digest).cloned().transpose()
    }

    fn put_cached_batch(&self, batch: &CacheBatch) -> Result<(), CacheLookupError> {
        *self.put_calls.borrow_mut() += 1;
        let digest = self.batch_key_digest(&batch.key);
        self.entries.borrow_mut().insert(digest, Ok(batch.clone()));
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
