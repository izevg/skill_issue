//! Normalized hook inputs, outputs and application dispatch.

mod paths;
mod runner;

use serde_json::Value;
pub use skill_issue_domain::activation::SESSION_START_SKILL_POLICY;
use skill_issue_domain::session::HarnessNamespace;

pub use crate::adapter_for;
pub use paths::{canonical_dir, canonical_file};
pub use runner::{HookBinding, HookDeps, HookEventEvidence, McpInsertion, run_hook};

macro_rules! harnesses {
    ($($variant:ident => $slug:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum HarnessId { $($variant),+ }

        pub const ALL_HARNESSES: [HarnessId; 11] = [$(HarnessId::$variant),+];

        impl HarnessId {
            pub fn from_slug(slug: &str) -> Option<Self> {
                match slug {
                    $($slug => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $slug),+ }
            }
        }
    };
}

harnesses! {
    Codex => "codex",
    Antigravity => "antigravity",
    Claude => "claude",
    Cursor => "cursor",
    Qoder => "qoder",
    ZCode => "zcode",
    Kimi => "kimi",
    Opencode => "opencode",
    Hermes => "hermes",
    Pi => "pi",
    Openclaw => "openclaw",
}

impl From<HarnessId> for HarnessNamespace {
    fn from(id: HarnessId) -> Self {
        match id {
            HarnessId::Codex => Self::Codex,
            HarnessId::Antigravity => Self::Antigravity,
            HarnessId::Claude => Self::Claude,
            HarnessId::Cursor => Self::Cursor,
            other => Self::Custom(other.as_str().into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHint {
    pub harness_id: HarnessId,
    pub host_session_id: Option<String>,
    pub child_id_opt: Option<String>,
    pub is_subagent: bool,
    pub cwd: Option<String>,
    pub roots: Vec<String>,
    pub model: Option<String>,
    pub transcript: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillEvent {
    SessionStart {
        hint: SessionHint,
        source: Option<String>,
    },
    PromptSubmit {
        hint: SessionHint,
        prompt: String,
        prompt_id: Option<String>,
        turn_id: Option<String>,
    },
    ToolObserved {
        hint: SessionHint,
        tool_name: String,
        tool_id: Option<String>,
        command: Option<String>,
        paths: Vec<String>,
        is_error: bool,
        truncated: Option<bool>,
        ranged_or_partial: Option<bool>,
        mcp_load: Option<Box<skill_issue_application::push::McpLoadSkillObservation>>,
    },
    Compact {
        hint: SessionHint,
        reason: String,
    },
    Stop {
        hint: SessionHint,
        already_continuing: bool,
        eligible: bool,
    },
    Ignore {
        drop_reason: &'static str,
    },
}

impl SkillEvent {
    pub fn hint(&self) -> Option<&SessionHint> {
        match self {
            Self::SessionStart { hint, .. }
            | Self::PromptSubmit { hint, .. }
            | Self::ToolObserved { hint, .. }
            | Self::Compact { hint, .. }
            | Self::Stop { hint, .. } => Some(hint),
            Self::Ignore { .. } => None,
        }
    }

    pub(crate) const fn ignored(drop_reason: &'static str) -> Self {
        Self::Ignore { drop_reason }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillOutcome {
    Silent,
    Recommend {
        model_text: String,
        user_text: Option<String>,
    },
    SessionPolicy {
        model_text: String,
        user_text: Option<String>,
    },
    UserNotice {
        user_text: String,
    },
    FailOpen {
        diagnostic: String,
    },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Response {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Response {
    pub(crate) fn silent(stdout: &str) -> Self {
        Self {
            stdout: stdout.into(),
            ..Self::default()
        }
    }

    pub(crate) fn json(value: Value) -> Self {
        Self::silent(&format!("{value}\n"))
    }

    pub(crate) fn with_diagnostic(mut self, diagnostic: &str) -> Self {
        self.stderr = format!("skill-issue: {}\n", diagnostic.trim_end());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PayloadError {
    #[error("invalid hook JSON payload")]
    InvalidJson,
    #[error("missing or invalid hook field {0}")]
    InvalidField(&'static str),
    #[error("hook path resolution failed")]
    InvalidPath,
    #[error("unsupported plugin protocol version; run skill-issue setup {0}")]
    PluginVersion(&'static str),
}

pub trait HarnessAdapter {
    fn id(&self) -> HarnessId;
    fn parse_event(&self, stdin: &str) -> Result<SkillEvent, PayloadError>;
    fn render(&self, event: &SkillEvent, outcome: &SkillOutcome) -> Response;
    fn fail_open(&self, event: Option<&SkillEvent>, diagnostic: &str) -> Response;
}

pub(crate) fn nonblank(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

pub(crate) fn is_read(name: &str) -> bool {
    matches!(
        name,
        "Read" | "ReadFile" | "read" | "read_file" | "view_file" | "readFile"
    )
}

pub(crate) fn parse_json<'a, T: serde::Deserialize<'a>>(stdin: &'a str) -> Result<T, PayloadError> {
    serde_json::from_str(stdin).map_err(|_| PayloadError::InvalidJson)
}
