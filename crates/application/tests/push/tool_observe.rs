use skill_issue_application::ApplicationError;
use skill_issue_application::ports::ArtifactStat;
use skill_issue_application::push::{
    HostReceiptEvidence, ToolInput, ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest,
    handle_tool_observed,
};
use skill_issue_domain::governor::{NativeOrigin, Visibility};
use skill_issue_domain::session::{SessionRef, SkillKey, TransitionOutcome};

use crate::fixtures::system_fakes::{FixedClock, MemoryFs};
use crate::fixtures::{ROOT_ID, make_skill_record, root_session, started_store};

const SKILL_PATH: &str = "/home/dev/.agents/skills/sql-opt/SKILL.md";

mod mcp_load;
mod receipts;

fn receipt_with_digest(digest: &str, ts: i64) -> HostReceiptEvidence {
    HostReceiptEvidence {
        origin: NativeOrigin::Unsolicited,
        pending_origin_retained: false,
        pending_slot_matches: false,
        invocation_id: 0,
        skill_key: SkillKey::new(ROOT_ID, "sql-opt", "sha256:fp-sql-opt"),
        observed_path: SKILL_PATH.into(),
        observed_handle: 42,
        observed_bytes: 64,
        observed_digest: digest.into(),
        receipt_ts_ms: ts,
    }
}

fn seed_artifact(fs: &MemoryFs) {
    fs.stats.borrow_mut().insert(
        (ROOT_ID.into(), SKILL_PATH.into()),
        Ok(Some(ArtifactStat {
            canonical_path: SKILL_PATH.into(),
            file_handle: 42,
            utf8_bytes: 64,
            digest: "sha256:file-sql-opt".into(),
        })),
    );
}

fn artifact_read(
    session: SessionRef,
    id: &str,
    receipt: HostReceiptEvidence,
) -> ToolObserveRequest {
    ToolObserveRequest {
        session,
        tool_id: id.into(),
        input: ToolInput::ShellCommand {
            command: format!("cat {SKILL_PATH}"),
            success: Some(true),
            visible: Visibility::Complete,
        },
        workspace_rel_path: None,
        event_ts_ms: receipt.receipt_ts_ms,
        host_receipt: Some(receipt),
    }
}

#[test]
fn workspace_sql_read_records_the_classified_touch() -> Result<(), String> {
    // Arrange
    let sref = root_session("t1")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(2_000));
    let obs_deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    store.touches.set((sref.clone(), "call-sql".into()), true);
    // Act
    let touched = handle_tool_observed(
        &obs_deps,
        &ToolObserveRequest {
            session: sref.clone(),
            tool_id: "call-sql".into(),
            input: ToolInput::ReadFile {
                path: "/repo/db/schema.sql".into(),
                success: Some(true),
                visible: Visibility::Complete,
                has_range: false,
                has_filter: false,
            },
            workspace_rel_path: Some("db/schema.sql".into()),
            host_receipt: None,
            event_ts_ms: 2_000,
        },
    );
    // Assert
    assert_eq!(
        touched,
        ToolObserveOutcome::TouchRecorded {
            strong: 1 << 2,
            weak: 0,
        }
    );
    assert_eq!(
        *store.touch_calls.borrow(),
        [(
            sref,
            "call-sql".into(),
            skill_issue_domain::governor::TouchSet { strong: 4, weak: 0 },
            2_000
        )]
    );
    Ok(())
}

#[test]
fn failed_workspace_read_never_records_touch() -> Result<(), String> {
    let sref = root_session("t-fail")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };

    let out = handle_tool_observed(
        &deps,
        &ToolObserveRequest {
            session: sref,
            tool_id: "call-fail".into(),
            input: ToolInput::ReadFile {
                path: "/repo/db/schema.sql".into(),
                success: Some(false),
                visible: Visibility::Complete,
                has_range: false,
                has_filter: false,
            },
            workspace_rel_path: Some("db/schema.sql".into()),
            host_receipt: None,
            event_ts_ms: 2_000,
        },
    );

    assert_eq!(out, ToolObserveOutcome::NoOp);
    Ok(())
}

#[test]
fn filtered_head_never_promotes_even_with_promotable_artifact() -> Result<(), String> {
    let (sref, store, fs, clock) = native_fixture("t2", 1_000)?;
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };

    let out = handle_tool_observed(
        &deps,
        &ToolObserveRequest {
            session: sref,
            tool_id: "c1".into(),
            input: ToolInput::ShellCommand {
                command: format!("head -n 20 {SKILL_PATH}"),
                success: Some(true),
                visible: Visibility::Complete,
            },
            workspace_rel_path: None,
            host_receipt: Some(receipt_with_digest("sha256:file-sql-opt", 1_000)),
            event_ts_ms: 1_000,
        },
    );

    assert_eq!(out, ToolObserveOutcome::NoOp);
    Ok(())
}

#[test]
fn full_cat_with_authenticated_receipt_promotes_native_delivery() -> Result<(), String> {
    let (sref, store, fs, clock) = native_fixture("t3", 2_000)?;
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let key = SkillKey::new(ROOT_ID, "sql-opt", "sha256:fp-sql-opt");

    store.native_reads.set(
        (sref.clone(), key.clone(), 2_000),
        TransitionOutcome::Applied,
    );
    // Act
    let out = handle_tool_observed(
        &deps,
        &artifact_read(
            sref.clone(),
            "call-full",
            receipt_with_digest("sha256:file-sql-opt", 2_000),
        ),
    );

    // Assert
    let calls = store.native_calls.borrow();
    assert_eq!(out, ToolObserveOutcome::DeliveredUnsolicited);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].session, sref);
    assert_eq!(calls[0].key, key);
    assert_eq!(calls[0].event_ts_ms, 2_000);
    assert_eq!(calls[0].receipt_ts_ms, 2_000);
    assert!(store.terminal_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn native_receipt_with_mismatched_catalog_digest_is_rejected() -> Result<(), String> {
    let (sref, store, fs, clock) = native_fixture("t4", 2_000)?;
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };

    let out = handle_tool_observed(
        &deps,
        &artifact_read(
            sref,
            "call-bad",
            receipt_with_digest("sha256:tampered-digest", 2_000),
        ),
    );

    assert_eq!(out, ToolObserveOutcome::NoOp);
    Ok(())
}

#[test]
fn unavailable_or_stale_key_short_circuits_before_stat_error() -> Result<(), String> {
    let sref = root_session("t-unavail")?;
    let mut rec = make_skill_record("sql-opt", "SQL tuning");
    rec.available = false;
    let store = started_store(vec![rec], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(2_000));
    fs.stats.borrow_mut().insert(
        (ROOT_ID.into(), SKILL_PATH.into()),
        Err(ApplicationError::IoError("permission denied".into())),
    );
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };

    let unavail_out = handle_tool_observed(
        &deps,
        &artifact_read(
            sref.clone(),
            "call-unavail",
            receipt_with_digest("sha256:file-sql-opt", 2_000),
        ),
    );

    let live_sref = root_session("t-stale-key")?;
    let live_store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &live_sref)?;
    let live_deps = ToolObserveDeps {
        store: &live_store,
        fs: &fs,
        clock: &clock,
    };
    let mut stale_receipt = receipt_with_digest("sha256:file-sql-opt", 2_000);
    stale_receipt.skill_key.version_hash = "sha256:older-fp".into();
    let stale_out = handle_tool_observed(
        &live_deps,
        &artifact_read(live_sref.clone(), "call-stale-key", stale_receipt),
    );

    assert_eq!(unavail_out, ToolObserveOutcome::NoOp);
    assert_eq!(stale_out, ToolObserveOutcome::NoOp);
    assert!(store.native_calls.borrow().is_empty());
    assert!(live_store.native_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn native_promotion_requires_both_live_stat_bytes_and_digest_to_match_catalog() -> Result<(), String>
{
    let (sref, store, fs, clock) = native_fixture("t-stat-dim", 2_000)?;
    fs.stats.borrow_mut().insert(
        (ROOT_ID.into(), SKILL_PATH.into()),
        Ok(Some(ArtifactStat {
            canonical_path: SKILL_PATH.into(),
            file_handle: 42,
            utf8_bytes: 64,
            digest: "sha256:same-len-different-bytes".into(),
        })),
    );
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let same_len_diff_digest = handle_tool_observed(
        &deps,
        &artifact_read(
            sref.clone(),
            "call-same-len",
            receipt_with_digest("sha256:file-sql-opt", 2_000),
        ),
    );

    fs.stats.borrow_mut().insert(
        (ROOT_ID.into(), SKILL_PATH.into()),
        Ok(Some(ArtifactStat {
            canonical_path: SKILL_PATH.into(),
            file_handle: 42,
            utf8_bytes: 65,
            digest: "sha256:file-sql-opt".into(),
        })),
    );
    let diff_len_same_digest = handle_tool_observed(
        &deps,
        &artifact_read(
            sref.clone(),
            "call-diff-len",
            receipt_with_digest("sha256:file-sql-opt", 2_000),
        ),
    );

    assert_eq!(same_len_diff_digest, ToolObserveOutcome::NoOp);
    assert_eq!(diff_len_same_digest, ToolObserveOutcome::NoOp);
    assert!(store.native_calls.borrow().is_empty());
    Ok(())
}

fn native_fixture(
    id: &str,
    now: u64,
) -> Result<
    (
        SessionRef,
        crate::fixtures::memory_store::MemoryStore,
        MemoryFs,
        FixedClock,
    ),
    String,
> {
    let session = root_session(id)?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &session)?;
    let fs = MemoryFs::default();
    seed_artifact(&fs);
    Ok((session, store, fs, FixedClock::at(now)))
}
