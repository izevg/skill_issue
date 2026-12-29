mod continuity;
mod recovery;
mod runtime;

use crate::TestResult;
use serde_json::{Value, json};
use skill_issue_harness::Response;

fn hook_frame(response: Response) -> TestResult<(i32, Value, String)> {
    Ok((
        response.exit_code,
        serde_json::from_str(&response.stdout)?,
        response.stderr,
    ))
}

fn required(id: &str) -> (i32, Value, String) {
    let context =
        format!("Relevant skills:\n- Required: {id} — {id}\nLoad with load_skill(skill_id).\n");
    (
        0,
        json!({"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":context}}),
        String::new(),
    )
}
