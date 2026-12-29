//! Shared pull-mode use cases backing both stdio MCP and CLI JSON commands.

pub mod load;
pub mod search;
pub mod status;

pub use load::{
    LoadDeps, LoadSkillOutput, LoadSkillRequest, ReadResourceOutput, ReadResourceRequest,
    load_skill, read_skill_resource,
};
pub use search::{SearchDeps, SearchHit, SearchRequest, SearchResponse, search_skills};
pub use status::{
    SkillStatusOutput, SkillStatusRequest, StatusDeps, get_skill_status, list_skills,
};
