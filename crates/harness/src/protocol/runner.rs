use skill_issue_application::{
    ports::StateStorePort,
    push::{
        LifecycleDeps, LifecycleEvent, McpInvocation, McpVisibilityReceipt, PromptRequest,
        PushDeps, PushOutcome, ToolInput, ToolObserveDeps, ToolObserveRequest,
        handle_lifecycle_event, handle_tool_observed, handle_user_prompt,
    },
};
use skill_issue_domain::{
    activation::{
        SESSION_TOKEN_FOOTER_EXTRA_BYTES, render_frame_with_session_token,
        session_start_policy_with_token,
    },
    governor::Visibility,
    session::{HostIdentity, SessionRef, is_valid_session_token},
};

use super::{HarnessAdapter, Response, SessionHint, SkillEvent, SkillOutcome};

/// Independently authenticated identity, including the current generation.
#[derive(Debug, Clone)]
pub struct HookBinding {
    pub(crate) session: SessionRef,
    pub(crate) host_session_id: String,
    pub(crate) child_id: Option<String>,
}

impl HookBinding {
    /// Construct from trusted launcher evidence. Plain hook payloads cannot establish a binding.
    pub fn from_verified_launcher(
        session: SessionRef,
        host_session_id: String,
        child_id: Option<String>,
    ) -> Option<Self> {
        if session.validate().is_err() || host_session_id.trim().is_empty() {
            return None;
        }
        let consistent = match (&session.key.host, &child_id) {
            (HostIdentity::Root(root), None) => root == &host_session_id,
            (host @ HostIdentity::Child(_), Some(child)) => {
                !child.trim().is_empty() && host == &Self::child_identity(&host_session_id, child)
            }
            _ => false,
        };
        consistent.then_some(Self {
            session,
            host_session_id,
            child_id,
        })
    }

    /// Encodes the host session and child pair for the domain's typed child key.
    pub fn child_identity(host_session_id: &str, child_id: &str) -> HostIdentity {
        HostIdentity::Child(format!(
            "{}:{host_session_id}{child_id}",
            host_session_id.len()
        ))
    }

    fn matches_worktree(&self, hint: &SessionHint) -> bool {
        let root = std::path::Path::new(&self.session.scope.worktree_id);
        hint.cwd.as_deref().map(std::path::Path::new) == Some(root)
            && hint
                .roots
                .iter()
                .all(|claim| std::path::Path::new(claim) == root)
    }

    fn matches(&self, hint: &SessionHint) -> bool {
        self.session.key.harness == hint.harness_id.into()
            && hint.host_session_id.as_ref() == Some(&self.host_session_id)
            && hint.child_id_opt == self.child_id
            && (!hint.is_subagent || self.child_id.is_some())
    }
}

/// Private host callback data. The bridge supplies the actual text accepted into context,
/// independently of both the observed tool output and the verified launch envelope.
#[derive(Debug, Clone)]
pub struct McpInsertion {
    pub invocation: McpInvocation,
    pub visible: String,
    pub whole_untransformed: bool,
    pub receipt_ts_ms: i64,
}

/// Trusted event correlation supplied by the launcher alongside the session binding.
#[derive(Debug, Clone)]
pub struct HookEventEvidence {
    pub binding: HookBinding,
    /// Verified live parent reference when starting a child session.
    pub parent: Option<SessionRef>,
    pub event_id: String,
    /// Independently verified host turn identifier, if supplied by the trusted launcher.
    pub host_turn_id: Option<String>,
    pub event_ts_ms: i64,
    /// Independently verified host/bridge model-visibility receipt (`None` for plain CLI hooks).
    pub mcp_insertion: Option<McpInsertion>,
}

impl HookEventEvidence {
    fn receipt(&self, deps: &ToolObserveDeps<'_>) -> Option<Box<McpVisibilityReceipt>> {
        let insert = self.mcp_insertion.as_ref()?;
        Some(Box::new(McpVisibilityReceipt::from_verified_insertion(
            deps.fs,
            insert.invocation.clone(),
            &insert.visible,
            insert.whole_untransformed,
            insert.receipt_ts_ms,
        )))
    }
}

pub struct HookDeps<'a> {
    pub push: PushDeps<'a>,
    pub tool_observe: ToolObserveDeps<'a>,
    pub lifecycle: LifecycleDeps<'a>,
}

/// Parse, dispatch, and render one invocation. The resolver must use a trusted launcher channel.
pub fn run_hook(
    adapter: &dyn HarnessAdapter,
    stdin: &str,
    deps: &HookDeps<'_>,
    verify: impl FnOnce(&SessionHint) -> Option<HookEventEvidence>,
) -> Response {
    let event = match adapter.parse_event(stdin) {
        Ok(event) => event,
        Err(error) => return adapter.fail_open(None, &error.to_string()),
    };
    let outcome = match event.hint() {
        Some(hint) if !matches!(event, SkillEvent::Stop { .. }) => {
            match verify(hint).filter(|evidence| evidence.binding.matches(hint)) {
                Some(evidence) => dispatch(deps, &event, &evidence),
                None => degradation("hook session binding unavailable or conflicting"),
            }
        }
        _ => SkillOutcome::Silent,
    };
    adapter.render(&event, &outcome)
}

fn degradation(message: &str) -> SkillOutcome {
    SkillOutcome::FailOpen {
        diagnostic: message.into(),
    }
}

fn dispatch(deps: &HookDeps<'_>, event: &SkillEvent, evidence: &HookEventEvidence) -> SkillOutcome {
    if crate::validate_runtime_config(deps.push.config).is_err() {
        return degradation("scorer configuration is unavailable or invalid");
    }
    match event {
        SkillEvent::PromptSubmit {
            prompt, prompt_id, ..
        } => {
            if prompt_id
                .as_deref()
                .is_some_and(|claimed| claimed != evidence.event_id)
            {
                return degradation("inconsistent_event_identity");
            }
            prompt_outcome(deps, evidence, &evidence.event_id, prompt)
        }
        SkillEvent::ToolObserved { .. } => observe(deps, event, evidence),
        SkillEvent::SessionStart { .. } | SkillEvent::Compact { .. } => {
            lifecycle(deps, event, evidence)
        }
        _ => SkillOutcome::Silent,
    }
}

fn prompt_outcome(
    deps: &HookDeps<'_>,
    evidence: &HookEventEvidence,
    id: &str,
    prompt: &str,
) -> SkillOutcome {
    let token = session_token(
        deps.push.store,
        &evidence.binding.session,
        deps.push.clock.now_ms(),
    );
    let req = PromptRequest {
        session: evidence.binding.session.clone(),
        prompt_id: id.into(),
        host_turn_id: evidence.host_turn_id.clone(),
        request_digest: deps.tool_observe.fs.sha256_hex(prompt.as_bytes()),
        event_ts_ms: evidence.event_ts_ms,
        prompt: prompt.into(),
        project_instructions: None,
        dialogue_turns: Vec::new(),
        explicit_reask: false,
        reset_covered: false,
        extra_footer_bytes: if token.is_some() {
            SESSION_TOKEN_FOOTER_EXTRA_BYTES
        } else {
            0
        },
    };
    match handle_user_prompt(&deps.push, &req) {
        PushOutcome::Recommended(report) if !report.frame.is_empty() => {
            let model_text = match token.as_deref() {
                Some(tok) => render_frame_with_session_token(&report.frame, tok),
                None => report.frame,
            };
            SkillOutcome::Recommend {
                model_text,
                user_text: None,
            }
        }
        PushOutcome::Degraded { reason, detail } => {
            if let Some(code) =
                skill_issue_application::scoring::public_transport_diagnostic(&detail)
            {
                degradation(&format!("{reason} ({code})"))
            } else {
                degradation(reason)
            }
        }
        _ => SkillOutcome::Silent,
    }
}

fn observe(deps: &HookDeps<'_>, event: &SkillEvent, evidence: &HookEventEvidence) -> SkillOutcome {
    let SkillEvent::ToolObserved {
        hint,
        tool_name,
        command,
        paths,
        is_error,
        truncated,
        ranged_or_partial,
        tool_id,
        mcp_load,
        ..
    } = event
    else {
        return SkillOutcome::Silent;
    };
    let visible = if *truncated == Some(true) {
        Visibility::Truncated
    } else {
        Visibility::Unknown
    };
    let success = Some(!is_error);
    let input = if let Some(obs) = mcp_load {
        if !evidence.binding.matches_worktree(hint) {
            return degradation("inconsistent_tool_worktree");
        }
        if tool_id.as_deref().filter(|id| !id.trim().is_empty()) != Some(evidence.event_id.as_str())
        {
            return degradation("missing_or_conflicting_tool_id");
        }
        ToolInput::McpLoadSkill {
            observation: obs.clone(),
            visibility_receipt: evidence.receipt(&deps.tool_observe),
        }
    } else if let Some(command) = command {
        ToolInput::ShellCommand {
            command: command.clone(),
            success,
            visible,
        }
    } else if let Some(path) = paths.first().filter(|_| super::is_read(tool_name)) {
        ToolInput::ReadFile {
            path: path.clone(),
            success,
            visible,
            has_range: *ranged_or_partial == Some(true),
            has_filter: false,
        }
    } else {
        return SkillOutcome::Silent;
    };
    if tool_id
        .as_deref()
        .is_some_and(|claimed| claimed != evidence.event_id)
    {
        return degradation("inconsistent_event_identity");
    }
    let request = ToolObserveRequest {
        session: evidence.binding.session.clone(),
        tool_id: evidence.event_id.clone(),
        input,
        workspace_rel_path: None,
        host_receipt: None,
        event_ts_ms: evidence.event_ts_ms,
    };
    match handle_tool_observed(&deps.tool_observe, &request) {
        skill_issue_application::push::ToolObserveOutcome::Degraded(_) => {
            degradation("tool observation failed")
        }
        _ => SkillOutcome::Silent,
    }
}

enum TokenTarget {
    Exact(SessionRef),
    Next(SessionRef),
    NextOrExact(SessionRef),
}

fn session_token(store: &dyn StateStorePort, session: &SessionRef, now_ms: u64) -> Option<String> {
    match store.ensure_session_delivery_token(session, now_ms) {
        Ok(token) => token.filter(|tok| is_valid_session_token(tok)),
        Err(error) => {
            eprintln!("skill-issue: session_token_unavailable ({error})");
            None
        }
    }
}

fn resolve_lifecycle_token(
    store: &dyn StateStorePort,
    target: &TokenTarget,
    now_ms: u64,
) -> Option<String> {
    match target {
        TokenTarget::Exact(session) => session_token(store, session, now_ms),
        TokenTarget::Next(session) => session_token(
            store,
            &session.with_generation(session.generation.saturating_add(1)),
            now_ms,
        ),
        TokenTarget::NextOrExact(session) => session_token(
            store,
            &session.with_generation(session.generation.saturating_add(1)),
            now_ms,
        )
        .or_else(|| session_token(store, session, now_ms)),
    }
}

fn lifecycle(
    deps: &HookDeps<'_>,
    event: &SkillEvent,
    evidence: &HookEventEvidence,
) -> SkillOutcome {
    let session = evidence.binding.session.clone();
    let source_id = evidence.event_id.clone();
    let event_ts_ms = evidence.event_ts_ms;
    let (lifecycle_event, token_target) = match event {
        SkillEvent::SessionStart { .. } if evidence.binding.child_id.is_some() => {
            let Some(parent) = evidence
                .parent
                .as_ref()
                .filter(|parent| parent_matches(evidence, parent))
            else {
                return degradation("child session has no verified parent");
            };
            (
                LifecycleEvent::ForkSession {
                    parent: parent.clone(),
                    child: session.clone(),
                    event_ts_ms,
                },
                TokenTarget::Exact(session),
            )
        }
        SkillEvent::SessionStart { source, .. } if source.as_deref() == Some("resume") => (
            LifecycleEvent::ResumeSession {
                expected_gen: session.generation,
                session: session.clone(),
                source_id,
                event_ts_ms,
            },
            TokenTarget::NextOrExact(session),
        ),
        SkillEvent::SessionStart { source, .. } if source.as_deref() != Some("clear") => (
            LifecycleEvent::SessionStart {
                session: session.clone(),
                source_id,
                event_ts_ms,
            },
            TokenTarget::Exact(session),
        ),
        _ => (
            LifecycleEvent::CompactGeneration {
                expected_gen: session.generation,
                session: session.clone(),
                source_id,
                event_ts_ms,
            },
            TokenTarget::Next(session),
        ),
    };
    match handle_lifecycle_event(&deps.lifecycle, lifecycle_event) {
        Ok(result) if result.update_notice_error.is_none() => {
            let token = resolve_lifecycle_token(
                deps.lifecycle.store,
                &token_target,
                deps.push.clock.now_ms(),
            );
            SkillOutcome::SessionPolicy {
                model_text: session_start_policy_with_token(token.as_deref()),
                user_text: result.update_notice.map(|notice| notice.to_string()),
            }
        }
        _ => degradation("session lifecycle processing failed"),
    }
}

fn parent_matches(evidence: &HookEventEvidence, parent: &SessionRef) -> bool {
    let child = &evidence.binding;
    matches!(&parent.key.host, HostIdentity::Root(host) if host == &child.host_session_id)
        && parent.key.harness == child.session.key.harness
        && parent.scope == child.session.scope
}
