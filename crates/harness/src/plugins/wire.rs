use serde::{Deserialize, Serialize};

use crate::protocol::{
    HarnessId, PayloadError, Response, SessionHint, SkillEvent, SkillOutcome, nonblank, parse_json,
};

#[derive(Deserialize)]
struct Version {
    v: serde_json::Value,
}

#[derive(Deserialize)]
struct Input {
    event: String,
    cwd: Option<String>,
    #[serde(default)]
    files: Vec<String>,
    command: Option<String>,
    prompt: Option<String>,
    prompt_id: Option<String>,
    turn_id: Option<String>,
    tool_id: Option<String>,
    session_id: Option<String>,
    child_id: Option<String>,
    #[serde(default)]
    is_subagent: bool,
    model: Option<String>,
    #[serde(default)]
    already_continuing: bool,
    #[serde(default)]
    is_error: bool,
    truncated: Option<bool>,
    ranged_or_partial: Option<bool>,
    source: Option<String>,
}

pub(super) fn decode(id: HarnessId, stdin: &str) -> Result<SkillEvent, PayloadError> {
    if parse_json::<Version>(stdin)?.v.as_u64() != Some(1) {
        return Err(PayloadError::PluginVersion(id.as_str()));
    }
    let input: Input = parse_json(stdin)?;
    let hint = input.hint(id)?;
    normalize(input, hint)
}

fn normalize(input: Input, hint: SessionHint) -> Result<SkillEvent, PayloadError> {
    match input.event.as_str() {
        "start" => Ok(input.start(hint)),
        "prompt" => Ok(SkillEvent::PromptSubmit {
            hint,
            prompt: input.prompt.ok_or(PayloadError::InvalidField("prompt"))?,
            prompt_id: nonblank(input.prompt_id),
            turn_id: nonblank(input.turn_id),
        }),
        "edit" | "read" | "shell" => input.tool(hint),
        "compact" => Ok(SkillEvent::Compact {
            hint,
            reason: input.source.unwrap_or_else(|| "compact".into()),
        }),
        "stop" => input.stop(hint),
        _ => Ok(SkillEvent::ignored("unsupported_plugin_event")),
    }
}

impl Input {
    fn hint(&self, id: HarnessId) -> Result<SessionHint, PayloadError> {
        let child = nonblank(self.child_id.clone());
        SessionHint {
            harness_id: id,
            host_session_id: nonblank(self.session_id.clone()),
            is_subagent: self.is_subagent || child.is_some(),
            child_id_opt: child,
            cwd: self.cwd.clone(),
            roots: Vec::new(),
            model: self.model.clone(),
            transcript: None,
        }
        .resolve_paths()
    }

    fn start(self, hint: SessionHint) -> SkillEvent {
        if hint.host_session_id.is_none() || hint.cwd.is_none() {
            return SkillEvent::ignored("missing_start_context");
        }
        SkillEvent::SessionStart {
            hint,
            source: self.source,
        }
    }

    fn stop(self, hint: SessionHint) -> Result<SkillEvent, PayloadError> {
        if hint.cwd.is_none() {
            return Err(PayloadError::InvalidField("cwd"));
        }
        Ok(SkillEvent::Stop {
            hint,
            already_continuing: self.already_continuing,
            eligible: true,
        })
    }

    fn tool(self, hint: SessionHint) -> Result<SkillEvent, PayloadError> {
        let paths = hint.file_paths(self.files)?;
        let command = nonblank(self.command);
        if (self.event == "shell" && command.is_none())
            || (self.event != "shell" && paths.is_empty())
        {
            return Ok(SkillEvent::ignored("missing_tool_input"));
        }
        Ok(SkillEvent::ToolObserved {
            hint,
            tool_name: self.event,
            tool_id: nonblank(self.tool_id),
            command,
            paths,
            is_error: self.is_error,
            truncated: self.truncated,
            ranged_or_partial: self.ranged_or_partial,
            mcp_load: None,
        })
    }
}

#[derive(Serialize)]
struct Reply<'a> {
    v: u32,
    block: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_text: Option<&'a str>,
}

pub(super) fn ack() -> Response {
    Response::silent("{\"v\":1,\"block\":false}\n")
}

pub(super) fn encode(event: &SkillEvent, outcome: &SkillOutcome) -> Response {
    match (event, outcome) {
        (_, SkillOutcome::FailOpen { diagnostic }) => ack().with_diagnostic(diagnostic),
        (SkillEvent::Ignore { .. }, _) => ack(),
        (
            _,
            SkillOutcome::Recommend {
                model_text,
                user_text,
            },
        )
        | (
            SkillEvent::SessionStart { .. } | SkillEvent::Compact { .. },
            SkillOutcome::SessionPolicy {
                model_text,
                user_text,
            },
        ) => reply(Some(model_text), user_text.as_deref()),
        (SkillEvent::SessionStart { .. }, SkillOutcome::UserNotice { user_text }) => {
            reply(None, Some(user_text))
        }
        _ => ack(),
    }
}

fn reply(model_text: Option<&str>, user_text: Option<&str>) -> Response {
    let result = serde_json::to_string(&Reply {
        v: 1,
        block: false,
        model_text,
        user_text,
    });
    match result {
        Ok(value) => Response::silent(&format!("{value}\n")),
        Err(_) => ack().with_diagnostic("plugin response serialization failed"),
    }
}
