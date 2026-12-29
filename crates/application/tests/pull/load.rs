use skill_issue_application::ApplicationError;
use skill_issue_application::ports::ReadFileResult;
use skill_issue_application::pull::{
    LoadDeps, LoadSkillRequest, ReadResourceRequest, load_skill, read_skill_resource,
};
use skill_issue_application::push::{PushDeps, PushOutcome, handle_user_prompt};
use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::safety::{ObjId, WalkEntry, WalkStepObservation};
use skill_issue_domain::session::DeliveryChannel;

use crate::fixtures::memory_store::MemoryCache;
use crate::fixtures::mock_scorer::MockScorer;
use crate::fixtures::system_fakes::{FixedClock, MemoryFs, StaticConfig};
use crate::fixtures::{
    PROJECT_ROOT, contained_walk, global_root, make_skill_record, prompt_req, root_session,
    started_store,
};

#[test]
fn confirmed_pull_load_suppresses_subsequent_push() -> Result<(), String> {
    let sref = root_session("ld-1")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, cache, scorer, clock) = (
        MemoryFs::default(),
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(1_000),
    );
    let root_id = ObjId { dev: 1, ino: 1 };
    fs.files.borrow_mut().insert(
        "skills/sql-opt/SKILL.md".into(),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            observations: contained_walk(
                root_id,
                ObjId { dev: 1, ino: 10 },
                ObjId { dev: 1, ino: 11 },
                "sql-opt",
            ),
            content: "---\nname: sql-opt\n---\nBody".into(),
            sha256: "sha256:file-sql-opt".into(),
            total_bytes: 64,
        },
    );
    let load_deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let loaded = load_skill(
        &load_deps,
        &LoadSkillRequest {
            skill_id: "sql-opt".into(),
            project_root: PROJECT_ROOT.into(),
            root: global_root(),
            channel: DeliveryChannel::Mcp,
            expected_fingerprint: None,
            session: Some(sref.clone()),
            invocation_id: 7,
            confirmed_model_visible: true,
            deadline_ms: 10_000,
        },
    )
    .map_err(|e| e.to_string())?;
    assert!(loaded.delivered);
    let cfg = StaticConfig::valid()?;
    let push_deps = PushDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };
    clock.set(5_000);

    let pushed = handle_user_prompt(
        &push_deps,
        &prompt_req(sref, "p-after", "optimize sql", 5_000),
    );

    assert_eq!(pushed, PushOutcome::Skipped(SkipReason::Empty));
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn contained_resource_read_rejects_symlink_escape() -> Result<(), String> {
    let sref = root_session("ld-2")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    let root_id = ObjId { dev: 1, ino: 1 };
    fs.files.borrow_mut().insert(
        "escape.md".into(),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            observations: vec![WalkStepObservation {
                parent_id: root_id,
                component: "escape.md".into(),
                entry: WalkEntry::SymlinkTarget {
                    link_id: ObjId { dev: 1, ino: 99 },
                    target_rel: "../../etc/passwd".into(),
                },
            }],
            content: String::new(),
            sha256: "sha256:bad".into(),
            total_bytes: 0,
        },
    );
    let deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };

    let res = read_skill_resource(
        &deps,
        &ReadResourceRequest {
            skill_id: "sql-opt".into(),
            project_root: PROJECT_ROOT.into(),
            root: global_root(),
            rel_path: "escape.md".into(),
            expected_fingerprint: None,
        },
    );

    assert!(matches!(
        res,
        Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            ..
        })
    ));
    Ok(())
}
