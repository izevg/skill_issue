use serde_json::Value;
use skill_issue_application::push::McpLoadSkillObservation;

use crate::protocol::{PayloadError, SessionHint, SkillEvent, canonical_dir, is_read, nonblank};

#[derive(Default)]
pub(super) struct ToolData {
    pub paths: Vec<String>,
    pub command: Option<String>,
    pub workdir: Option<String>,
    pub tool_id: Option<String>,
    pub is_error: bool,
    pub truncated: Option<bool>,
    pub ranged: Option<bool>,
    pub mcp_load: Option<Box<McpLoadSkillObservation>>,
}

impl ToolData {
    pub fn into_event(
        self,
        mut hint: SessionHint,
        tool_name: String,
    ) -> Result<SkillEvent, PayloadError> {
        if let Some(workdir) = self.workdir {
            hint.cwd = Some(canonical_dir(&workdir, hint.cwd.as_deref())?);
        }
        let paths = hint.file_paths(self.paths)?;
        Ok(SkillEvent::ToolObserved {
            hint,
            tool_name,
            paths,
            tool_id: self.tool_id,
            command: self.command,
            is_error: self.is_error,
            truncated: self.truncated,
            ranged_or_partial: self.ranged,
            mcp_load: self.mcp_load,
        })
    }
}

pub(super) fn string(value: &Value, keys: &[&str]) -> Option<String> {
    nonblank(
        keys.iter()
            .find_map(|key| value.get(key)?.as_str())
            .map(str::to_owned),
    )
}

fn bool_field(value: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .filter_map(|key| value.get(key)?.as_bool())
        .fold(None, |found, flag| merge_flag(found, Some(flag)))
}

pub(super) fn merge_flag(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left || right),
        _ => left.or(right),
    }
}

fn paths(name: &str, input: &Value) -> Vec<String> {
    let single = string(
        input,
        &[
            "file_path",
            "notebook_path",
            "path",
            "Path",
            "TargetFile",
            "target_file",
            "targetFile",
            "AbsolutePath",
            "FilePath",
        ],
    );
    let patch_paths = patch_keys(name)
        .iter()
        .filter_map(|key| input.get(key)?.as_str())
        .flat_map(|patch| patch.lines().filter_map(patch_path));
    single.into_iter().chain(patch_paths).collect()
}

fn patch_keys(name: &str) -> &'static [&'static str] {
    match name {
        "apply_patch" | "ApplyPatch" => &["patch", "patch_text", "command"],
        _ => &["patch", "patch_text"],
    }
}

fn patch_path(line: &str) -> Option<String> {
    [
        "*** Add File: ",
        "*** Delete File: ",
        "*** Update File: ",
        "*** Move to: ",
    ]
    .iter()
    .find_map(|prefix| line.strip_prefix(prefix))
    .map(str::to_owned)
}

fn has_range(input: &Value) -> bool {
    [
        "offset",
        "limit",
        "start_line",
        "end_line",
        "startLine",
        "endLine",
        "StartLine",
        "EndLine",
        "offset_bytes",
        "max_bytes",
        "range",
        "start",
        "end",
    ]
    .iter()
    .any(|key| input.get(key).is_some_and(|value| !value.is_null()))
}

pub(super) fn fields(name: &str, input: &Value, results: [&Value; 2]) -> ToolData {
    let flag = |keys: &[&str]| {
        results
            .into_iter()
            .chain([input])
            .filter_map(|value| bool_field(value, keys))
            .fold(None, |found, flag| merge_flag(found, Some(flag)))
    };
    let is_shell = matches!(
        name,
        "Bash" | "Shell" | "shell" | "exec_command" | "run_command" | "afterShellExecution"
    );
    ToolData {
        paths: paths(name, input),
        command: is_shell
            .then(|| {
                string(
                    input,
                    &[
                        "command",
                        "cmd",
                        "CommandLine",
                        "commandLine",
                        "command_line",
                    ],
                )
            })
            .flatten(),
        workdir: string(
            input,
            &[
                "workdir",
                "Cwd",
                "cwd",
                "WorkingDirectory",
                "workingDirectory",
                "working_directory",
            ],
        ),
        is_error: flag(&["is_error", "isError", "failed"]) == Some(true)
            || results.iter().any(|value| {
                value
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .is_some_and(|code| code != 0)
            }),
        truncated: flag(&["truncated", "is_truncated", "isTruncated"]),
        ranged: merge_flag(
            flag(&["ranged_or_partial", "partial", "isPartial"]),
            (is_read(name) && has_range(input)).then_some(true),
        ),
        ..ToolData::default()
    }
}
