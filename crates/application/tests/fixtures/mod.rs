//! Shared deterministic in-memory test fakes for `skill-issue-application`.

pub mod memory_store;
pub mod mock_scorer;
pub mod system_fakes;

use std::num::NonZeroU32;

use skill_issue_application::ports::{
    EndpointPrivacyPolicy, GlobalConfig, IndexedSkillRecord, RawSkillFile, RootKind,
    ScopedSkillRoot, SystemOneEndpointConfig,
};
use skill_issue_domain::activation::PolicyParams;
use skill_issue_domain::breaker::BreakerParams;
use skill_issue_domain::governor::{InvocationConfig, InvocationProfile, PostLimit};
use skill_issue_domain::safety::{ObjId, PinnedFileIdentity, WalkEntry, WalkStepObservation};
use skill_issue_domain::session::{
    ActiveCatalog, CatalogEntry, EventReceipt, HarnessNamespace, ScopeKey, SessionRef,
    SessionRegistry, SkillKey, TransitionOutcome,
};

pub const PROJECT_ROOT: &str = "/repo";
pub const WORKTREE_ID: &str = "wt-main";
pub const ROOT_ID: &str = "global";
pub const ENDPOINT_URL: &str = "https://scorer.example.com";
pub const MODEL_PIN: &str = "systemone-2026-10";
pub const SYNTHETIC_SECRET: &str = "sk-synthetic-secret-marker-999";

pub fn nonzero(val: u32) -> NonZeroU32 {
    NonZeroU32::new(val).unwrap_or(NonZeroU32::MIN)
}

pub fn test_endpoint() -> Result<SystemOneEndpointConfig, String> {
    SystemOneEndpointConfig::validate_new(ENDPOINT_URL, MODEL_PIN, Some(SYNTHETIC_SECRET))
        .map_err(|e| e.to_string())
}

pub fn test_global_config() -> GlobalConfig {
    GlobalConfig {
        config_path: "/home/dev/.config/skill-issue/config.toml".into(),
        scorer_enabled: true,
        invocation: InvocationConfig {
            profile: InvocationProfile::Adaptive,
            max_posts_per_turn: PostLimit::AtMost(nonzero(6)),
            max_posts_per_minute: PostLimit::AtMost(nonzero(12)),
            max_posts_per_session: PostLimit::AtMost(nonzero(60)),
            debounce_ms: 1_500,
            cache_ttl_ms: 300_000,
        },
        policy: PolicyParams::default(),
        breaker: BreakerParams::default(),
        state_max_chars: 6_000,
        shortlist_max: 64,
        ema_alpha_bps: 10_000,
        timeout_hook_ms: 2_500,
        timeout_pull_ms: 3_000,
        privacy: EndpointPrivacyPolicy::default(),
        update_check: true,
        update_auto: true,
        no_update_env: false,
        extra_roots: Vec::new(),
    }
}

pub fn root_session(id: &str) -> Result<SessionRef, String> {
    SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new(PROJECT_ROOT, WORKTREE_ID),
        id,
    )
    .map_err(|e| e.to_string())
}

pub fn child_session(id: &str) -> Result<SessionRef, String> {
    SessionRef::try_child(
        HarnessNamespace::Codex,
        ScopeKey::new(PROJECT_ROOT, WORKTREE_ID),
        id,
    )
    .map_err(|e| e.to_string())
}

pub fn global_root() -> ScopedSkillRoot {
    ScopedSkillRoot {
        scope_root_id: ROOT_ID.into(),
        scope_kind: RootKind::Global,
        project_key: None,
        root_path: "/home/dev/.agents".into(),
        priority: 10,
    }
}

pub fn make_skill_record(id: &str, desc: &str) -> IndexedSkillRecord {
    IndexedSkillRecord {
        key: SkillKey::new(ROOT_ID, id, format!("sha256:fp-{id}")),
        rel_path: format!("skills/{id}/SKILL.md"),
        scope_priority: 10,
        name: id.to_string(),
        description: desc.to_string(),
        version: "1.0.0".into(),
        keywords: vec![id.to_string()],
        tags: Vec::new(),
        requires: Vec::new(),
        conflicts_with: Vec::new(),
        workflow_only: false,
        pinned: false,
        muted: false,
        digest: format!("sha256:file-{id}"),
        bytes: 64,
        available: true,
        token_estimate: 16,
        resource_count: 1,
        resources: Vec::new(),
    }
}

pub fn make_many_records(count: usize) -> Vec<IndexedSkillRecord> {
    (0..count)
        .map(|i| make_skill_record(&format!("skill-{i:03}"), &format!("Skill {i} description")))
        .collect()
}

pub fn catalog_for(records: &[IndexedSkillRecord], revision: u64) -> ActiveCatalog {
    let entries = records
        .iter()
        .map(|r| {
            (
                r.key.slot_id(),
                CatalogEntry {
                    key: r.key.clone(),
                    digest: r.digest.clone(),
                    bytes: r.bytes,
                    available: r.available,
                },
            )
        })
        .collect();
    ActiveCatalog { revision, entries }
}

pub fn contained_walk(
    root_id: ObjId,
    dir_id: ObjId,
    file_id: ObjId,
    skill_id: &str,
) -> Vec<WalkStepObservation> {
    vec![
        WalkStepObservation {
            parent_id: root_id,
            component: "skills".into(),
            entry: WalkEntry::DirEntry {
                dir_id: ObjId { dev: 1, ino: 2 },
            },
        },
        WalkStepObservation {
            parent_id: ObjId { dev: 1, ino: 2 },
            component: skill_id.into(),
            entry: WalkEntry::DirEntry { dir_id },
        },
        WalkStepObservation {
            parent_id: dir_id,
            component: "SKILL.md".into(),
            entry: WalkEntry::ResolvedFile {
                identity: PinnedFileIdentity {
                    root_id,
                    file_handle: file_id,
                    display_path: vec![
                        "agents".into(),
                        "skills".into(),
                        skill_id.into(),
                        "SKILL.md".into(),
                    ],
                },
            },
        },
    ]
}

pub fn make_raw_skill_at(dir_name: &str, id: &str, content: &str, file_ino: u64) -> RawSkillFile {
    let root_obj_id = ObjId { dev: 1, ino: 1 };
    let dir_id = ObjId {
        dev: 1,
        ino: file_ino + 100,
    };
    let file_obj_id = ObjId {
        dev: 1,
        ino: file_ino,
    };
    RawSkillFile {
        root_id: ROOT_ID.into(),
        dir_slug: id.into(),
        rel_path: format!("skills/{dir_name}/SKILL.md"),
        root_obj_id,
        root_name: "agents".into(),
        file_obj_id,
        observations: contained_walk(root_obj_id, dir_id, file_obj_id, dir_name),
        bytes: u64::try_from(content.len()).unwrap_or(0),
        content: content.into(),
        file_sha256: format!("sha256:file-{id}"),
        content_fingerprint: format!("sha256:fp-{id}"),
        resources: Vec::new(),
    }
}

pub fn make_raw_skill(id: &str, content: &str, file_ino: u64) -> RawSkillFile {
    make_raw_skill_at(id, id, content, file_ino)
}

pub fn started_store(
    records: Vec<IndexedSkillRecord>,
    sref: &SessionRef,
) -> Result<memory_store::MemoryStore, String> {
    let mut reg = SessionRegistry::new(catalog_for(&records, 1));
    let started = reg
        .start_session(
            sref.clone(),
            EventReceipt::Start {
                source_id: "start-1".into(),
            },
            100,
        )
        .map_err(|e| e.to_string())?;
    (started == TransitionOutcome::Applied)
        .then_some(())
        .ok_or_else(|| format!("expected Applied start_session, got {started:?}"))?;
    let store = memory_store::MemoryStore::with_catalog(records, reg.catalog.clone());
    *store.registry.borrow_mut() = reg;
    Ok(store)
}

pub fn apply_lifecycle_to_reg(
    reg: &mut SessionRegistry,
    event: &skill_issue_application::ports::LifecycleTransition,
) -> Result<TransitionOutcome, skill_issue_application::ApplicationError> {
    use skill_issue_application::ApplicationError;
    use skill_issue_application::ports::LifecycleTransition;
    match event {
        LifecycleTransition::Start(m) => reg
            .start_session(
                m.session.clone(),
                EventReceipt::Start {
                    source_id: m.source_id.clone(),
                },
                m.event_ts_ms,
            )
            .map_err(ApplicationError::Domain),
        LifecycleTransition::Compact { meta, expected_gen } => reg
            .compact_generation(
                &meta.session,
                *expected_gen,
                EventReceipt::Invalidate {
                    generation: *expected_gen,
                    source_id: meta.source_id.clone(),
                },
                meta.event_ts_ms,
            )
            .map_err(ApplicationError::Domain),
        LifecycleTransition::Fork {
            parent,
            child,
            event_ts_ms,
        } => Ok(reg.fork_session(
            parent,
            child.clone(),
            EventReceipt::Fork {
                generation: parent.generation,
                child: child.key.clone(),
            },
            *event_ts_ms,
        )),
        LifecycleTransition::Retire(m) => Ok(reg.retire_session(
            &m.session,
            EventReceipt::Retire {
                generation: m.session.generation,
                source_id: m.source_id.clone(),
            },
            m.event_ts_ms,
        )),
    }
}

pub fn apply_catalog_publish(
    reg: &mut SessionRegistry,
    req: &skill_issue_application::ports::CatalogPublishRequest,
    skills: &std::cell::RefCell<Vec<IndexedSkillRecord>>,
    issues: &std::cell::RefCell<
        std::collections::BTreeMap<String, Vec<skill_issue_application::ports::SkillIssueRecord>>,
    >,
) -> skill_issue_application::ports::CatalogPublishOutcome {
    use skill_issue_application::ports::CatalogPublishOutcome;
    if reg.catalog.revision != req.expected_revision {
        return CatalogPublishOutcome::RevisionConflict;
    }
    let pre = reg.catalog.clone();
    if reg.apply_catalog_updated(req.expected_revision, &pre, req.catalog.clone())
        != TransitionOutcome::Applied
    {
        return CatalogPublishOutcome::RevisionConflict;
    }
    *skills.borrow_mut() = req.records.clone();
    let mut map = issues.borrow_mut();
    for (root, list) in &req.issues_by_root {
        map.insert(root.clone(), list.clone());
    }
    CatalogPublishOutcome::Published {
        revision: req.catalog.revision,
    }
}

pub fn prompt_req(
    sref: SessionRef,
    id: &str,
    text: &str,
    ts: i64,
) -> skill_issue_application::push::PromptRequest {
    skill_issue_application::push::PromptRequest {
        session: sref,
        prompt_id: id.into(),
        request_digest: format!("dig-{id}"),
        event_ts_ms: ts,
        prompt: text.into(),
        project_instructions: None,
        dialogue_turns: Vec::new(),
        explicit_reask: false,
        reset_covered: false,
    }
}
