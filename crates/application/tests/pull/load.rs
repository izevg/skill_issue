use skill_issue_application::ApplicationError;
use skill_issue_application::ports::ReadFileResult;
use skill_issue_application::pull::{
    ConfirmLoadRequest, LoadDeps, LoadSkillOutput, LoadSkillRequest, ReadResourceRequest,
    confirm_skill_load_terminal, read_skill_resource, stage_skill_load,
};
use skill_issue_application::push::{PushDeps, PushOutcome, handle_user_prompt};
use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::safety::{ObjId, PinnedFileIdentity, WalkEntry, WalkStepObservation};
use skill_issue_domain::session::{BindingStatus, DeliveryChannel, SessionRef, TransitionOutcome};

use crate::fixtures::mock_scorer::{MemoryCache, MockScorer};
use crate::fixtures::system_fakes::{FixedClock, MemoryFs, StaticConfig};
use crate::fixtures::{
    PROJECT_ROOT, contained_walk, global_root, make_skill_record, prompt_req, root_session,
    started_store,
};

const BODY: &str = "---\nname: sql-opt\n---\nBody";
const FILE_SHA: &str = "sha256:a6cb6e452bcefa1079546f569ce09922fce920da19ed3177a03e4e16d16a3a19";
const CATALOG_SHA: &str = "sha256:63d8ba7220c32b37a84bb6e09c5b9d125b311e4bbdd1e077e37f37c0e4d97ee3";
const DIRECTORY: ObjId = ObjId { dev: 1, ino: 10 };

mod binding;

fn canonical_record() -> skill_issue_application::ports::IndexedSkillRecord {
    let mut record = make_skill_record("sql-opt", "SQL tuning");
    record.digest = FILE_SHA.into();
    record.key.version_hash = CATALOG_SHA.into();
    record.bytes = BODY.len() as u64;
    record.resource_count = 0;
    record
}

fn seed_skill_file(fs: &MemoryFs) {
    let root_id = ObjId { dev: 1, ino: 1 };
    let file_id = ObjId { dev: 1, ino: 11 };
    let file_hex = FILE_SHA.trim_start_matches("sha256:");
    let cat_hex = CATALOG_SHA.trim_start_matches("sha256:");
    fs.set_digest(BODY.as_bytes(), file_hex);
    if let Ok(encoded) = skill_issue_domain::identity::encode_skill_content_v1(BODY.as_bytes(), &[])
    {
        fs.set_digest(encoded, cat_hex);
    }
    fs.files.borrow_mut().insert(
        "skills/sql-opt/SKILL.md".into(),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "agents".into(),
            file_obj_id: file_id,
            observations: contained_walk(root_id, DIRECTORY, file_id, "sql-opt"),
            content: BODY.into(),
            sha256: FILE_SHA.into(),
            total_bytes: BODY.len() as u64,
        },
    );
}

fn stage_sql_opt(
    deps: &LoadDeps<'_>,
    sref: &SessionRef,
    channel: DeliveryChannel,
    invocation_id: u64,
) -> Result<LoadSkillOutput, String> {
    stage_skill_load(deps, &load_request(sref, channel, invocation_id)).map_err(|e| e.to_string())
}

fn load_request(
    session: &SessionRef,
    channel: DeliveryChannel,
    invocation_id: u64,
) -> LoadSkillRequest {
    LoadSkillRequest {
        skill_id: "sql-opt".into(),
        project_root: PROJECT_ROOT.into(),
        root: global_root(),
        channel,
        expected_fingerprint: None,
        session: Some(session.clone()),
        invocation_id,
        deadline_ms: 10_000,
    }
}

#[test]
fn two_phase_stage_then_confirm_suppresses_push() -> Result<(), String> {
    let sref = root_session("ld-1")?;
    let store = started_store(vec![canonical_record()], &sref)?;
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
            skill_key: canonical_record().key,
            invocation_id: 7,
            channel: DeliveryChannel::Mcp,
            model_visible_bytes: BODY.len() as u64,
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
    let store = started_store(vec![canonical_record()], &sref)?;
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

fn guide(body: &str) -> ReadFileResult {
    let file_id = ObjId { dev: 1, ino: 22 };
    ReadFileResult {
        root_obj_id: DIRECTORY,
        root_name: "sql-opt".into(),
        file_obj_id: file_id,
        observations: vec![WalkStepObservation {
            parent_id: DIRECTORY,
            component: "guide.md".into(),
            entry: WalkEntry::ResolvedFile {
                identity: PinnedFileIdentity {
                    root_id: DIRECTORY,
                    file_handle: file_id,
                    display_path: vec!["sql-opt".into(), "guide.md".into()],
                },
            },
        }],
        content: body.into(),
        sha256: String::new(),
        total_bytes: body.len() as u64,
    }
}

fn guide_request() -> ReadResourceRequest {
    ReadResourceRequest {
        skill_id: "sql-opt".into(),
        project_root: PROJECT_ROOT.into(),
        root: global_root(),
        rel_path: "guide.md".into(),
        section: None,
        expected_fingerprint: None,
        offset_bytes: 0,
        max_bytes: Some(6),
    }
}

fn seed_resource_digest(
    fs: &MemoryFs,
    path: &str,
    section: &str,
    bytes: &str,
    body_hex: &str,
    fp_hex: &str,
) {
    fs.set_digest(bytes.as_bytes(), body_hex);
    let mut selector = Vec::new();
    skill_issue_domain::identity::encode_length_framed(&mut selector, path.as_bytes());
    skill_issue_domain::identity::encode_length_framed(&mut selector, path.as_bytes());
    skill_issue_domain::identity::encode_length_framed(&mut selector, section.as_bytes());
    let mut input = Vec::new();
    for field in [
        CATALOG_SHA.as_bytes(),
        selector.as_slice(),
        bytes.as_bytes(),
    ] {
        skill_issue_domain::identity::encode_length_framed(&mut input, field);
    }
    fs.set_digest(input, fp_hex);
}

fn guide_with_digest(fs: &MemoryFs, body: &str, hex: &str) -> ReadFileResult {
    seed_resource_digest(fs, "guide.md", "", body, hex, hex);
    let mut res = guide(body);
    res.sha256 = hex.into();
    res
}

#[test]
fn resource_read_anchored_in_skill_dir_slices_utf8_window() -> Result<(), String> {
    let sref = root_session("ld-res")?;
    let store = started_store(vec![canonical_record()], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    seed_skill_file(&fs);
    fs.resources.borrow_mut().insert(
        ("skills/sql-opt".into(), "guide.md".into()),
        guide_with_digest(&fs, "alpha-beta-gamma", "11".repeat(32).as_str()),
    );
    let deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let first = read_skill_resource(&deps, &guide_request()).map_err(|err| err.to_string())?;
    let continuation = ReadResourceRequest {
        offset_bytes: first
            .next_offset
            .ok_or_else(|| "missing continuation offset".to_string())?,
        expected_fingerprint: Some(first.resource_fingerprint),
        max_bytes: Some(4),
        ..guide_request()
    };

    let out = read_skill_resource(&deps, &continuation).map_err(|err| err.to_string())?;

    assert_eq!(out.content, "beta");
    assert_eq!(out.next_offset, Some(10));
    assert!(out.truncated);
    Ok(())
}

#[test]
fn audit_resource_continuation_rejects_changed_bytes_at_same_catalog_revision() -> Result<(), String>
{
    let sref = root_session("ld-resource-drift")?;
    let store = started_store(vec![canonical_record()], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    seed_skill_file(&fs);
    let key = ("skills/sql-opt".into(), "guide.md".into());
    fs.resources.borrow_mut().insert(
        key.clone(),
        guide_with_digest(&fs, "alpha-beta-gamma", "11".repeat(32).as_str()),
    );
    let deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let first = read_skill_resource(&deps, &guide_request()).map_err(|err| err.to_string())?;
    fs.resources.borrow_mut().insert(
        key,
        guide_with_digest(&fs, "wholly different bytes", "22".repeat(32).as_str()),
    );
    let continuation = ReadResourceRequest {
        offset_bytes: first
            .next_offset
            .ok_or_else(|| "missing continuation offset".to_string())?,
        expected_fingerprint: Some(first.resource_fingerprint),
        ..guide_request()
    };

    let out = read_skill_resource(&deps, &continuation);

    assert_eq!(
        out,
        Err(ApplicationError::FingerprintMismatch("guide.md".into()))
    );
    Ok(())
}

#[test]
fn contained_resource_read_rejects_symlink_escape() -> Result<(), String> {
    let sref = root_session("ld-2")?;
    let store = started_store(vec![canonical_record()], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    seed_skill_file(&fs);
    let root_id = DIRECTORY;
    fs.resources.borrow_mut().insert(
        ("skills/sql-opt".into(), "escape.md".into()),
        ReadFileResult {
            root_obj_id: root_id,
            root_name: "sql-opt".into(),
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
            section: None,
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
