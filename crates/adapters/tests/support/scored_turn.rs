use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{
    ClaimPromptOwnerRequest, FenceResult, IndexedSkillRecord, PromptOwnerOutcome,
    PromptReservationOutcome, ReservePromptRequest, ScoredTurnCommit, StateStorePort,
};
use skill_issue_domain::{
    activation::{Candidate, PolicyParams, ScoreProvenance, Tier},
    session::{CommittedTurnDecision, ScoreObservation, ScoredCandidateInput, SessionRef},
};

use crate::TestResult;

pub fn request(
    target: &SessionRef,
    row: &IndexedSkillRecord,
    sequence: u64,
    event_ts_ms: i64,
    eligible: bool,
) -> ScoredTurnCommit {
    ScoredTurnCommit {
        session: target.clone(),
        prompt_id: format!("prompt-{sequence}"),
        turn_seq: sequence,
        owner_token: Some(format!("owner-{sequence}")),
        catalog_revision: 1,
        policy_revision: 1,
        endpoint_key: "observability-test".into(),
        candidates: vec![candidate(row, eligible)],
        policy: PolicyParams::default(),
        extra_footer_bytes: 0,
        explicit_reask: false,
        focus: None,
        used_strong_mask: 0,
        used_weak_mask: 0,
        consume_focus: false,
        topic_reset: false,
        goal_change: false,
        event_ts_ms,
        new_anchor: None,
        invalidate_anchor: false,
        reset_pending: false,
    }
}

fn candidate(row: &IndexedSkillRecord, eligible: bool) -> ScoredCandidateInput {
    let bps = u16::from(eligible) * 8_000;
    let tier = if eligible { Tier::Required } else { Tier::None };
    ScoredCandidateInput {
        key: row.key.clone(),
        observation: ScoreObservation {
            score_bps: bps,
            ema_bps: bps,
            tier,
            eligible,
        },
        candidate: Candidate {
            scope_root_id: row.key.scope_root_id.clone(),
            skill_id: row.key.skill_id.clone(),
            rel_path: row.rel_path.clone(),
            scope_priority: row.scope_priority,
            name: row.name.clone(),
            ema_bps: bps,
            raw_bps: bps,
            score_prov: Some(ScoreProvenance::Noul),
            prev_tier: Tier::None,
            eligible_base: eligible,
            workflow_only: false,
            push_emission_eligible: true,
            pinned: false,
            muted: false,
            requires: Vec::new(),
            conflicts_with: Vec::new(),
        },
    }
}

pub fn claim(store: &SqliteStore, request: &ScoredTurnCommit) -> TestResult {
    let owner = request.owner_token.as_ref().ok_or("Missing owner token")?;
    let reservation = store.reserve_and_claim_prompt(&ReservePromptRequest {
        session: request.session.clone(),
        prompt_id: request.prompt_id.clone(),
        host_turn_id: None,
        owner_token: owner.clone(),
        request_digest: format!("digest-{}", request.turn_seq),
        event_ts_ms: request.event_ts_ms,
        substantive: true,
        reset_pending: false,
    })?;
    if !matches!(reservation, PromptReservationOutcome::Reserved { turn_seq, .. } if turn_seq == request.turn_seq)
    {
        return Err(format!("Unexpected prompt reservation {reservation:?}").into());
    }
    let claim = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: request.session.clone(),
        prompt_id: request.prompt_id.clone(),
        turn_seq: request.turn_seq,
        catalog_revision: request.catalog_revision,
        owner_token: owner.clone(),
        owner_lease_ms: 5_000,
        substantive: true,
        reset_pending: false,
        event_ts_ms: request.event_ts_ms,
    })?;
    if claim != PromptOwnerOutcome::Claimed {
        return Err(format!("Unexpected prompt claim {claim:?}").into());
    }
    Ok(())
}

pub fn accepted(
    store: &SqliteStore,
    commit: &ScoredTurnCommit,
) -> TestResult<CommittedTurnDecision> {
    match store.commit_scored_turn(commit)? {
        FenceResult::Accepted(decision) => Ok(decision),
        outcome => Err(format!("Unexpected scored turn {outcome:?}").into()),
    }
}
