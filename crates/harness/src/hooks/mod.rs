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
