use skill_issue_application::ApplicationError;
use skill_issue_application::ports::ReadFileResult;
use skill_issue_application::pull::{
    LoadDeps, LoadSkillOutput, LoadSkillRequest, ReadResourceRequest, read_skill_resource,
    stage_skill_load,
};
use skill_issue_domain::safety::{ObjId, PinnedFileIdentity, WalkEntry, WalkStepObservation};
use skill_issue_domain::session::{DeliveryChannel, SessionRef};

use crate::fixtures::system_fakes::{FixedClock, MemoryFs};
use crate::fixtures::{
    PROJECT_ROOT, contained_walk, global_root, make_skill_record, root_session, started_store,
};

const BODY: &str = "---\nname: sql-opt\n---\nBody";
const FILE_SHA: &str = "sha256:a6cb6e452bcefa1079546f569ce09922fce920da19ed3177a03e4e16d16a3a19";
const CATALOG_SHA: &str = "sha256:63d8ba7220c32b37a84bb6e09c5b9d125b311e4bbdd1e077e37f37c0e4d97ee3";
const DIRECTORY: ObjId = ObjId { dev: 1, ino: 10 };

mod binding;
mod selectors;

fn canonical_record() -> skill_issue_application::ports::IndexedSkillRecord {
    let mut record = make_skill_record("sql-opt", "SQL tuning");
    record.digest = FILE_SHA.into();
    record.key.version_hash = CATALOG_SHA.into();
    record.bytes = BODY.len() as u64;
    record.resource_count = 0;
    record
}

fn seed_skill_file(fs: &MemoryFs) -> Result<(), String> {
    let root_id = ObjId { dev: 1, ino: 1 };
    let file_id = ObjId { dev: 1, ino: 11 };
    let file_hex = FILE_SHA.trim_start_matches("sha256:");
    let cat_hex = CATALOG_SHA.trim_start_matches("sha256:");
    fs.set_digest(BODY.as_bytes(), file_hex);
    let encoded = skill_issue_domain::identity::encode_skill_content_v1(BODY.as_bytes(), &[])
        .map_err(|e| e.to_string())?;
    fs.set_digest(encoded, cat_hex);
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
    Ok(())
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
fn cli_load_submits_the_exact_stage_without_confirming_delivery() -> Result<(), String> {
    // Arrange
    let session = root_session("ld-unconf")?;
    let record = canonical_record();
    let store = started_store(vec![record.clone()], &session)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    seed_skill_file(&fs)?;
    store.stages.set(
        (session.clone(), record.key.clone(), 9),
        skill_issue_application::ports::LoadStageOutcome::Staged,
    );
    let deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    // Act
    let loaded = stage_sql_opt(&deps, &session, DeliveryChannel::Cli, 9)?;
    let calls = store.stage_calls.borrow();
    let slot = &calls[0].slot;
    // Assert
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].session, session);
    assert_eq!(calls[0].key, record.key);
    assert_eq!(slot.invocation_id, 9);
    assert_eq!(slot.generation, 1);
    assert_eq!(slot.channel, DeliveryChannel::Cli);
    assert_eq!(slot.deadline_ms, 10_000);
    assert_eq!(slot.expected_digest, record.digest);
    assert_eq!(slot.expected_bytes, BODY.len() as u64);
    assert!(loaded.load_staged);
    assert_eq!(loaded.delivery_state, Some("load_requested"));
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
    seed_skill_file(&fs)?;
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
    seed_skill_file(&fs)?;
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
    seed_skill_file(&fs)?;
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
