use skill_issue_application::pull::{
    ConfirmLoadOutcome, ConfirmLoadRequest, confirm_skill_load_terminal, resolve_skill_record,
};
use skill_issue_domain::session::TransitionOutcome;

use super::*;

macro_rules! resolve_case {
    ($test:ident, $needle:literal, $expected:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let session = root_session(stringify!($test))?;
            let mut distractor = make_skill_record("blocked", "Guide");
            distractor.name = "Query Plan".into();
            distractor.available = false;
            let mut selected = make_skill_record("tune-agent", "Guide");
            selected.name = "Query Plan".into();
            let other = make_skill_record("other", "Guide");
            let store = started_store(vec![distractor, other, selected], &session)?;

            // Act
            let record = resolve_skill_record(&store, PROJECT_ROOT, $needle)
                .map_err(|error| error.to_string())?;
            let skill_id = record.as_ref().map(|row| row.key.skill_id.as_str());

            // Assert
            assert_eq!(skill_id, $expected);
            Ok(())
        }
    };
}

resolve_case!(matches_casefolded_id, " TUNE-AGENT ", Some("tune-agent"));
resolve_case!(
    matches_casefolded_display_name,
    " QUERY PLAN ",
    Some("tune-agent")
);
resolve_case!(matches_agent_suffix, " Tune ", Some("tune-agent"));
resolve_case!(absent_selector_has_no_fallback, "missing", None);

macro_rules! stage_guard {
    ($test:ident, $change:expr, $expected:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let session = root_session(stringify!($test))?;
            let store = started_store(vec![canonical_record()], &session)?;
            let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
            seed_skill_file(&fs)?;
            let mut req = load_request(&session, DeliveryChannel::Cli, 1);
            req.session = None;
            $change(&store, &fs, &mut req)?;
            let deps = LoadDeps {
                store: &store,
                fs: &fs,
                clock: &clock,
            };

            // Act
            let result = stage_skill_load(&deps, &req).map(|output| output.content_fingerprint);

            // Assert
            assert_eq!(result, $expected);
            Ok(())
        }
    };
}

stage_guard!(
    matching_project_and_artifact_are_accepted,
    |store: &crate::fixtures::memory_store::MemoryStore,
     _: &MemoryFs,
     req: &mut LoadSkillRequest| {
        req.root.project_key = Some(PROJECT_ROOT.into());
        *store.roots.borrow_mut() = vec![req.root.clone()];
        req.expected_fingerprint = Some(CATALOG_SHA.into());
        Ok::<(), String>(())
    },
    Ok(CATALOG_SHA.into())
);

stage_guard!(
    rejects_root_from_another_project,
    |store: &crate::fixtures::memory_store::MemoryStore,
     _: &MemoryFs,
     req: &mut LoadSkillRequest| {
        req.root.project_key = Some("/another-project".into());
        *store.roots.borrow_mut() = vec![req.root.clone()];
        Ok::<(), String>(())
    },
    Err(ApplicationError::FingerprintMismatch("sql-opt".into()))
);

stage_guard!(
    rejects_pinned_file_handle_mismatch,
    |_, fs: &MemoryFs, _: &mut LoadSkillRequest| {
        fs.files
            .borrow_mut()
            .get_mut("skills/sql-opt/SKILL.md")
            .ok_or_else(|| "missing seeded skill".to_string())?
            .file_obj_id
            .ino = 100;
        Ok::<(), String>(())
    },
    Err(ApplicationError::FingerprintMismatch("sql-opt".into()))
);

#[test]
fn applied_receipt_reports_confirmed_delivery() -> Result<(), String> {
    // Arrange
    let session = root_session("applied-receipt")?;
    let record = canonical_record();
    let store = started_store(vec![record.clone()], &session)?;
    store.terminals.set(
        (session.clone(), record.key.clone(), 9),
        TransitionOutcome::Applied,
    );
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    let deps = LoadDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let request = ConfirmLoadRequest {
        session,
        skill_key: record.key,
        invocation_id: 9,
        channel: DeliveryChannel::Cli,
        model_visible_bytes: record.bytes,
        model_visible_sha256: record.digest,
        receipt_ts_ms: 1_000,
        whole_untransformed: true,
        event_ts_ms: 1_000,
    };

    // Act
    let actual = confirm_skill_load_terminal(&deps, &request);

    // Assert
    assert_eq!(
        actual,
        Ok(ConfirmLoadOutcome {
            transition: TransitionOutcome::Applied,
            delivery_state: "delivered"
        })
    );
    Ok(())
}
