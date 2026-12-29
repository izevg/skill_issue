use super::*;
use skill_issue_application::ports::{IndexedSkillRecord, LoadStageOutcome, ResourceEntry};

struct LoadFixture {
    session: SessionRef,
    store: crate::fixtures::memory_store::MemoryStore,
    fs: MemoryFs,
    clock: FixedClock,
}

impl LoadFixture {
    fn new(id: &str) -> Result<Self, String> {
        Self::with_record(id, canonical_record())
    }

    fn with_record(id: &str, record: IndexedSkillRecord) -> Result<Self, String> {
        let session = root_session(id)?;
        let store = started_store(vec![record], &session)?;
        let fs = MemoryFs::default();
        seed_skill_file(&fs);
        Ok(Self {
            session,
            store,
            fs,
            clock: FixedClock::at(1_000),
        })
    }

    fn deps(&self) -> LoadDeps<'_> {
        LoadDeps {
            store: &self.store,
            fs: &self.fs,
            clock: &self.clock,
        }
    }

    fn read_unbound(&self) -> Result<LoadSkillOutput, ApplicationError> {
        let request = LoadSkillRequest {
            session: None,
            ..load_request(&self.session, DeliveryChannel::Cli, 1)
        };
        stage_skill_load(&self.deps(), &request)
    }
}

#[test]
fn concurrent_pending_load_refuses_to_return_skill_bytes() -> Result<(), String> {
    let fixture = LoadFixture::new("pending-conflict")?;
    let deps = fixture.deps();
    let first = stage_sql_opt(&deps, &fixture.session, DeliveryChannel::Cli, 10)?;
    let request = load_request(&fixture.session, DeliveryChannel::Cli, 11);

    let outcome = stage_skill_load(&deps, &request);

    assert_eq!(first.stage_outcome, Some(LoadStageOutcome::Staged));
    assert_eq!(
        outcome,
        Err(ApplicationError::SessionBindingConflict(
            "load staging refused: PendingConflict".into()
        ))
    );
    Ok(())
}

#[test]
fn bound_load_returns_distinct_duplicate_receipt_outcome() -> Result<(), String> {
    let fixture = LoadFixture::new("stage-replay")?;
    let deps = fixture.deps();
    let request = load_request(&fixture.session, DeliveryChannel::Mcp, 10);
    let first = stage_skill_load(&deps, &request).map_err(|err| err.to_string())?;

    let replay = stage_skill_load(&deps, &request);

    assert_eq!(first.stage_outcome, Some(LoadStageOutcome::Staged));
    assert_eq!(
        replay,
        Err(ApplicationError::SessionBindingConflict(
            "load staging refused: DuplicateReceipt".into()
        ))
    );
    Ok(())
}

#[test]
fn explicit_resource_heading_matches_case_insensitively() -> Result<(), String> {
    let fixture = LoadFixture::new("resource-section")?;
    fixture.fs.resources.borrow_mut().insert(
        ("skills/sql-opt".into(), "guide.md".into()),
        guide("# Intro\nfirst\n# Query Plan\nselected\n## Example\nexample\n# Further Reading\nlast\n"),
    );
    let deps = fixture.deps();
    let request = ReadResourceRequest {
        section: Some(" QUERY    PLAN ".into()),
        max_bytes: None,
        ..guide_request()
    };

    let outcome = read_skill_resource(&deps, &request).map_err(|err| err.to_string())?;

    assert_eq!(
        outcome.content,
        "# Query Plan\nselected\n## Example\nexample\n"
    );
    assert_eq!(outcome.rel_path, "guide.md");
    Ok(())
}

#[test]
fn rejects_reported_byte_count_mismatching_the_body() -> Result<(), String> {
    let reported = BODY.len() as u64 + 1;
    let fixture = LoadFixture::with_record(
        "read-count",
        IndexedSkillRecord {
            bytes: reported,
            ..canonical_record()
        },
    )?;
    fixture
        .fs
        .files
        .borrow_mut()
        .get_mut("skills/sql-opt/SKILL.md")
        .ok_or_else(|| "missing fixture file".to_string())?
        .total_bytes = reported;

    let result = fixture.read_unbound();

    assert_eq!(
        result,
        Err(ApplicationError::FingerprintMismatch("sql-opt".into()))
    );
    Ok(())
}

#[test]
fn rejects_catalog_byte_count_mismatching_the_read() -> Result<(), String> {
    let fixture = LoadFixture::with_record(
        "catalog-count",
        IndexedSkillRecord {
            bytes: BODY.len() as u64 + 1,
            ..canonical_record()
        },
    )?;

    let result = fixture.read_unbound();

    assert_eq!(
        result,
        Err(ApplicationError::FingerprintMismatch("sql-opt".into()))
    );
    Ok(())
}

#[test]
fn rejects_catalog_digest_mismatching_the_verified_body() -> Result<(), String> {
    let fixture = LoadFixture::with_record(
        "catalog-digest",
        IndexedSkillRecord {
            digest: format!("sha256:{}", "0".repeat(64)),
            ..canonical_record()
        },
    )?;

    let result = fixture.read_unbound();

    assert_eq!(
        result,
        Err(ApplicationError::FingerprintMismatch("sql-opt".into()))
    );
    Ok(())
}

#[test]
fn rejects_catalog_version_mismatching_the_resource_manifest() -> Result<(), String> {
    let fixture = LoadFixture::with_record(
        "catalog-manifest",
        IndexedSkillRecord {
            resources: vec![reference(
                "references/a.md",
                15,
                "486f2687b277e8212996f8e183826c20c872dc83d17ae3cb5693e6e36ce1bd38",
            )],
            resource_count: 1,
            ..canonical_record()
        },
    )?;

    let result = fixture.read_unbound();

    assert_eq!(
        result,
        Err(ApplicationError::FingerprintMismatch("sql-opt".into()))
    );
    Ok(())
}

fn reference(rel_path: &str, bytes: u64, sha256: &str) -> ResourceEntry {
    ResourceEntry {
        rel_path: rel_path.into(),
        kind: "reference".into(),
        bytes,
        sha256: sha256.into(),
    }
}

fn reference_file(name: &str, body: &str) -> ReadFileResult {
    let parent = ObjId { dev: 1, ino: 23 };
    let mut read = guide(body);
    read.observations = vec![
        WalkStepObservation {
            parent_id: DIRECTORY,
            component: "references".into(),
            entry: WalkEntry::DirEntry { dir_id: parent },
        },
        WalkStepObservation {
            parent_id: parent,
            component: name.into(),
            entry: WalkEntry::ResolvedFile {
                identity: PinnedFileIdentity {
                    root_id: DIRECTORY,
                    file_handle: read.file_obj_id,
                    display_path: vec!["sql-opt".into(), "references".into(), name.into()],
                },
            },
        },
    ];
    read
}

#[test]
fn substring_matches_across_reference_files_are_ambiguous() -> Result<(), String> {
    let mut record = canonical_record();
    record.key.version_hash =
        "sha256:976c7136488318a00b8f0148dc3a38ba62ac78326bdb7b4616c6050d11e117a1".into();
    record.resources = vec![
        reference(
            "references/a.md",
            15,
            "486f2687b277e8212996f8e183826c20c872dc83d17ae3cb5693e6e36ce1bd38",
        ),
        reference(
            "references/b.md",
            17,
            "32cfcd38065b2abff4a738b2c405dbd7882beb7b057f575d8f805d0d9e466cc6",
        ),
    ];
    record.resource_count = 2;
    let fixture = LoadFixture::with_record("tied-reference-heading", record)?;
    fixture.fs.resources.borrow_mut().extend([
        (
            ("skills/sql-opt".into(), "references/a.md".into()),
            reference_file("a.md", "# Query plan\nA\n"),
        ),
        (
            ("skills/sql-opt".into(), "references/b.md".into()),
            reference_file("b.md", "# Query tuning\nB\n"),
        ),
    ]);
    let request = ReadResourceRequest {
        rel_path: String::new(),
        section: Some("query".into()),
        ..guide_request()
    };

    let outcome = read_skill_resource(&fixture.deps(), &request);

    assert_eq!(
        outcome,
        Err(ApplicationError::AmbiguousResource {
            section: "query".into(),
            candidates: vec!["references/a.md".into(), "references/b.md".into()],
        })
    );
    Ok(())
}
