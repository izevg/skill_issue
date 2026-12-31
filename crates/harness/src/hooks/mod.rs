mod antigravity;
mod command;
mod mcp_tool;
mod tool;

pub(crate) use antigravity::Antigravity;

use serde_json::json;

use crate::protocol::{
    HarnessAdapter, HarnessId, PayloadError, Response, SkillEvent, SkillOutcome,
};

pub(crate) struct CommandHook(pub HarnessId);

impl HarnessAdapter for CommandHook {
    fn id(&self) -> HarnessId {
        self.0
    }

    fn parse_event(&self, stdin: &str) -> Result<SkillEvent, PayloadError> {
        command::parse(self.0, stdin)
    }

    fn render(&self, event: &SkillEvent, outcome: &SkillOutcome) -> Response {
        match outcome {
            SkillOutcome::FailOpen { diagnostic } => self.fail_open(Some(event), diagnostic),
            SkillOutcome::SessionPolicy {
                model_text,
                user_text,
            } => session_policy(self.0, event, model_text, user_text.as_deref()),
            SkillOutcome::UserNotice { user_text }
                if matches!(event, SkillEvent::SessionStart { .. }) =>
            {
                notice(self.0, user_text)
            }
            SkillOutcome::Recommend { model_text, .. } => recommendation(self.0, event, model_text),
            _ => Response::default(),
        }
    }

    fn fail_open(&self, _: Option<&SkillEvent>, diagnostic: &str) -> Response {
        Response::default().with_diagnostic(diagnostic)
    }
}

fn notice(id: HarnessId, text: &str) -> Response {
    match id {
        HarnessId::Claude => Response::json(json!({ "systemMessage": text })),
        _ => Response::default().with_diagnostic(text),
    }
}

fn session_policy(
    id: HarnessId,
    event: &SkillEvent,
    model_text: &str,
    user_text: Option<&str>,
) -> Response {
    if !matches!(
        event,
        SkillEvent::SessionStart { .. } | SkillEvent::Compact { .. }
    ) {
        return Response::default();
    }
    let notice_text = matches!(event, SkillEvent::SessionStart { .. })
        .then_some(user_text)
        .flatten();
    if id == HarnessId::Cursor {
        return attach_stderr_notice(
            Response::json(json!({ "additional_context": model_text })),
            notice_text,
        );
    }
    let Some(name) = policy_channel(id, event) else {
        return notice_text.map_or_else(Response::default, |text| notice(id, text));
    };
    let hook_output = json!({ "hookEventName": name, "additionalContext": model_text });
    match (id, notice_text) {
        (HarnessId::Claude, Some(text)) => Response::json(json!({
            "hookSpecificOutput": hook_output,
            "systemMessage": text
        })),
        (_, maybe_text) => attach_stderr_notice(
            Response::json(json!({ "hookSpecificOutput": hook_output })),
            maybe_text,
        ),
    }
}

fn attach_stderr_notice(response: Response, notice_text: Option<&str>) -> Response {
    match notice_text {
        Some(text) => response.with_diagnostic(text),
        None => response,
    }
}

fn policy_channel(id: HarnessId, event: &SkillEvent) -> Option<&'static str> {
    match event {
        SkillEvent::SessionStart { .. } => Some("SessionStart"),
        SkillEvent::Compact { .. } if id == HarnessId::Claude => None,
        SkillEvent::Compact { .. } => Some("SessionStart"),
        _ => None,
    }
}

fn recommendation(id: HarnessId, event: &SkillEvent, text: &str) -> Response {
    match (id, event) {
        (HarnessId::Kimi, _) => Response::default(),
        (HarnessId::Cursor, SkillEvent::ToolObserved { tool_name, .. }) if tool_name == "Shell" => {
            Response::json(json!({ "additional_context": text }))
        }
        (HarnessId::Cursor, _) => Response::default(),
        _ => channel(event).map_or_else(Response::default, |name| {
            Response::json(json!({
                "hookSpecificOutput": { "hookEventName": name, "additionalContext": text }
            }))
        }),
    }
}

fn channel(event: &SkillEvent) -> Option<&'static str> {
    match event {
        SkillEvent::SessionStart { .. } => Some("SessionStart"),
        SkillEvent::PromptSubmit { .. } => Some("UserPromptSubmit"),
        SkillEvent::ToolObserved { .. } => Some("PostToolUse"),
        _ => None,
    }
}
