//! Shared pull-mode use cases backing both stdio MCP and CLI JSON commands.

pub mod load;
pub mod search;
pub mod status;

pub use load::{
    ConfirmLoadOutcome, ConfirmLoadRequest, LoadDeps, LoadSkillOutput, LoadSkillRequest,
    ReadResourceOutput, ReadResourceRequest, confirm_skill_load_terminal, read_skill_resource,
    resolve_skill_record, stage_skill_load,
};
pub use search::{SearchDeps, SearchHit, SearchRequest, SearchResponse, search_skills};
pub use status::{
    BindingStatusEntry, SkillStatusOutput, SkillStatusRequest, StatusDeps, get_skill_status,
    list_skills,
};
