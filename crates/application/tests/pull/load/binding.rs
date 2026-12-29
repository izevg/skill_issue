use super::*;
use skill_issue_application::ports::LoadStageOutcome;

struct LoadFixture {
    session: SessionRef,
    store: crate::fixtures::memory_store::MemoryStore,
    fs: MemoryFs,
    clock: FixedClock,
}

impl LoadFixture {
    fn new(id: &str) -> Result<Self, String> {
        let session = root_session(id)?;
        let store = started_store(vec![canonical_record()], &session)?;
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
