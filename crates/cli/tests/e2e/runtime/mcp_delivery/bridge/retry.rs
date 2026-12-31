use super::super::codex_post_tool;
use super::*;
use skill_issue_domain::session::PRUNE_HORIZON_MS;
use std::sync::Arc;

struct Fixed(u64);

impl ClockPort for Fixed {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

struct Gateway {
    env: BridgeEnv,
    session: SessionRef,
    frame: Value,
    at: i64,
}

impl Gateway {
    fn new() -> TestResult<Self> {
        let (env, at, session) = BridgeEnv::open_with_session("gateway")?;
        let result = call_centralized_mcp_load(&env.sandbox, env.sandbox.project(), "pdf-extract")?;
        let frame = codex_post_tool("gateway", env.sandbox.project(), Some("call"), Some(result));
        Ok(Self {
            env,
            session,
            frame,
            at,
        })
    }

    fn dispatch(&self, session: &SessionRef, receipt: Option<McpInsertion>) -> TestResult {
        self.env
            .observe(session, &self.frame, "call", self.at, receipt)?;
        Ok(())
    }

    fn receipt(&self) -> TestResult<McpInsertion> {
        self.env.insertion(&self.session, "call", None, self.at)
    }

    fn advance(&mut self, delta: i64) -> TestResult {
        self.env.store = SqliteStore::open_with_clock(
            self.env.store.path(),
            Arc::new(Fixed((self.at + delta).try_into()?)),
        )?;
        Ok(())
    }

    fn pending(&self) -> TestResult<PendingSlot> {
        let Some((BindingStatus::LoadPending(slot), None)) =
            self.env.first_binding(&self.session)?
        else {
            return Err("missing pending gateway request".into());
        };
        Ok(slot)
    }
}

#[test]
fn delayed_confirmation_completes_exact_open_request_once() -> TestResult {
    let mut case = Gateway::new()?;
    case.dispatch(&case.session, None)?;
    let before = case.pending()?;
    case.advance(15000)?;
    case.dispatch(&case.session, None)?;
    let retried = case.pending()?;
    let receipt = case.receipt()?;

    case.dispatch(&case.session, Some(receipt.clone()))?;
    let delivered = case.env.first_binding(&case.session)?;
    case.dispatch(&case.session, Some(receipt))?;
    let replay = case.env.first_binding(&case.session)?;

    assert_eq!(before.deadline_ms, case.at + 30_000);
    assert_eq!(retried, before);
    assert_eq!(
        delivered,
        Some((BindingStatus::Delivered, Some(DeliveryChannel::Mcp)))
    );
    assert_eq!(replay, delivered);
    Ok(())
}

#[test]
fn expired_request_cannot_be_reopened() -> TestResult {
    let mut case = Gateway::new()?;
    case.dispatch(&case.session, None)?;
    case.advance(30001)?;

    case.dispatch(&case.session, Some(case.receipt()?))?;
    let result = case.env.first_binding(&case.session)?;

    assert_eq!(result, Some((BindingStatus::LoadUnknown, None)));
    Ok(())
}

#[test]
fn different_pending_invocation_keeps_its_deadline() -> TestResult {
    let case = Gateway::new()?;
    case.env.stage_bound_pending(&case.session, 42, case.at)?;
    let original = case.pending()?;

    case.dispatch(&case.session, Some(case.receipt()?))?;
    let result = case.pending()?;

    assert_eq!(result, original);
    Ok(())
}

#[test]
fn pre_session_origin_is_rejected_even_with_matching_receipt() -> TestResult {
    let mut case = Gateway::new()?;
    case.at -= 1;

    case.dispatch(&case.session, Some(case.receipt()?))?;
    let result = case.env.first_binding(&case.session)?;

    assert_eq!(result, None);
    Ok(())
}

#[test]
fn pruned_origin_at_inclusive_cutoff_stays_ineligible() -> TestResult {
    let mut case = Gateway::new()?;
    let receipt = case.receipt()?;
    case.advance(PRUNE_HORIZON_MS)?;
    case.env.store.prune_sessions()?;

    case.dispatch(&case.session, Some(receipt))?;
    let result = case.env.first_binding(&case.session)?;

    assert_eq!(result, None);
    Ok(())
}

#[test]
fn newer_generation_cannot_relabel_a_pre_compaction_timestamp() -> TestResult {
    let case = Gateway::new()?;
    handle_lifecycle_event(
        &case.env.deps().lifecycle,
        LifecycleEvent::CompactGeneration {
            session: case.session.clone(),
            expected_gen: 1,
            source_id: "compact".into(),
            event_ts_ms: case.at + 1,
        },
    )?;
    let next = case.session.clone().with_generation(2);
    let receipt = case.env.insertion(&next, "call", None, case.at)?;

    case.dispatch(&next, Some(receipt))?;
    let state = case.env.first_binding(&next)?;

    assert_eq!(state, None);
    Ok(())
}

macro_rules! delayed {
    ($name:ident, $transition:ident) => {
        #[test]
        fn $name() -> TestResult {
            let case = Gateway::new()?;
            let receipt = case.receipt()?;
            handle_lifecycle_event(
                &case.env.deps().lifecycle,
                LifecycleEvent::$transition {
                    session: case.session.clone(),
                    expected_gen: 1,
                    source_id: "boundary".into(),
                    event_ts_ms: case.at,
                },
            )?;
            let next = case.session.clone().with_generation(2);

            case.dispatch(&case.session, Some(receipt.clone()))?;
            case.dispatch(&next, Some(receipt))?;
            let state = case.env.first_binding(&next)?;

            assert_eq!(state, None);
            Ok(())
        }
    };
}
delayed!(first_arrival_after_compact, CompactGeneration);
delayed!(first_arrival_after_resume, ResumeSession);

#[test]
fn missing_response_cannot_confirm_even_with_an_insertion() -> TestResult {
    let mut case = Gateway::new()?;
    case.frame
        .as_object_mut()
        .ok_or("frame")?
        .remove("tool_response");
    let receipt = case.receipt()?;

    case.dispatch(&case.session, Some(receipt))?;
    let slot = case.pending()?;

    assert_eq!(slot.tool_id.as_deref(), Some("call"));
    assert_eq!(slot.deadline_ms, case.at + 30_000);
    Ok(())
}
