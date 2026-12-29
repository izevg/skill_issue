mod events;
mod named_group;

use serde_json::{Map, Value, json};

use self::events::{add_hooks, remove_hooks};
use super::{Edit, Edited};
use crate::{HarnessId, Program};

pub(super) type Object = Map<String, Value>;

const GROUP: &str = "skill-issue";

pub(super) fn edit(source: &str, id: HarnessId, edit: Edit<'_>) -> Edited {
    let mut root = parse(source)?;
    let before = root.clone();
    match edit {
        Edit::Install(program) => install(&mut root, id, program)?,
        Edit::Remove { original } => remove(&mut root, id, original)?,
    }
    if root == before {
        return Ok(None);
    }
    if id == HarnessId::Antigravity {
        return named_group::replace(source, root.get(GROUP)).map(Some);
    }
    pretty(&root).map(Some)
}

fn install(root: &mut Object, id: HarnessId, program: &Program) -> Result<(), String> {
    install_fields(root, id)?;
    let events = object_at(root, event_path(id), true)?.ok_or("missing hooks object")?;
    add_hooks(events, id, program)
}

fn remove(root: &mut Object, id: HarnessId, original: Option<&str>) -> Result<(), String> {
    let original = original.map(parse).transpose()?;
    let keys = event_path(id);
    let baseline = original
        .as_ref()
        .and_then(|root| original_events(root, keys));
    if let Some(events) = object_at(root, keys, false)?
        && remove_hooks(events, id, baseline)
    {
        prune(root, keys, original.as_ref());
        remove_fields(root, id, original.as_ref());
    }
    Ok(())
}

fn event_path(id: HarnessId) -> &'static [&'static str] {
    match id {
        HarnessId::Antigravity => &[GROUP],
        HarnessId::ZCode => &["hooks", "events"],
        _ => &["hooks"],
    }
}

fn install_fields(root: &mut Object, id: HarnessId) -> Result<(), String> {
    match id {
        HarnessId::Cursor => {
            let version = root.entry("version").or_insert_with(|| json!(1));
            if version != &json!(1) {
                return Err("Cursor requires `version: 1`".into());
            }
        }
        HarnessId::ZCode => {
            let hooks = object_at(root, &["hooks"], true)?.ok_or("missing hooks object")?;
            let enabled = hooks.entry("enabled").or_insert_with(|| json!(true));
            if !enabled.is_boolean() {
                return Err("`hooks.enabled` is not a boolean".into());
            }
        }
        _ => {}
    }
    Ok(())
}

fn remove_fields(root: &mut Object, id: HarnessId, original: Option<&Object>) {
    let Some(original) = original else { return };
    match id {
        HarnessId::Cursor if root.get("version") == Some(&json!(1)) => {
            if !original.contains_key("version") && root.len() == 1 {
                root.shift_remove("version");
            }
        }
        HarnessId::ZCode => remove_zcode_flag(root, original),
        _ => {}
    }
}

fn remove_zcode_flag(root: &mut Object, original: &Object) {
    let old_hooks = original.get("hooks");
    if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut)
        && hooks.get("enabled") == Some(&json!(true))
        && old_hooks.is_none_or(|value| value.get("enabled").is_none())
        && !hooks.contains_key("events")
    {
        hooks.shift_remove("enabled");
        prune(root, &["hooks"], Some(original));
    }
}

fn object_at<'a>(
    mut root: &'a mut Object,
    keys: &[&str],
    insert: bool,
) -> Result<Option<&'a mut Object>, String> {
    for key in keys {
        let item = if insert {
            root.entry(*key).or_insert_with(|| json!({}))
        } else if let Some(item) = root.get_mut(*key) {
            item
        } else {
            return Ok(None);
        };
        root = item
            .as_object_mut()
            .ok_or_else(|| format!("`{key}` is not an object"))?;
    }
    Ok(Some(root))
}

fn original_events<'a>(mut root: &'a Object, keys: &[&str]) -> Option<&'a Object> {
    for key in keys {
        root = root.get(*key)?.as_object()?;
    }
    Some(root)
}

fn prune(root: &mut Object, keys: &[&str], original: Option<&Object>) {
    let Some((key, tail)) = keys.split_first() else {
        return;
    };
    let old = original.and_then(|root| root.get(*key));
    if let Some(node) = root.get_mut(*key).and_then(Value::as_object_mut) {
        prune(node, tail, old.and_then(Value::as_object));
        if node.is_empty() && old.is_none() {
            root.shift_remove(*key);
        }
    }
}

pub(crate) fn parse(source: &str) -> Result<Object, String> {
    serde_json::from_str(source).map_err(|error| error.to_string())
}

pub(crate) fn pretty(root: &Object) -> Result<String, String> {
    serde_json::to_string_pretty(root)
        .map(|text| format!("{text}\n"))
        .map_err(|error| error.to_string())
}
