//! Durable SQLite state adapter.

mod admission;
mod catalog;
mod connection;
mod control;
mod feed;
mod governance;
mod migrate;
mod replay;
mod session;

use std::{path::PathBuf, sync::Arc, time::Duration};

use skill_issue_application::ports::{storage::StoreResult, *};
use skill_issue_domain::{
    breaker::BreakerState,
    governor::TouchSet,
    retrieval::RetrievalArmConfig,
    session::{CommittedTurnDecision, SessionRef, SessionRegistry, SkillKey, TransitionOutcome},
};

pub use control::SessionSkillSettings;
pub use control::{
    ControlAction, ControlRequest, ControlResponse, OperationJob, OperationKind, SkillToggle,
};
pub use feed::{
    FeedReplay, LatencyPercentiles, StateEvent, UiBindingMetadata, UiDashboard, UiSessionSummary,
    UiSkillMetadata, UiSnapshot,
};
pub use replay::{ReplayLoadWriter, WalReplay};
pub use session::pk as session_primary_key;

/// Durable SQLite state. Each operation uses its own configured connection and trusted clock.
#[derive(Clone)]
pub struct SqliteStore {
    pub(super) path: PathBuf,
    pub(super) busy_timeout: Duration,
    pub(super) clock: Arc<dyn ClockPort + Send + Sync>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore")
            .field("path", &self.path)
            .field("busy_timeout", &self.busy_timeout)
            .finish()
    }
}

use governance::{decode, encode, rows, sql_error};

impl StateStorePort for SqliteStore {
    fn record_runtime_telemetry(
        &self,
        target: Option<&SessionRef>,
        observation: RuntimeTelemetry,
    ) -> StoreResult<()> {
        let best_effort = Self {
            busy_timeout: Duration::ZERO,
            ..self.clone()
        };
        best_effort.record_telemetry(target, observation)
    }

    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> StoreResult<PermitAdmission> {
        self.write(|db| admission::admit(db, req, self.clock.as_ref()))
    }

    fn load_breaker(&self, endpoint_key: &str) -> StoreResult<BreakerState> {
        self.read(|db| admission::breaker(db, endpoint_key))
    }
    fn claim_breaker_probe(&self, req: &ClaimProbeRequest) -> StoreResult<Option<ClaimedProbe>> {
        self.write(|db| admission::claim(db, req, self.clock.as_ref()))
    }
    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> StoreResult<FenceResult<BreakerState>> {
        self.write(|db| admission::complete(db, req, self.clock.as_ref()))
    }
    fn load_registry(&self) -> StoreResult<SessionRegistry> {
        self.read(session::registry)
    }

    fn load_session_snapshot(
        &self,
        target: &SessionRef,
        now_ms: u64,
    ) -> StoreResult<Option<SessionSnapshot>> {
        let needs_expiry = self.read(|db| session::has_overdue_load(db, target, self.now_i64()))?;
        if needs_expiry {
            self.write(|db| session::expire_overdue_loads(db, Some(target), self.now_i64()))?;
        }
        self.read(|db| session::snapshot(db, target, now_ms))
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> StoreResult<PromptReservationOutcome> {
        self.write_at(req, |db, req, now_ms| {
            let outcome = session::reserve(db, req, now_ms)?;
            feed::telemetry::reservation(db, req, &outcome, now_ms)?;
            Ok(outcome)
        })
    }

    fn claim_prompt_owner(&self, req: &ClaimPromptOwnerRequest) -> StoreResult<PromptOwnerOutcome> {
        self.write_at(req, session::claim_owner)
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> StoreResult<()> {
        self.write_at(commit, session::finish)
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> StoreResult<FenceResult<CommittedTurnDecision>> {
        self.write_at(commit, session::score)
    }

    fn commit_skipped_turn(&self, commit: &SkippedTurnCommit) -> StoreResult<FenceResult<()>> {
        self.write_at(commit, session::skip)
    }

    fn record_workspace_touch(
        &self,
        target: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> StoreResult<bool> {
        self.write(|db| session::touch(db, target, tool_id, touch, event_ms, self.now_i64()))
    }

    fn load_debounce_mark(&self, target: &SessionRef) -> StoreResult<Option<DebounceMark>> {
        self.read(|db| session::load_debounce(db, target))
    }

    fn stage_load_request(&self, commit: &LoadStageCommit) -> StoreResult<LoadStageOutcome> {
        self.write_at(commit, session::stage_load)
    }

    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> StoreResult<TransitionOutcome> {
        self.write_at(commit, session::terminal)
    }

    fn apply_native_read_event(&self, commit: &NativeReadCommit) -> StoreResult<TransitionOutcome> {
        self.write_at(commit, session::native_read)
    }

    fn apply_lifecycle(&self, event: &LifecycleTransition) -> StoreResult<LifecycleCommitOutcome> {
        self.write_at(event, session::lifecycle)
    }

    fn list_eligible_skills(&self, project_root: &str) -> StoreResult<Vec<IndexedSkillRecord>> {
        self.read(|db| catalog::eligible(db, project_root))
    }

    fn list_visible_winners(&self, project_root: &str) -> StoreResult<Vec<IndexedSkillRecord>> {
        self.read(|db| governance::visible_winners(db, project_root))
    }

    fn load_governance_observations(
        &self,
        project_root: Option<&str>,
    ) -> StoreResult<Vec<GovernanceScopeObservation>> {
        self.read(|db| governance::observations(db, project_root))
    }

    fn load_local_replay_attestation(&self) -> StoreResult<Option<LocalReplayAttestation>> {
        self.read(governance::load_replay_attestation)
    }

    fn save_local_replay_attestation(
        &self,
        attestation: &LocalReplayAttestation,
    ) -> StoreResult<()> {
        self.write(|db| governance::save_replay_attestation(db, attestation))
    }

    fn load_governance_audit_snapshot(
        &self,
        project_root: &str,
    ) -> StoreResult<GovernanceAuditSnapshot> {
        self.read(|db| governance::audit_snapshot(db, project_root))
    }

    fn list_eligible_skills_with_revision(
        &self,
        project_root: &str,
    ) -> StoreResult<(u64, Vec<RetrievalSkill>)> {
        self.read(|db| catalog::current(db, project_root, true))
    }

    fn list_pull_skills_with_revision(
        &self,
        project_root: &str,
    ) -> StoreResult<(u64, Vec<RetrievalSkill>)> {
        self.read(|db| catalog::current(db, project_root, false))
    }

    fn list_skill_roots(&self) -> StoreResult<Vec<ScopedSkillRoot>> {
        self.read(catalog::roots)
    }

    fn list_skill_issues(&self, scope_root_id: Option<&str>) -> StoreResult<Vec<SkillIssueRecord>> {
        self.list_skill_issues(scope_root_id)
    }

    fn query_lexical_candidates(
        &self,
        project_root: &str,
        query: &str,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        self.query_lexical_candidates_with_arms(project_root, query, RetrievalArmConfig::default())
    }

    fn query_lexical_candidates_with_arms(
        &self,
        project_root: &str,
        query: &str,
        arms: RetrievalArmConfig,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        let dual = DualLexicalQuery::plain(query, arms, false);
        self.read(|db| catalog::query_scoped_dual(db, project_root, dual))
    }

    fn query_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        self.query_lexical_candidates_dual_at_revision(
            project_root,
            DualLexicalQuery::plain(query, RetrievalArmConfig::default(), false),
            expected_revision,
        )
    }

    fn query_lexical_candidates_dual_at_revision(
        &self,
        project_root: &str,
        query: DualLexicalQuery<'_>,
        expected_revision: u64,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        self.read_at_revision(expected_revision, |db| {
            catalog::query_scoped_dual(db, project_root, query)
        })
    }

    fn list_pull_skills_at_revision(
        &self,
        project_root: &str,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>> {
        self.read_at_revision(revision, |db| catalog::winners(db, project_root, false))
    }

    fn query_pull_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        self.query_lexical_candidates_dual_at_revision(
            project_root,
            DualLexicalQuery::plain(query, RetrievalArmConfig::default(), true),
            expected_revision,
        )
    }

    fn load_analyzer_versions(&self) -> StoreResult<(String, String)> {
        self.read(catalog::analyzer_versions)
    }

    fn load_skill_record(
        &self,
        project_root: &str,
        skill_id: &str,
    ) -> StoreResult<Option<IndexedSkillRecord>> {
        self.read(|db| catalog::record(db, project_root, skill_id))
    }

    fn load_skill_root(&self, scope_root_id: &str) -> StoreResult<Option<ScopedSkillRoot>> {
        self.read(|db| catalog::root(db, scope_root_id))
    }

    fn list_eligible_skills_at_revision(
        &self,
        project_root: &str,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>> {
        self.read_at_revision(revision, |db| catalog::winners(db, project_root, true))
    }

    fn list_session_skills_at_revision(
        &self,
        session: &SessionRef,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>> {
        self.read(|db| control::session_skills(db, session, revision))
    }

    fn hydrate_winners_at_revision(
        &self,
        project_root: &str,
        revision: u64,
        keys: &[SkillKey],
    ) -> StoreResult<Vec<IndexedSkillRecord>> {
        self.read_at_revision(revision, |db| catalog::hydrate(db, project_root, keys))
    }

    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> StoreResult<CatalogPublishOutcome> {
        if self.read(catalog::revision)? != req.expected_revision {
            return Ok(CatalogPublishOutcome::RevisionConflict);
        }
        let search = catalog::prepare(req)?;
        self.write(|db| catalog::publish(db, req, &search, self.now_ms()))
    }

    fn health_check(&self) -> StoreResult<StoreHealth> {
        self.read(catalog::health)
    }

    fn ensure_session_delivery_token(
        &self,
        target: &SessionRef,
        now_ms: u64,
    ) -> StoreResult<Option<String>> {
        let created_ms = i64::try_from(now_ms).unwrap_or(i64::MAX);
        self.write(|db| session::ensure_delivery_token(db, target, created_ms))
    }

    fn resolve_session_delivery_token(
        &self,
        token: &str,
        _now_ms: u64,
    ) -> StoreResult<Option<SessionRef>> {
        self.read(|db| session::resolve_delivery_token(db, token))
    }
}
