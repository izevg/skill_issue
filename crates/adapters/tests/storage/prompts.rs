use std::{fs, path::Path};

use skill_issue_adapters::{
    config::CentralConfig, library_fs::ContainedLibraryFs, sqlite_store::SqliteStore,
};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{
        ClaimPromptOwnerRequest, ConfigPort, FenceResult, PromptOwnerOutcome, ReservePromptRequest,
        RootKind, ScopedSkillRoot, ScoredTurnCommit, SemanticAnchor, SemanticControls,
        StateStorePort,
    },
};
use skill_issue_domain::{
    activation::{Candidate, PolicyParams, ScoreProvenance, Tier},
    session::{ScoreObservation, ScoredCandidateInput, SessionRef},
};

use super::{TestResult, database, session, start};

#[path = "prompts/fences.rs"]
mod fences;
#[path = "prompts/touches.rs"]
mod touches;

fn prompt(target: &SessionRef, name: &str, at: i64) -> ReservePromptRequest {
    ReservePromptRequest {
        session: target.clone(),
        prompt_id: name.into(),
        host_turn_id: None,
        owner_token: format!("owner-{name}"),
        request_digest: format!("digest-{name}"),
        event_ts_ms: at,
        substantive: true,
        reset_pending: true,
    }
}

fn seed_skill(store: &SqliteStore, dir: &Path) -> TestResult<ScoredCandidateInput> {
    let root_dir = dir.join("global");
    fs::create_dir_all(root_dir.join("format"))?;
    fs::write(
        root_dir.join("format/SKILL.md"),
        "---\nname: format\ndescription: spreadsheet formatting\n---\nBody\n",
    )?;
    let root = ScopedSkillRoot {
        scope_root_id: "global".into(),
        scope_kind: RootKind::Global,
        project_key: None,
        priority: 10,
        root_path: root_dir.to_str().ok_or("Non-UTF-8 fixture path")?.into(),
        portable_namespace: Some("global".into()),
    };
    let lfs = ContainedLibraryFs::new(vec![root.clone()], dir.join("backups"))?;
    index_library(&IndexDeps { store, fs: &lfs }, std::slice::from_ref(&root))?;
    let row = store
        .load_skill_record("/project", "format")?
        .ok_or("Expected indexed skill")?;
    Ok(ScoredCandidateInput {
        key: row.key.clone(),
        observation: ScoreObservation {
            score_bps: 8_000,
            ema_bps: 8_000,
            tier: Tier::Required,
            eligible: true,
        },
        candidate: Candidate {
            scope_root_id: row.key.scope_root_id,
            skill_id: row.key.skill_id,
            rel_path: row.rel_path,
            scope_priority: row.scope_priority,
            name: row.name,
            ema_bps: 8_000,
            raw_bps: 8_000,
            score_prov: Some(ScoreProvenance::Noul),
            prev_tier: Tier::None,
            eligible_base: true,
            workflow_only: false,
            push_emission_eligible: true,
            pinned: false,
            muted: false,
            requires: Vec::new(),
            conflicts_with: Vec::new(),
        },
    })
}

fn anchor(
    store: &SqliteStore,
    config: &CentralConfig,
    target: &SessionRef,
    candidate: ScoredCandidateInput,
) -> TestResult<(
    PromptOwnerOutcome,
    FenceResult<skill_issue_domain::session::CommittedTurnDecision>,
)> {
    let initial = prompt(target, "initial", 2);
    store.reserve_and_claim_prompt(&initial)?;
    let claimed = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: target.clone(),
        prompt_id: initial.prompt_id.clone(),
        turn_seq: 1,
        catalog_revision: 1,
        owner_token: initial.owner_token.clone(),
        owner_lease_ms: 5_000,
        substantive: true,
        reset_pending: true,
        event_ts_ms: 2,
    })?;
    let endpoint = "endpoint-v1";
    let controls = SemanticControls::from(&config.load_global_config()?);
    let anchor = SemanticAnchor {
        generation: target.generation,
        catalog_revision: 1,
        policy_revision: 1,
        endpoint_key: endpoint.into(),
        controls,
        topic_hashes: vec!["t1:initial".into()],
        unresolved_substantive: false,
    };
    let committed = store.commit_scored_turn(&ScoredTurnCommit {
        session: target.clone(),
        prompt_id: initial.prompt_id,
        owner_token: Some(initial.owner_token),
        turn_seq: 1,
        catalog_revision: 1,
        policy_revision: 1,
        endpoint_key: endpoint.into(),
        candidates: vec![candidate],
        policy: PolicyParams::default(),
        extra_footer_bytes: 0,
        explicit_reask: false,
        focus: None,
        used_strong_mask: 0,
        used_weak_mask: 0,
        consume_focus: true,
        topic_reset: false,
        goal_change: false,
        event_ts_ms: 2,
        new_anchor: Some(anchor),
        invalidate_anchor: false,
        reset_pending: false,
    })?;
    Ok((claimed, committed))
}

#[test]
fn fresh_in_flight_prompt_marks_a_substantive_reset_and_invalidates_the_anchor() -> TestResult {
    // Arrange
    let (directory, store, clock) = database()?;
    clock.set(10);
    let target = session()?;
    let settings = CentralConfig::new(directory.path().join("config.toml"));
    let candidate = seed_skill(&store, directory.path())?;
    start(&store, &target)?;
    // Act
    let (initial_owner, initial_score) = anchor(&store, &settings, &target, candidate)?;
    let active = prompt(&target, "active", 3);
    store.reserve_and_claim_prompt(&active)?;
    let owned = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: target.clone(),
        prompt_id: active.prompt_id,
        turn_seq: 2,
        catalog_revision: 1,
        owner_token: active.owner_token,
        owner_lease_ms: 5_000,
        substantive: true,
        reset_pending: true,
        event_ts_ms: 3,
    })?;
    let next = prompt(&target, "fresh", 4);
    store.reserve_and_claim_prompt(&next)?;
    let busy = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: target.clone(),
        prompt_id: next.prompt_id,
        turn_seq: 3,
        catalog_revision: 1,
        owner_token: next.owner_token,
        owner_lease_ms: 5_000,
        substantive: true,
        reset_pending: true,
        event_ts_ms: 4,
    })?;
    let live = store
        .load_session_snapshot(&target, 5)?
        .ok_or("Missing session")?;
    // Assert
    assert_eq!(initial_owner, PromptOwnerOutcome::Claimed);
    assert!(matches!(initial_score, FenceResult::Accepted(_)));
    assert_eq!(owned, PromptOwnerOutcome::Claimed);
    assert_eq!(busy, PromptOwnerOutcome::InFlight);
    assert_eq!(live.last_applied_turn_seq, 3);
    assert!(live.reset_pending);
    assert!(
        live.anchor
            .is_some_and(|anchor| anchor.unresolved_substantive)
    );
    Ok(())
}
