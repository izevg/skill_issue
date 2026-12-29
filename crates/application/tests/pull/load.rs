use skill_issue_application::ApplicationError;
use skill_issue_application::ports::ReadFileResult;
use skill_issue_application::pull::{
    ConfirmLoadRequest, LoadDeps, LoadSkillOutput, LoadSkillRequest, ReadResourceRequest,
    confirm_skill_load_terminal, read_skill_resource, stage_skill_load,
};
use skill_issue_application::push::{PushDeps, PushOutcome, handle_user_prompt};
use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::safety::{ObjId, PinnedFileIdentity, WalkEntry, WalkStepObservation};
use skill_issue_domain::session::{
    BindingStatus, DeliveryChannel, SessionRef, SkillKey, TransitionOutcome,
};

use crate::fixtures::mock_scorer::{MemoryCache, MockScorer};
use crate::fixtures::system_fakes::{FixedClock, MemoryFs, StaticConfig};
use crate::fixtures::{
    PROJECT_ROOT, ROOT_ID, contained_walk, global_root, make_skill_record, prompt_req,
    root_session, started_store,
};

fn seed_skill_file(fs: &MemoryFs) {
    let root_id = ObjId { dev: 1, ino: 1 };
    let file_id = ObjId { dev: 1, ino: 11 };
    fs.files.borrow_mut().insert(
        "skills/sql-opt/SKILL.md".into(),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            file_obj_id: file_id,
            observations: contained_walk(root_id, ObjId { dev: 1, ino: 10 }, file_id, "sql-opt"),
            content: "---\nname: sql-opt\n---\nBody".into(),
            sha256: "sha256:file-sql-opt".into(),
            total_bytes: 64,
        },
    );
}

fn stage_sql_opt(
    deps: &LoadDeps<'_>,
    sref: &SessionRef,
    channel: DeliveryChannel,
    invocation_id: u64,
) -> Result<LoadSkillOutput, String> {
    stage_skill_load(
        deps,
        &LoadSkillRequest {
            skill_id: "sql-opt".into(),
            project_root: PROJECT_ROOT.into(),
            root: global_root(),
            channel,
            expected_fingerprint: None,
            session: Some(sref.clone()),
            invocation_id,
            deadline_ms: 10_000,
        },
    )
    .map_err(|e| e.to_string())
}

#[test]
fn two_phase_stage_then_confirm_suppresses_push() -> Result<(), String> {
    let sref = root_session("ld-1")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, cache, scorer, clock) = (
        MemoryFs::default(),
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(1_000),
    );
    seed_skill_file(&fs);
    let load_deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let staged = stage_sql_opt(&load_deps, &sref, DeliveryChannel::Mcp, 7)?;
    let confirmed = confirm_skill_load_terminal(
        &load_deps,
        &ConfirmLoadRequest {
            session: sref.clone(),
            skill_key: SkillKey::new(ROOT_ID, "sql-opt", "sha256:fp-sql-opt"),
            invocation_id: 7,
            channel: DeliveryChannel::Mcp,
            model_visible_bytes: 64,
            model_visible_sha256: staged.file_sha256.clone(),
            receipt_ts_ms: 1_500,
            whole_untransformed: true,
            event_ts_ms: 1_500,
        },
    )
    .map_err(|e| e.to_string())?;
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

    assert!(staged.load_staged);
    assert_eq!(staged.delivery_state, Some("load_requested"));
    assert_eq!(confirmed.transition, TransitionOutcome::Applied);
    assert_eq!(confirmed.delivery_state, "delivered");
    assert_eq!(pushed, PushOutcome::Skipped(SkipReason::Empty));
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn unconfirmed_stage_never_marks_delivered() -> Result<(), String> {
    let sref = root_session("ld-unconf")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    seed_skill_file(&fs);
    let deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };

    let staged = stage_sql_opt(&deps, &sref, DeliveryChannel::Cli, 9)?;

    assert!(staged.load_staged);
    let delivered = store
        .registry
        .borrow()
        .sessions
        .get(&sref.key)
        .is_some_and(|s| {
            s.bindings
                .values()
                .any(|b| matches!(b.status, BindingStatus::Delivered))
        });
    assert!(!delivered);
    Ok(())
}

#[test]
fn resource_read_anchored_in_skill_dir_slices_utf8_window() -> Result<(), String> {
    let sref = root_session("ld-res")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    let root_id = ObjId { dev: 1, ino: 1 };
    let file_id = ObjId { dev: 1, ino: 22 };
    let body = "alpha-beta-gamma";
    fs.resources.borrow_mut().insert(
        ("skills/sql-opt".into(), "guide.md".into()),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            file_obj_id: file_id,
            observations: vec![
                WalkStepObservation {
                    parent_id: root_id,
                    component: "skills".into(),
                    entry: WalkEntry::DirEntry {
                        dir_id: ObjId { dev: 1, ino: 2 },
                    },
                },
                WalkStepObservation {
                    parent_id: ObjId { dev: 1, ino: 2 },
                    component: "sql-opt".into(),
                    entry: WalkEntry::DirEntry {
                        dir_id: ObjId { dev: 1, ino: 10 },
                    },
                },
                WalkStepObservation {
                    parent_id: ObjId { dev: 1, ino: 10 },
                    component: "guide.md".into(),
                    entry: WalkEntry::ResolvedFile {
                        identity: PinnedFileIdentity {
                            root_id,
                            file_handle: file_id,
                            display_path: vec![
                                "agents".into(),
                                "skills".into(),
                                "sql-opt".into(),
                                "guide.md".into(),
                            ],
                        },
                    },
                },
            ],
            content: body.into(),
            sha256: "sha256:guide".into(),
            total_bytes: u64::try_from(body.len()).unwrap_or(0),
        },
    );
    let deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };

    let out = read_skill_resource(
        &deps,
        &ReadResourceRequest {
            skill_id: "sql-opt".into(),
            project_root: PROJECT_ROOT.into(),
            root: global_root(),
            rel_path: "guide.md".into(),
            expected_fingerprint: Some("sha256:fp-sql-opt".into()),
            offset_bytes: 6,
            max_bytes: Some(4),
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(out.content, "beta");
    assert_eq!(out.next_offset, Some(10));
    assert!(out.truncated);
    Ok(())
}

#[test]
fn contained_resource_read_rejects_symlink_escape() -> Result<(), String> {
    let sref = root_session("ld-2")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    let root_id = ObjId { dev: 1, ino: 1 };
    fs.resources.borrow_mut().insert(
        ("skills/sql-opt".into(), "escape.md".into()),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            file_obj_id: ObjId { dev: 1, ino: 99 },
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
            offset_bytes: 0,
            max_bytes: None,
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
