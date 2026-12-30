use serde_json::{Value, json};

use super::Object;
use crate::merge::specs::{Hook, hooks};
use crate::target::is_skill_issue_binary;
use crate::{HarnessId, Program, owns_hook_command};

pub(super) fn add_hooks(
    events: &mut Object,
    id: HarnessId,
    program: &Program,
) -> Result<(), String> {
    for spec in hooks(id) {
        let entries = events
            .entry(spec.event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| format!("`{}` is not an array", spec.event))?;
        let hook = new_hook(id, spec, program);
        let mut found = false;
        for entry in entries.iter_mut() {
            found |= update(entry, &hook, id, spec, program);
        }
        if !found {
            entries.push(group(hook, id, spec));
        }
    }
    Ok(())
}

fn new_hook(id: HarnessId, spec: &Hook, program: &Program) -> Value {
    let command = program.hook_command(id);
    match id {
        HarnessId::ZCode => json!({
            "type": "process", "command": program.executable(),
            "args": ["hook", "zcode"], "timeoutMs": spec.timeout * 1000,
        }),
        HarnessId::Cursor if spec.matcher.is_empty() => {
            json!({"command": command, "timeout": spec.timeout})
        }
        HarnessId::Cursor => {
            json!({"command": command, "matcher": spec.matcher, "timeout": spec.timeout})
        }
        _ => json!({"type": "command", "command": command, "timeout": spec.timeout}),
    }
}

fn group(hook: Value, id: HarnessId, spec: &Hook) -> Value {
    match id {
        HarnessId::Cursor => hook,
        HarnessId::Antigravity if spec.matcher.is_empty() => hook,
        _ if spec.matcher.is_empty() => json!({"hooks": [hook]}),
        _ => json!({"matcher": spec.matcher, "hooks": [hook]}),
    }
}

fn update(entry: &mut Value, hook: &Value, id: HarnessId, spec: &Hook, program: &Program) -> bool {
    if update_command(entry, hook, id, program) {
        if id == HarnessId::Cursor && !spec.matcher.is_empty() {
            entry["matcher"] = json!(spec.matcher);
        }
        return true;
    }
    update_group_hooks(entry, hook, id, spec, program)
}

fn update_group_hooks(
    entry: &mut Value,
    hook: &Value,
    id: HarnessId,
    spec: &Hook,
    program: &Program,
) -> bool {
    let Some(commands) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
        return false;
    };
    if !spec.matcher.is_empty() && commands.iter().any(|cmd| !owned(cmd, id)) {
        // Leave foreign hooks and the enclosing matcher intact. add_hooks installs
        // the owned command in a dedicated group unless one already exists.
        commands.retain(|cmd| !owned(cmd, id));
        return false;
    }
    let mut matched = false;
    for command in commands.iter_mut() {
        matched |= update_command(command, hook, id, program);
    }
    let exclusively_owned = !commands.is_empty() && commands.iter().all(|cmd| owned(cmd, id));
    if matched && exclusively_owned && !spec.matcher.is_empty() {
        entry["matcher"] = json!(spec.matcher);
    }
    matched
}

fn update_command(entry: &mut Value, hook: &Value, id: HarnessId, program: &Program) -> bool {
    if !owned(entry, id) {
        return false;
    }
    let command = if id == HarnessId::ZCode && entry.get("type") == Some(&json!("process")) {
        json!(program.executable())
    } else if id == HarnessId::ZCode {
        json!(program.hook_command(id))
    } else {
        hook["command"].clone()
    };
    entry["command"] = command;
    true
}

pub(super) fn remove_hooks(events: &mut Object, id: HarnessId, original: Option<&Object>) -> bool {
    let mut changed = false;
    events.retain(|key, event| {
        let Some(entries) = event.as_array_mut() else {
            return true;
        };
        let mut removed = false;
        entries.retain_mut(|entry| retain(entry, id, &mut removed));
        changed |= removed;
        !removed || !entries.is_empty() || original.is_some_and(|base| base.contains_key(key))
    });
    changed
}

fn retain(entry: &mut Value, id: HarnessId, removed: &mut bool) -> bool {
    if owned(entry, id) {
        *removed = true;
        return false;
    }
    let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
        return true;
    };
    let before = inner.len();
    inner.retain(|hook| !owned(hook, id));
    let touched = before != inner.len();
    *removed |= touched;
    !touched || !inner.is_empty() || has_group_metadata(entry)
}

fn has_group_metadata(entry: &Value) -> bool {
    entry.as_object().is_some_and(|fields| {
        fields
            .keys()
            .any(|name| !matches!(name.as_str(), "matcher" | "hooks"))
    })
}

fn owned(entry: &Value, id: HarnessId) -> bool {
    let Some(command) = entry.get("command").and_then(Value::as_str) else {
        return false;
    };
    if id == HarnessId::ZCode && entry.get("type") == Some(&json!("process")) {
        return is_skill_issue_binary(command)
            && entry
                .get("args")
                .and_then(Value::as_array)
                .is_some_and(|args| {
                    args.iter()
                        .map(Value::as_str)
                        .eq([Some("hook"), Some("zcode")])
                });
    }
    owns_hook_command(command, id)
}
