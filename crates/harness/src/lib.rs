//! Driving adapters for agent hooks and stdio MCP.

#![forbid(unsafe_code)]

mod hooks;
pub mod mcp;
pub mod plugins;
pub mod protocol;

pub use plugins::{ORCA_PLUGIN_FILES, VSCODE_EXTENSION_FILES};
pub use protocol::{
    ALL_HARNESSES, HarnessAdapter, HarnessId, PayloadError, Response, SESSION_START_SKILL_POLICY,
    SessionHint, SkillEvent, SkillOutcome,
};

pub fn adapter_for(id: HarnessId) -> Box<dyn HarnessAdapter> {
    match id {
        HarnessId::Antigravity => Box::new(hooks::Antigravity),
        HarnessId::Codex
        | HarnessId::Claude
        | HarnessId::Cursor
        | HarnessId::Qoder
        | HarnessId::ZCode
        | HarnessId::Kimi => Box::new(hooks::CommandHook(id)),
        HarnessId::Opencode | HarnessId::Hermes | HarnessId::Pi | HarnessId::Openclaw => {
            Box::new(plugins::PluginAdapter(id))
        }
    }
}

fn validate_runtime_config(
    config: &dyn skill_issue_application::ports::ConfigPort,
) -> Result<(), skill_issue_application::ApplicationError> {
    skill_issue_application::scoring::validate_startup_config(config).map(|_| ())
}
