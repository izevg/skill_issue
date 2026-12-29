mod orca;
mod vscode;
mod wire;

pub use orca::ORCA_PLUGIN_FILES;
pub use vscode::VSCODE_EXTENSION_FILES;

pub const OPENCODE_PLUGIN: &str = include_str!("opencode/plugin.ts");
pub const HERMES_PLUGIN: &str = include_str!("hermes/plugin.py");
pub const PI_EXTENSION: &str = include_str!("pi/extension.ts");
pub const OPENCLAW_PLUGIN: &str = include_str!("openclaw/plugin.js");
pub const OPENCLAW_MANIFEST: &str = include_str!("openclaw/openclaw.plugin.json");

use crate::protocol::{
    HarnessAdapter, HarnessId, PayloadError, Response, SkillEvent, SkillOutcome,
};

pub(crate) struct PluginAdapter(pub HarnessId);

impl HarnessAdapter for PluginAdapter {
    fn id(&self) -> HarnessId {
        self.0
    }

    fn parse_event(&self, stdin: &str) -> Result<SkillEvent, PayloadError> {
        wire::decode(self.0, stdin)
    }

    fn render(&self, event: &SkillEvent, outcome: &SkillOutcome) -> Response {
        wire::encode(event, outcome)
    }

    fn fail_open(&self, _: Option<&SkillEvent>, diagnostic: &str) -> Response {
        wire::ack().with_diagnostic(diagnostic)
    }
}
