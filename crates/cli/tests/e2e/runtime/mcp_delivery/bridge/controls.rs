use super::super::codex_post_tool;
use super::*;

struct Observation {
    env: BridgeEnv,
    session: SessionRef,
    frame: Value,
    insertion: McpInsertion,
    at: i64,
}

impl Observation {
    fn gateway() -> TestResult<Self> {
        let (env, at, session) = BridgeEnv::open_with_session("controls")?;
        let result = call_centralized_mcp_load(&env.sandbox, env.sandbox.project(), "pdf-extract")?;
        let frame = codex_post_tool(
            "controls",
            env.sandbox.project(),
            Some("origin"),
            Some(result["structuredContent"].clone()),
        );
        let insertion = env.insertion(&session, "origin", None, at)?;
        Ok(Self {
            env,
            session,
            frame,
            insertion,
            at,
        })
    }

    fn bound() -> TestResult<Self> {
        let mut case = Self::gateway()?;
        case.env.stage_bound_pending(&case.session, 41, case.at)?;
        case.frame["tool_response"] = case.env.bound_load_json(1, 41)?;
        case.insertion.invocation.bound_id = Some(41);
        Ok(case)
    }

    fn submit(&self) -> TestResult<Option<(BindingStatus, Option<DeliveryChannel>)>> {
        self.env.observe(
            &self.session,
            &self.frame,
            "origin",
            self.at,
            Some(self.insertion.clone()),
        )?;
        self.env.first_binding(&self.session)
    }
}

macro_rules! rejected {
    ($name:ident, $case:ident, $change:expr, $expected:expr) => {
        #[test]
        fn $name() -> TestResult {
            let mut $case = Observation::gateway()?;
            $change;

            let binding = $case.submit()?;

            assert_eq!(binding, $expected);
            Ok(())
        }
    };
}

const UNKNOWN: Option<(BindingStatus, Option<DeliveryChannel>)> =
    Some((BindingStatus::LoadUnknown, None));

rejected!(
    unbound_incomplete_visibility,
    c,
    c.insertion.whole_untransformed = false,
    UNKNOWN
);
rejected!(wrong_byte_count, c, c.insertion.visible.push('!'), None);
rejected!(
    same_size_wrong_visible_digest,
    c,
    c.insertion.visible = c.insertion.visible.replacen("Extract", "Xstract", 1),
    None
);
rejected!(
    zero_visibility_timestamp,
    c,
    c.insertion.receipt_ts_ms = 0,
    None
);
rejected!(
    receipt_before_creation,
    c,
    c.insertion.receipt_ts_ms = c.at - 1,
    None
);
rejected!(
    future_visibility,
    c,
    c.insertion.receipt_ts_ms = i64::MAX,
    None
);
rejected!(
    unrelated_tool,
    c,
    c.insertion.invocation.tool_id = "other".into(),
    None
);
rejected!(
    unrelated_session,
    c,
    c.insertion.invocation.session.key.host =
        skill_issue_domain::session::HostIdentity::Root("different".into()),
    None
);
rejected!(
    wrong_worktree,
    c,
    c.insertion.invocation.session.scope.worktree_id = "/other".into(),
    None
);
rejected!(
    wrong_hook_worktree,
    c,
    c.frame["cwd"] = json!(c.env.sandbox.path()),
    None
);
rejected!(
    wrong_channel,
    c,
    c.insertion.invocation.channel = DeliveryChannel::Cli,
    None
);
rejected!(
    wrong_generation,
    c,
    c.insertion.invocation.session.generation = 2,
    None
);
rejected!(
    wrong_origin_time,
    c,
    c.insertion.invocation.event_ts_ms -= 1,
    None
);
rejected!(
    wrong_fingerprint,
    c,
    c.insertion.invocation.key.version_hash = "stale".into(),
    None
);
rejected!(
    wrong_root,
    c,
    c.insertion.invocation.key.scope_root_id = "other".into(),
    None
);
rejected!(
    wrong_skill,
    c,
    c.insertion.invocation.key.skill_id = "csv-lint".into(),
    None
);
rejected!(
    absent_id,
    c,
    c.frame
        .as_object_mut()
        .ok_or("frame")?
        .remove("tool_use_id"),
    None
);
rejected!(blank_id, c, c.frame["tool_use_id"] = json!("  "), None);
rejected!(conflicting_id, c, c.frame["tool_id"] = json!("other"), None);
rejected!(blank_alias, c, c.frame["tool_id"] = json!(" "), None);
rejected!(
    mismatched_tool_id,
    c,
    c.frame["tool_use_id"] = json!("different"),
    None
);
rejected!(
    missing_input,
    c,
    c.frame.as_object_mut().ok_or("frame")?.remove("tool_input"),
    None
);
rejected!(null_input, c, c.frame["tool_input"] = Value::Null, None);
rejected!(empty_input, c, c.frame["tool_input"] = json!({}), None);
rejected!(
    selector_missing,
    c,
    c.frame["tool_input"] = json!({"offset_bytes":0}),
    None
);
rejected!(
    unknown_field,
    c,
    c.frame["tool_input"]["other"] = json!(1),
    None
);
rejected!(
    null_selector,
    c,
    c.frame["tool_input"]["skill_key"] = Value::Null,
    None
);
rejected!(
    contradictory_field,
    c,
    c.frame["tool_input"]["skill_key"] = json!("csv-lint"),
    None
);
rejected!(
    selector_mismatch,
    c,
    c.frame["tool_input"]["skill_id"] = json!("csv-lint"),
    None
);
rejected!(
    dual_exit,
    c,
    c.frame["tool_response"] =
        json!({"result":c.frame["tool_response"],"exit_code":0,"exitCode":1}),
    UNKNOWN
);
rejected!(
    dual_result,
    c,
    c.frame["tool_response"] = json!({"result":c.frame["tool_response"],"output":{"isError":true}}),
    None
);
rejected!(
    outer_dual_exit,
    c,
    {
        c.frame["exit_code"] = json!(0);
        c.frame["exitCode"] = json!(1)
    },
    UNKNOWN
);
rejected!(outer_error, c, c.frame["isError"] = json!(true), UNKNOWN);
rejected!(outer_partial, c, c.frame["partial"] = json!(true), UNKNOWN);
rejected!(
    item_error,
    c,
    c.frame["tool_response"] = json!({"content":[{"type":"text","text":c.frame["tool_response"].to_string(),"isError":true}]}),
    UNKNOWN
);
rejected!(
    ambiguous_item_output,
    c,
    c.frame["tool_response"] = json!({"content":[{"type":"text","text":c.frame["tool_response"].to_string(),"output":{"exitCode":1}}]}),
    None
);
rejected!(
    truncation,
    c,
    c.frame["tool_response"]["truncated"] = json!(true),
    UNKNOWN
);
rejected!(
    reported_length,
    c,
    c.frame["tool_response"]["total_bytes"] = json!(1),
    UNKNOWN
);
rejected!(
    forged_digest,
    c,
    c.frame["tool_response"]["file_sha256"] = json!("sha256:forged"),
    UNKNOWN
);
rejected!(
    tampered_response,
    c,
    c.frame["tool_response"]["content"] =
        json!(c.insertion.visible.replacen("Extract", "Xstract", 1)),
    UNKNOWN
);
rejected!(
    malformed_bound_cannot_stage,
    c,
    c.frame["tool_response"] =
        json!({"schema_version":"1","session_binding":"bound","context_generation":99}),
    None
);

#[test]
fn bound_incomplete_visibility() -> TestResult {
    let mut case = Observation::bound()?;
    case.insertion.whole_untransformed = false;

    let binding = case.submit()?;

    assert_eq!(binding, UNKNOWN);
    Ok(())
}

macro_rules! pending_unchanged {
    ($name:ident,$case:ident,$change:expr) => {
        #[test]
        fn $name() -> TestResult {
            let mut $case = Observation::bound()?;
            let before = $case.env.first_binding(&$case.session)?;
            $change;

            let binding = $case.submit()?;

            assert!(matches!(
                before,
                Some((BindingStatus::LoadPending(_), None))
            ));
            assert_eq!(binding, before);
            Ok(())
        }
    };
}

pending_unchanged!(bound_wrong_root_on_error, c, {
    c.frame["tool_response"]["scope_root_id"] = json!("private");
    c.frame["isError"] = json!(true)
});
pending_unchanged!(bound_wrong_generation_on_partial, c, {
    c.frame["tool_response"]["context_generation"] = json!(99);
    c.insertion.whole_untransformed = false
});
pending_unchanged!(bound_malformed_on_error, c, {
    c.frame["tool_response"]["content"] = Value::Null;
    c.frame["failed"] = json!(true)
});
pending_unchanged!(
    bound_wrong_invocation,
    c,
    c.insertion.invocation.bound_id = Some(42)
);
pending_unchanged!(
    bound_wrong_digest,
    c,
    c.frame["tool_response"]["file_sha256"] = json!("sha256:forged")
);
pending_unchanged!(
    bound_wrong_bytes,
    c,
    c.frame["tool_response"]["total_bytes"] = json!(3)
);
pending_unchanged!(
    bound_wrong_fingerprint,
    c,
    c.frame["tool_response"]["content_fingerprint"] = json!("stale")
);
pending_unchanged!(
    bound_partial_wrong_tuple,
    c,
    c.insertion.invocation.key.scope_root_id = "stale".into()
);
pending_unchanged!(
    bound_wrong_selector,
    c,
    c.frame["tool_input"]["skill_id"] = json!("csv-lint")
);

#[test]
fn delivered_tuple_survives_later_failure() -> TestResult {
    let mut case = Observation::gateway()?;
    let delivered = case.submit()?;
    case.frame["failed"] = json!(true);
    case.frame["tool_use_id"] = json!("second");
    let next = case.env.insertion(&case.session, "second", None, case.at)?;

    case.env
        .observe(&case.session, &case.frame, "second", case.at, Some(next))?;
    let after = case.env.first_binding(&case.session)?;

    assert_eq!(
        delivered,
        Some((BindingStatus::Delivered, Some(DeliveryChannel::Mcp)))
    );
    assert_eq!(after, delivered);
    Ok(())
}
