use skill_issue_application::ports::ArtifactStat;
use skill_issue_application::push::{
    HostReceiptEvidence, PushDeps, PushOutcome, ToolInput, ToolObserveDeps, ToolObserveOutcome,
    ToolObserveRequest, handle_tool_observed, handle_user_prompt,
};
use skill_issue_domain::governor::{NativeOrigin, ReadClass, Visibility, classify_shell_command};
use skill_issue_domain::session::{BindingStatus, DeliveryChannel, SkillKey};

use crate::fixtures::memory_store::MemoryCache;
use crate::fixtures::mock_scorer::MockScorer;
use crate::fixtures::system_fakes::{FixedClock, MemoryFs, StaticConfig};
use crate::fixtures::{ROOT_ID, make_skill_record, prompt_req, root_session, started_store};

const SKILL_PATH: &str = "/home/dev/.agents/skills/sql-opt/SKILL.md";

fn receipt_for(origin: NativeOrigin, ts: i64) -> HostReceiptEvidence {
    HostReceiptEvidence {
        origin,
        pending_origin_retained: false,
        pending_slot_matches: false,
        invocation_id: 0,
        skill_key: SkillKey::new(ROOT_ID, "sql-opt", "sha256:fp-sql-opt"),
        expected_path: SKILL_PATH.into(),
        expected_handle: 42,
        canonical_path: SKILL_PATH.into(),
        receipt_ts_ms: ts,
    }
}

#[test]
fn workspace_sql_read_records_touch_and_prevents_stable_ack() -> Result<(), String> {
    let sref = root_session("t1")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, cache, scorer, clock) = (
        MemoryFs::default(),
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(1_000),
    );
    scorer
        .noul_queue
        .borrow_mut()
        .push_back(MockScorer::score_single(0, 7_500));
    scorer
        .noul_queue
        .borrow_mut()
        .push_back(MockScorer::score_single(0, 7_800));
    let cfg = StaticConfig::valid()?;
    let push_deps = PushDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };
    let obs_deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let first = handle_user_prompt(
        &push_deps,
        &prompt_req(sref.clone(), "p1", "initial", 1_000),
    );
    assert!(matches!(first, PushOutcome::Recommended(_)));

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
    clock.set(5_000);
    let after = handle_user_prompt(&push_deps, &prompt_req(sref, "p2", "ok", 5_000));

    assert!(matches!(touched, ToolObserveOutcome::TouchRecorded { strong, .. } if strong != 0));
    assert!(matches!(after, PushOutcome::Recommended(_)));
    assert_eq!(scorer.total_posts(), 2);
    Ok(())
}

#[test]
fn filtered_head_or_cat_n_never_promotes_delivery() -> Result<(), String> {
    let sref = root_session("t2")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(1_000));
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let receipt = receipt_for(NativeOrigin::Unsolicited, 1_000);

    let head_res = handle_tool_observed(
        &deps,
        &ToolObserveRequest {
            session: sref.clone(),
            tool_id: "c1".into(),
            input: ToolInput::ShellCommand {
                command: format!("head -n 20 {SKILL_PATH}"),
                success: Some(true),
                visible: Visibility::Complete,
            },
            workspace_rel_path: None,
            host_receipt: Some(receipt.clone()),
            event_ts_ms: 1_000,
        },
    );
    let cat_n_res = handle_tool_observed(
        &deps,
        &ToolObserveRequest {
            session: sref,
            tool_id: "c2".into(),
            input: ToolInput::ShellCommand {
                command: format!("cat -n {SKILL_PATH}"),
                success: Some(true),
                visible: Visibility::Complete,
            },
            workspace_rel_path: None,
            host_receipt: Some(receipt),
            event_ts_ms: 1_500,
        },
    );

    assert!(matches!(
        classify_shell_command("cat -n SKILL.md", Some(true), Visibility::Complete),
        ReadClass::PartialOrFilteredRead(_)
    ));
    assert_eq!(head_res, ToolObserveOutcome::NoOp);
    assert_eq!(cat_n_res, ToolObserveOutcome::NoOp);
    Ok(())
}

#[test]
fn full_cat_with_authenticated_receipt_promotes_native_delivery() -> Result<(), String> {
    let sref = root_session("t3")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let (fs, clock) = (MemoryFs::default(), FixedClock::at(2_000));
    fs.stats.borrow_mut().insert(
        SKILL_PATH.into(),
        ArtifactStat {
            canonical_path: SKILL_PATH.into(),
            file_handle: 42,
            utf8_bytes: 64,
            digest: "sha256:file-sql-opt".into(),
        },
    );
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let key = SkillKey::new(ROOT_ID, "sql-opt", "sha256:fp-sql-opt");

    let out = handle_tool_observed(
        &deps,
        &ToolObserveRequest {
            session: sref.clone(),
            tool_id: "call-full".into(),
            input: ToolInput::ShellCommand {
                command: format!("cat {SKILL_PATH}"),
                success: Some(true),
                visible: Visibility::Complete,
            },
            workspace_rel_path: None,
            host_receipt: Some(receipt_for(NativeOrigin::Unsolicited, 2_000)),
            event_ts_ms: 2_000,
        },
    );

    assert_eq!(out, ToolObserveOutcome::DeliveredUnsolicited);
    let binding = store
        .registry
        .borrow()
        .sessions
        .get(&sref.key)
        .and_then(|s| s.bindings.get(&key.slot_id()))
        .cloned();
    assert_eq!(
        binding.as_ref().map(|b| &b.status),
        Some(&BindingStatus::Delivered)
    );
    assert_eq!(
        binding.and_then(|b| b.delivered_via),
        Some(DeliveryChannel::Native)
    );
    Ok(())
}
