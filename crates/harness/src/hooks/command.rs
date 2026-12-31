use serde::Deserialize;
use serde_json::Value;

use crate::protocol::{HarnessId, PayloadError, SessionHint, SkillEvent, nonblank, parse_json};

use super::mcp_tool::{self, OuterFlags};
use super::tool::{ToolData, fields};

#[derive(Deserialize)]
pub(super) struct Payload {
    hook_event_name: String,
    session_id: Option<String>,
    conversation_id: Option<String>,
    cwd: Option<String>,
    #[serde(default)]
    workspace_roots: Vec<String>,
    model: Option<String>,
    transcript_path: Option<String>,
    agent_id: Option<String>,
    child_id: Option<String>,
    agent_transcript_path: Option<String>,
    #[serde(default)]
    is_subagent: bool,
    source: Option<String>,
    trigger: Option<String>,
    prompt: Option<String>,
    prompt_id: Option<String>,
    turn_id: Option<String>,
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    tool_id: Option<String>,
    #[serde(default)]
    tool_input: Value,
    #[serde(default, alias = "toolResponse")]
    tool_response: Value,
    #[serde(default, alias = "toolResult")]
    tool_result: Value,
    #[serde(default)]
    is_error: bool,
    exit_code: Option<i64>,
    truncated: Option<bool>,
    ranged_or_partial: Option<bool>,
    file_path: Option<String>,
    command: Option<String>,
    #[serde(default)]
    stop_hook_active: bool,
    #[serde(default)]
    loop_count: u32,
    status: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

pub(super) fn parse(id: HarnessId, stdin: &str) -> Result<SkillEvent, PayloadError> {
    let payload: Payload = parse_json(stdin)?;
    if id == HarnessId::Cursor {
        return payload.cursor();
    }
    if !recognized(&payload.hook_event_name) {
        return Ok(SkillEvent::ignored("unsupported_hook_event"));
    }
    let hint = payload.hint(id)?;
    command_event(id, payload, hint)
}

fn command_event(
    id: HarnessId,
    payload: Payload,
    hint: SessionHint,
) -> Result<SkillEvent, PayloadError> {
    match payload.hook_event_name.as_str() {
        "SessionStart" => Ok(start(id, hint, payload.source)),
        "UserPromptSubmit" if matches!(id, HarnessId::Codex | HarnessId::Claude) => {
            payload.prompt(hint)
        }
        "PreCompact" if id == HarnessId::Claude => Ok(SkillEvent::Compact {
            hint,
            reason: payload.trigger.unwrap_or_else(|| "compact".into()),
        }),
        "PostToolUse" => payload.tool(hint),
        name if can_stop(id, name) => Ok(payload.stop(hint, true)),
        _ => Ok(SkillEvent::ignored("unsupported_hook_event")),
    }
}

fn recognized(name: &str) -> bool {
    matches!(
        name,
        "SessionStart"
            | "UserPromptSubmit"
            | "PreCompact"
            | "PostToolUse"
            | "Stop"
            | "SubagentStop"
    )
}

fn can_stop(id: HarnessId, name: &str) -> bool {
    match name {
        "Stop" => id != HarnessId::Kimi,
        "SubagentStop" => id == HarnessId::Claude,
        _ => false,
    }
}

fn start(id: HarnessId, hint: SessionHint, source: Option<String>) -> SkillEvent {
    match source.as_deref() {
        Some("compact") if matches!(id, HarnessId::Codex | HarnessId::Qoder) => {
            SkillEvent::Compact {
                hint,
                reason: "compact".into(),
            }
        }
        _ => SkillEvent::SessionStart { hint, source },
    }
}

impl Payload {
    fn hint(&self, id: HarnessId) -> Result<SessionHint, PayloadError> {
        let conversation_id = (id == HarnessId::Cursor)
            .then(|| self.conversation_id.clone())
            .flatten();
        let agent = nonblank(self.agent_id.clone())
            .filter(|agent| id != HarnessId::Kimi || agent != "main");
        let child = nonblank(self.child_id.clone()).or(agent);
        SessionHint {
            harness_id: id,
            host_session_id: nonblank(conversation_id)
                .or_else(|| nonblank(self.session_id.clone())),
            is_subagent: self.is_subagent
                || child.is_some()
                || self.hook_event_name == "SubagentStop",
            child_id_opt: child,
            cwd: self.cwd.clone(),
            roots: self.workspace_roots.clone(),
            model: self.model.clone(),
            transcript: nonblank(self.agent_transcript_path.clone())
                .or_else(|| self.transcript_path.clone()),
        }
        .resolve_paths()
    }

    fn prompt(self, hint: SessionHint) -> Result<SkillEvent, PayloadError> {
        Ok(SkillEvent::PromptSubmit {
            hint,
            prompt: self.prompt.ok_or(PayloadError::InvalidField("prompt"))?,
            prompt_id: nonblank(self.prompt_id),
            turn_id: nonblank(self.turn_id),
        })
    }

    fn stop(&self, hint: SessionHint, eligible: bool) -> SkillEvent {
        SkillEvent::Stop {
            hint,
            already_continuing: self.stop_hook_active || self.loop_count > 0,
            eligible,
        }
    }

    fn cursor(self) -> Result<SkillEvent, PayloadError> {
        let hint = self.hint(HarnessId::Cursor)?;
        let name = self.hook_event_name.clone();
        match name.as_str() {
            "sessionStart" => Ok(start(HarnessId::Cursor, hint, self.source)),
            "postToolUse" => self.tool(hint),
            "afterFileEdit" | "afterShellExecution" => self.observation(hint, name),
            "stop" => Ok(self.stop(
                hint,
                !matches!(self.status.as_deref(), Some("aborted" | "error")),
            )),
            _ => Ok(SkillEvent::ignored("unsupported_hook_event")),
        }
    }

    fn tool(self, hint: SessionHint) -> Result<SkillEvent, PayloadError> {
        let name = self
            .tool_name
            .clone()
            .ok_or(PayloadError::InvalidField("tool_name"))?;
        let flags = OuterFlags {
            extra: Value::Object(self.extra.clone()),
            call: Value::Null,
            is_error: self.is_error || self.exit_code.is_some_and(|code| code != 0),
            truncated: self.truncated,
            ranged_or_partial: self.ranged_or_partial,
        };
        if let Some(mcp_load) = mcp_tool::try_parse(
            &name,
            &self.tool_input,
            [&self.tool_response, &self.tool_result],
            flags,
        ) {
            return ToolData {
                tool_id: Some(verified_tool_id(self.tool_use_id, self.tool_id)?),
                is_error: mcp_load.is_error,
                truncated: mcp_load.truncated,
                ranged: mcp_load.ranged_or_partial,
                mcp_load: Some(Box::new(mcp_load)),
                ..ToolData::default()
            }
            .into_event(hint, name);
        }
        if supported(hint.harness_id, &name) {
            self.observation(hint, name)
        } else {
            Ok(SkillEvent::ignored("unsupported_tool"))
        }
    }

    fn observation(self, hint: SessionHint, name: String) -> Result<SkillEvent, PayloadError> {
        let mut data = fields(
            &name,
            &self.tool_input,
            [&self.tool_response, &self.tool_result],
        );
        data.paths.extend(self.file_path);
        data.command = data.command.or(self.command);
        data.is_error |= self.is_error || self.exit_code.is_some_and(|code| code != 0);
        data.truncated = super::tool::merge_flag(data.truncated, self.truncated);
        data.ranged = super::tool::merge_flag(data.ranged, self.ranged_or_partial);
        data.tool_id = nonblank(self.tool_use_id).or_else(|| nonblank(self.tool_id));
        data.into_event(hint, name)
    }
}

fn supported(id: HarnessId, name: &str) -> bool {
    match id {
        HarnessId::Codex => matches!(
            name,
            "Read" | "Bash" | "shell" | "exec_command" | "apply_patch"
        ),
        HarnessId::Claude => matches!(
            name,
            "Read" | "Bash" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit"
        ),
        HarnessId::Cursor => matches!(name, "Shell" | "Read"),
        HarnessId::Qoder => matches!(name, "Read" | "Write" | "Edit" | "Bash" | "Shell"),
        HarnessId::ZCode => matches!(
            name,
            "Read" | "Write" | "Edit" | "Bash" | "Shell" | "apply_patch" | "ApplyPatch"
        ),
        HarnessId::Kimi => matches!(
            name,
            "ReadFile"
                | "Read"
                | "Shell"
                | "Bash"
                | "StrReplaceFile"
                | "WriteFile"
                | "Write"
                | "Edit"
        ),
        _ => false,
    }
}

fn verified_tool_id(
    primary: Option<String>,
    alias: Option<String>,
) -> Result<String, PayloadError> {
    if let (Some(left), Some(right)) = (&primary, &alias)
        && left != right
    {
        return Err(PayloadError::InvalidField("conflicting_tool_ids"));
    }
    nonblank(primary.or(alias)).ok_or(PayloadError::InvalidField("missing_or_conflicting_tool_id"))
}
