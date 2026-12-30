use serde::Deserialize;
use serde_json::{Value, json};

use crate::protocol::{
    HarnessAdapter, HarnessId, PayloadError, Response, SessionHint, SkillEvent, SkillOutcome,
    nonblank, parse_json,
};

use super::mcp_tool::{self, OuterFlags};
use super::tool::{ToolData, fields, merge_flag};

pub(crate) struct Antigravity;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    #[serde(alias = "hook_event_name")]
    hook_event_name: String,
    conversation_id: Option<String>,
    child_id: Option<String>,
    #[serde(default)]
    is_subagent: bool,
    cwd: Option<String>,
    #[serde(default)]
    workspace_paths: Vec<String>,
    model_name: Option<String>,
    model: Option<String>,
    transcript_path: Option<String>,
    source: Option<String>,
    last_user_input: Option<String>,
    prompt: Option<String>,
    invocation_num: Option<u64>,
    #[serde(alias = "tool_call")]
    tool_call: Option<ToolCall>,
    #[serde(default, alias = "tool_response")]
    tool_response: Value,
    #[serde(default, alias = "tool_result")]
    tool_result: Value,
    fully_idle: Option<bool>,
    termination_reason: Option<String>,
    #[serde(default, alias = "continuation_active")]
    continuation_active: bool,
    #[serde(default)]
    is_error: bool,
    error: Option<String>,
    truncated: Option<bool>,
    ranged_or_partial: Option<bool>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
struct ToolCall {
    name: String,
    id: Option<String>,
    #[serde(default, alias = "arguments", alias = "input")]
    args: Value,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

impl Payload {
    fn event(self) -> Result<SkillEvent, PayloadError> {
        if !matches!(
            self.hook_event_name.as_str(),
            "SessionStart" | "PreInvocation" | "PostToolUse" | "Stop"
        ) {
            return Ok(SkillEvent::ignored("unsupported_hook_event"));
        }
        let hint = self.hint()?;
        match self.hook_event_name.as_str() {
            "SessionStart" => Ok(SkillEvent::SessionStart {
                hint,
                source: self.source,
            }),
            "PreInvocation" => Ok(SkillEvent::PromptSubmit {
                hint,
                prompt: self
                    .last_user_input
                    .or(self.prompt)
                    .ok_or(PayloadError::InvalidField("lastUserInput"))?,
                prompt_id: None,
                turn_id: self.invocation_num.map(|number| number.to_string()),
            }),
            "PostToolUse" => self.tool(hint),
            _ => Ok(self.stop(hint)),
        }
    }

    fn hint(&self) -> Result<SessionHint, PayloadError> {
        let child = nonblank(self.child_id.clone());
        let roots = if self.workspace_paths.is_empty() {
            self.cwd.iter().cloned().collect()
        } else {
            self.workspace_paths.clone()
        };
        SessionHint {
            harness_id: HarnessId::Antigravity,
            host_session_id: nonblank(self.conversation_id.clone()),
            is_subagent: self.is_subagent || child.is_some(),
            child_id_opt: child,
            cwd: self.cwd.clone(),
            roots,
            model: nonblank(self.model_name.clone()).or_else(|| self.model.clone()),
            transcript: self.transcript_path.clone(),
        }
        .resolve_paths()
    }

    fn stop(&self, hint: SessionHint) -> SkillEvent {
        let eligible = hint.host_session_id.is_some()
            && self.fully_idle == Some(true)
            && matches!(
                self.termination_reason.as_deref(),
                Some("model_stop" | "NO_TOOL_CALL")
            )
            && !self.errored();
        SkillEvent::Stop {
            hint,
            already_continuing: self.continuation_active,
            eligible,
        }
    }

    fn errored(&self) -> bool {
        self.is_error || self.error.as_deref().is_some_and(|error| !error.is_empty())
    }

    fn tool(self, hint: SessionHint) -> Result<SkillEvent, PayloadError> {
        let errored = self.errored();
        let tool = self
            .tool_call
            .ok_or(PayloadError::InvalidField("toolCall"))?;
        let flags = OuterFlags {
            extra: Value::Object(self.extra),
            call: Value::Object(tool.extra),
            is_error: errored,
            truncated: self.truncated,
            ranged_or_partial: self.ranged_or_partial,
        };
        if let Some(mcp_load) = mcp_tool::try_parse(
            &tool.name,
            &tool.args,
            [&self.tool_response, &self.tool_result],
            flags,
        ) {
            return ToolData {
                tool_id: nonblank(tool.id),
                is_error: mcp_load.is_error,
                truncated: mcp_load.truncated,
                ranged: mcp_load.ranged_or_partial,
                mcp_load: Some(Box::new(mcp_load)),
                ..ToolData::default()
            }
            .into_event(hint, tool.name);
        }
        if !matches!(
            tool.name.as_str(),
            "read_file"
                | "view_file"
                | "run_command"
                | "write_file"
                | "edit_file"
                | "write_to_file"
                | "replace_file_content"
                | "multi_replace_file_content"
        ) {
            return Ok(SkillEvent::ignored("unsupported_tool"));
        }
        if is_artifact(&tool.args) {
            return Ok(SkillEvent::ignored("artifact"));
        }
        let mut data = fields(
            &tool.name,
            &tool.args,
            [&self.tool_result, &self.tool_response],
        );
        data.tool_id = nonblank(tool.id);
        data.is_error |= errored;
        data.truncated = merge_flag(data.truncated, self.truncated);
        data.ranged = merge_flag(data.ranged, self.ranged_or_partial);
        data.into_event(hint, tool.name)
    }
}

fn is_artifact(args: &Value) -> bool {
    ["IsArtifact", "isArtifact", "is_artifact"]
        .into_iter()
        .any(|key| args.get(key) == Some(&Value::Bool(true)))
        || ["ArtifactMetadata", "artifactMetadata", "artifact_metadata"]
            .into_iter()
            .any(|key| args.get(key).is_some_and(|value| !value.is_null()))
}

fn ack(event: Option<&SkillEvent>) -> Response {
    Response::silent(match event {
        Some(SkillEvent::Stop { .. }) => "{\"decision\":\"allow\"}\n",
        _ => "{}\n",
    })
}

fn inject_steps(model_text: &str) -> Response {
    Response::json(json!({
        "injectSteps": [{"systemMessage": {"systemMessage": model_text}}],
        "terminationBehavior": ""
    }))
}

impl HarnessAdapter for Antigravity {
    fn id(&self) -> HarnessId {
        HarnessId::Antigravity
    }

    fn parse_event(&self, stdin: &str) -> Result<SkillEvent, PayloadError> {
        parse_json::<Payload>(stdin)?.event()
    }

    fn render(&self, event: &SkillEvent, outcome: &SkillOutcome) -> Response {
        match (event, outcome) {
            (_, SkillOutcome::FailOpen { diagnostic }) => self.fail_open(Some(event), diagnostic),
            (SkillEvent::PromptSubmit { .. }, SkillOutcome::Recommend { model_text, .. }) => {
                inject_steps(model_text)
            }
            (
                SkillEvent::SessionStart { .. },
                SkillOutcome::SessionPolicy {
                    model_text,
                    user_text,
                },
            ) => match user_text.as_deref() {
                Some(text) => inject_steps(model_text).with_diagnostic(text),
                None => inject_steps(model_text),
            },
            (SkillEvent::Compact { .. }, SkillOutcome::SessionPolicy { model_text, .. }) => {
                inject_steps(model_text)
            }
            (SkillEvent::SessionStart { .. }, SkillOutcome::UserNotice { user_text }) => {
                ack(Some(event)).with_diagnostic(user_text)
            }
            _ => ack(Some(event)),
        }
    }

    fn fail_open(&self, event: Option<&SkillEvent>, diagnostic: &str) -> Response {
        ack(event).with_diagnostic(diagnostic)
    }
}
