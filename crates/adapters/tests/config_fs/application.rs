use std::{fs, path::Path};

use skill_issue_adapters::{clock::SystemClock, sqlite_store::SqliteStore};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{
        ClockPort, LibraryFsPort, LifecycleTransition, LoadStageOutcome, SessionEventMeta,
        StateStorePort,
    },
    pull::{
        LoadDeps, LoadSkillRequest, ReadResourceRequest, read_skill_resource, stage_skill_load,
    },
    push::tool_observe::{
        HostReceiptEvidence, ToolInput, ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest,
        handle_tool_observed,
    },
};
use skill_issue_domain::{
    governor::{NativeOrigin, Visibility},
    session::{DeliveryChannel, HarnessNamespace, ScopeKey, SessionRef},
};

use super::{Library, TestResult, library};

fn path_text(path: &Path) -> TestResult<String> {
    Ok(path
        .to_str()
        .ok_or("Fixture path must be UTF-8")?
        .to_owned())
}

fn registered(lib: &Library, project: &Path) -> TestResult<(SqliteStore, SessionRef)> {
    let fs = &lib.adapter;
    let store = SqliteStore::open(lib.home.path().join("state.db"))?;
    index_library(
        &IndexDeps { store: &store, fs },
        std::slice::from_ref(&lib.root),
    )?;
    let project = path_text(project)?;
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new(&project, &project),
        "bound",
    )?;
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: session.clone(),
        source_id: "start".into(),
        event_ts_ms: i64::try_from(SystemClock.now_ms())?,
    }))?;
    Ok((store, session))
}

#[test]
fn indexed_skill_stages_with_the_prefixed_file_digest() -> TestResult {
    // Arrange
    let lib = library()?;
    let (store, session) = registered(&lib, lib.home.path())?;
    let req = LoadSkillRequest {
        skill_id: "format".into(),
        project_root: session.scope.project_root.clone(),
        root: lib.root.clone(),
        channel: DeliveryChannel::Mcp,
        expected_fingerprint: None,
        session: Some(session),
        invocation_id: 7,
        deadline_ms: i64::try_from(SystemClock.now_ms())? + 10_000,
    };
    let deps = LoadDeps {
        store: &store,
        fs: &lib.adapter,
        clock: &SystemClock,
    };
    // Act
    let loaded = stage_skill_load(&deps, &req)?;
    // Assert
    assert_eq!(loaded.stage_outcome, Some(LoadStageOutcome::Staged));
    assert_eq!(
        loaded.file_sha256,
        format!(
            "sha256:{}",
            lib.adapter.sha256_hex(loaded.content.as_bytes())
        )
    );
    Ok(())
}

#[test]
fn indexed_resource_is_returned_via_the_verified_skill_directory() -> TestResult {
    // Arrange
    let lib = library()?;
    let (store, session) = registered(&lib, lib.home.path())?;
    let deps = LoadDeps {
        store: &store,
        fs: &lib.adapter,
        clock: &SystemClock,
    };
    let req = ReadResourceRequest {
        skill_id: "format".into(),
        project_root: session.scope.project_root,
        root: lib.root.clone(),
        rel_path: "references/guide.md".into(),
        section: None,
        expected_fingerprint: None,
        offset_bytes: 0,
        max_bytes: None,
    };
    // Act
    let loaded = read_skill_resource(&deps, &req)?;
    // Assert
    assert_eq!(loaded.content, "Guide\n");
    assert_eq!(
        loaded.sha256,
        format!("sha256:{}", lib.adapter.sha256_hex(b"Guide\n"))
    );
    Ok(())
}

fn observed(session: SessionRef, operand: String) -> ToolObserveRequest {
    let now = i64::try_from(SystemClock.now_ms()).unwrap_or(i64::MAX);
    ToolObserveRequest {
        session,
        tool_id: "native-read".into(),
        workspace_rel_path: None,
        host_receipt: None,
        event_ts_ms: now,
        input: ToolInput::ReadFile {
            path: operand,
            success: Some(true),
            visible: Visibility::Complete,
            has_range: false,
            has_filter: false,
        },
    }
}

#[test]
fn external_tool_operand_does_not_degrade_workspace_observation() -> TestResult {
    // Arrange
    let lib = library()?;
    let workspace = lib.home.path().join("workspace");
    fs::create_dir(&workspace)?;
    let external = lib.home.path().join("main.rs");
    fs::write(&external, "")?;
    fs::write(workspace.join("main.rs"), "")?;
    let (store, session) = registered(&lib, &workspace)?;
    let deps = ToolObserveDeps {
        store: &store,
        fs: &lib.adapter,
        clock: &SystemClock,
    };
    let req = observed(session, path_text(&external)?);
    // Act
    let result = handle_tool_observed(&deps, &req);
    // Assert
    assert_eq!(result, ToolObserveOutcome::NoOp);
    Ok(())
}

#[test]
#[cfg(unix)]
fn workspace_root_alias_resolves_through_tool_observation() -> TestResult {
    // Arrange
    let lib = library()?;
    let workspace = lib.home.path().join("workspace");
    let alias = lib.home.path().join("alias");
    fs::create_dir(&workspace)?;
    std::os::unix::fs::symlink(&workspace, &alias)?;
    fs::write(workspace.join("main.rs"), "")?;
    let (store, session) = registered(&lib, &workspace)?;
    let deps = ToolObserveDeps {
        store: &store,
        fs: &lib.adapter,
        clock: &SystemClock,
    };
    let req = observed(session, path_text(&alias.join("main.rs"))?);
    let root = path_text(&workspace)?;
    // Act
    let result = handle_tool_observed(&deps, &req);
    let relative = lib.adapter.resolve_workspace_operand(&root, "main.rs")?;
    // Assert
    assert_eq!(
        result,
        ToolObserveOutcome::TouchRecorded { strong: 1, weak: 0 }
    );
    assert_eq!(relative.as_deref(), Some("main.rs"));
    Ok(())
}

#[test]
fn indexed_artifact_promotes_an_authenticated_native_receipt() -> TestResult {
    // Arrange
    let lib = library()?;
    let workspace = lib.home.path().join("workspace");
    fs::create_dir(&workspace)?;
    let (store, session) = registered(&lib, &workspace)?;
    let row = store
        .load_skill_record(&session.scope.project_root, "format")?
        .ok_or("Missing record")?;
    let path = dunce::canonicalize(Path::new(&lib.root.root_path).join(&row.rel_path))?;
    let operand = path_text(&path)?;
    let read = lib.adapter.read_contained_file(&lib.root, &row.rel_path)?;
    let mut req = observed(session.clone(), operand.clone());
    let receipt_ts_ms = req.event_ts_ms;
    req.host_receipt = Some(HostReceiptEvidence {
        origin: NativeOrigin::Unsolicited,
        pending_origin_retained: false,
        pending_slot_matches: false,
        invocation_id: 0,
        skill_key: row.key,
        observed_path: operand,
        observed_handle: read.file_obj_id.ino,
        observed_bytes: read.total_bytes,
        observed_digest: format!("sha256:{}", read.sha256),
        receipt_ts_ms,
    });
    let deps = ToolObserveDeps {
        store: &store,
        fs: &lib.adapter,
        clock: &SystemClock,
    };
    // Act
    let result = handle_tool_observed(&deps, &req);
    // Assert
    assert_eq!(result, ToolObserveOutcome::DeliveredUnsolicited);
    Ok(())
}

#[test]
fn workspace_touch_replay_is_deduplicated_by_tool_id_across_reopen() -> TestResult {
    // Arrange
    let lib = library()?;
    let workspace = lib.home.path().join("workspace");
    fs::create_dir(&workspace)?;
    let file = workspace.join("schema.sql");
    fs::write(&file, "")?;
    let (store, session) = registered(&lib, &workspace)?;
    let req = observed(session.clone(), path_text(&file)?);
    let deps = ToolObserveDeps {
        store: &store,
        fs: &lib.adapter,
        clock: &SystemClock,
    };
    // Act
    let first = handle_tool_observed(&deps, &req);
    let before = store.load_session_snapshot(&session, SystemClock.now_ms())?;
    let reopened = SqliteStore::open(store.path())?;
    let replay = handle_tool_observed(
        &ToolObserveDeps {
            store: &reopened,
            ..deps
        },
        &req,
    );
    let after = reopened.load_session_snapshot(&session, SystemClock.now_ms())?;
    // Assert
    assert_eq!(
        first,
        ToolObserveOutcome::TouchRecorded { strong: 4, weak: 0 }
    );
    assert_eq!(replay, ToolObserveOutcome::NoOp);
    assert_eq!(after, before);
    Ok(())
}

#[test]
fn validate_library_preserves_independent_orphans_without_duplicate_ids() -> TestResult {
    use skill_issue_application::library::{ValidateDeps, validate_library};
    use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};

    // Arrange
    let home = tempfile::tempdir()?;
    let root = home.path().join(".agents");
    fs::create_dir_all(root.join("one/references"))?;
    fs::create_dir_all(root.join("two/scripts"))?;
    fs::write(root.join("one/references/guide.md"), "# Guide")?;
    fs::write(root.join("two/scripts/sample.sh"), "exit 1")?;
    let roots = [super::ScopedSkillRoot {
        root_path: path_text(&root)?,
        scope_root_id: "global".into(),
        scope_kind: super::RootKind::Global,
        project_key: None,
        priority: 10,
        portable_namespace: Some("global".into()),
    }];
    let fs = super::ContainedLibraryFs::new(roots.clone(), home.path().join("backups"))?;

    // Act
    let summary = validate_library(&ValidateDeps { fs: &fs }, &roots)?;
    let issues: Vec<_> = summary
        .entries
        .iter()
        .flat_map(|entry| {
            entry
                .diagnostics
                .iter()
                .map(|issue| (entry.rel_path.as_str(), issue.code, issue.severity))
        })
        .collect();

    // Assert
    assert_eq!(summary.total_diagnostics, 2);
    assert_eq!(
        summary
            .entries
            .iter()
            .map(|entry| entry.skill_id.as_ref())
            .collect::<Vec<_>>(),
        [None, None]
    );
    assert_eq!(
        issues,
        [
            (
                "one",
                SkillIssueCode::MissingSkillMd,
                SkillIssueSeverity::Warning
            ),
            (
                "two",
                SkillIssueCode::MissingSkillMd,
                SkillIssueSeverity::Warning
            ),
        ]
    );
    Ok(())
}
