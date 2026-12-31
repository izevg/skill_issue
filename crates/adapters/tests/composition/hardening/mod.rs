mod continuity;
mod recovery;
mod runtime;

use crate::{CompositionEnv, TestResult};
use serde_json::{Value, json};
use skill_issue_harness::Response;

fn hook_frame(response: Response) -> TestResult<(i32, Value, String)> {
    Ok((
        response.exit_code,
        serde_json::from_str(&response.stdout)?,
        response.stderr,
    ))
}

fn required_with_token(id: &str, token: &str) -> (i32, Value, String) {
    let context = skill_issue_domain::activation::render_frame_with_session_token(
        &format!("Relevant skills:\n- Required: {id} — {id}\nLoad with load_skill(skill_id).\n"),
        token,
    );
    (
        0,
        json!({"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":context}}),
        String::new(),
    )
}

fn required_for(env: &CompositionEnv, id: &str) -> TestResult<(i32, Value, String)> {
    let context = env.with_token(
        &env.session,
        &format!("Relevant skills:\n- Required: {id} — {id}\nLoad with load_skill(skill_id).\n"),
    )?;
    Ok((
        0,
        json!({"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":context}}),
        String::new(),
    ))
}
