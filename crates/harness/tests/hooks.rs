#[path = "hooks/commands.rs"]
mod commands;
#[path = "hooks/identity.rs"]
mod identity;
#[path = "hooks/mcp_load/mod.rs"]
mod mcp_load;
#[path = "hooks/native.rs"]
mod native;
#[path = "hooks/path_fixture.rs"]
mod path_fixture;
#[path = "hooks/wire/mod.rs"]
mod wire;

use skill_issue_harness::{HarnessId, Response, SkillEvent, SkillOutcome, adapter_for};

fn render(
    id: HarnessId,
    input: &str,
    outcome: SkillOutcome,
) -> Result<Response, Box<dyn std::error::Error>> {
    let adapter = adapter_for(id);
    let event = adapter.parse_event(&path_fixture::native_frame(input))?;
    Ok(adapter.render(&event, &outcome))
}

fn parse(id: HarnessId, input: &str) -> Result<SkillEvent, Box<dyn std::error::Error>> {
    Ok(adapter_for(id).parse_event(&path_fixture::native_frame(input))?)
}

fn recommend() -> SkillOutcome {
    SkillOutcome::Recommend {
        model_text: "Load sql-opt using load_skill.".into(),
        user_text: Some("User only".into()),
    }
}
