use std::path::Path;

use serde_json::{Value, json};

use crate::io::Env;
use crate::io::plan::provenance::Provenance;
use crate::io::plan::{Change, Operation, Plan, apply_confirmed};
use crate::io::storage::{Snapshot, canonical_target};
use crate::merge::{parse_json, pretty_json};
use crate::{Result, SetupError};

pub const DEFAULT_T3_PORT: u16 = 43217;
const NAME: &str = "Skill Issue Dashboard";
const LOOPBACK: &str = "http://127.0.0.1:";

pub fn print_t3_json(port: u16) -> Result<String> {
    check_port(port)?;
    let mut root = serde_json::Map::new();
    root.insert("scripts".into(), json!([action(port)]));
    pretty_json(&root).map_err(|error| SetupError::parse(Path::new("t3.json"), error))
}

pub fn install_t3(env: &Env, project_root: &Path, port: u16) -> Result<()> {
    check_port(port)?;
    edit(env, project_root, Some(port))
}

pub fn uninstall_t3(env: &Env, project_root: &Path) -> Result<()> {
    edit(env, project_root, None)
}

fn edit(env: &Env, project: &Path, port: Option<u16>) -> Result<()> {
    let path = canonical_target(&project.join("t3.json"))?;
    let before = Snapshot::read(&path)?;
    let provenance = Provenance::read(&path, env.data_dir.as_deref())?;
    let after = contents(&path, &before, &provenance, port)?;
    let Some(change) = Change::new(path, before, after, !provenance.was_created())? else {
        return Ok(());
    };
    apply_change(env, change, provenance, port.is_some())
}

fn apply_change(env: &Env, change: Change, provenance: Provenance, installing: bool) -> Result<()> {
    let (operation, receipt) = if installing {
        let contains_owned = owns_action(change.path(), change.before())?;
        (
            Operation::CompanionInstall,
            provenance.installed(&change, contains_owned)?,
        )
    } else {
        (Operation::CompanionUninstall, provenance.removed()?)
    };
    let plan = Plan::build(operation, "t3".into(), vec![change], env.data_dir.clone())?
        .with_setup_metadata(receipt.into_iter().collect(), Vec::new(), Vec::new());
    apply_confirmed(&plan)
}

fn owns_action(path: &Path, before: &Snapshot) -> Result<bool> {
    let Some(text) = before.text(path)? else {
        return Ok(false);
    };
    transform(path, text, None, None).map(|result| result.is_some())
}

fn contents(
    path: &Path,
    before: &Snapshot,
    provenance: &Provenance,
    port: Option<u16>,
) -> Result<Option<Vec<u8>>> {
    let current = before.text(path)?.unwrap_or("{}");
    let Some(next) = transform(path, current, port, provenance.initial())? else {
        return Ok(before.bytes.clone());
    };
    if port.is_some() {
        return Ok(Some(next.into_bytes()));
    }
    uninstalled_contents(path, before, provenance, next)
}

fn uninstalled_contents(
    path: &Path,
    before: &Snapshot,
    provenance: &Provenance,
    next: String,
) -> Result<Option<Vec<u8>>> {
    if provenance.exact_installation(before)
        && let Some(original) = provenance.original_text(path)?
        && transform(path, original, None, None)?.is_none()
    {
        return Ok(Some(original.as_bytes().to_vec()));
    }
    if provenance.was_created() && parse_json(&next).is_ok_and(|root| root.is_empty()) {
        return Ok(None);
    }
    Ok(Some(next.into_bytes()))
}

fn transform(
    path: &Path,
    source: &str,
    port: Option<u16>,
    original: Option<&[u8]>,
) -> Result<Option<String>> {
    let mut root = parse_json(source).map_err(|error| SetupError::parse(path, error))?;
    let before = root.clone();
    if let Some(port) = port {
        let scripts = root.entry("scripts").or_insert_with(|| json!([]));
        install_action(script_array(path, scripts)?, port);
    } else {
        let empty = remove_actions(path, root.get_mut("scripts"))?;
        if empty && !had_scripts(path, original)? {
            root.shift_remove("scripts");
        }
    }
    if root == before {
        return Ok(None);
    }
    pretty_json(&root)
        .map(Some)
        .map_err(|error| SetupError::parse(path, error))
}

fn script_array<'a>(path: &Path, node: &'a mut Value) -> Result<&'a mut Vec<Value>> {
    node.as_array_mut()
        .ok_or_else(|| SetupError::parse(path, "`scripts` is not an array"))
}

fn remove_actions(path: &Path, scripts: Option<&mut Value>) -> Result<bool> {
    let Some(node) = scripts else {
        return Ok(false);
    };
    let scripts = script_array(path, node)?;
    let before = scripts.len();
    scripts.retain(|script| !owned(script));
    Ok(before > 0 && scripts.is_empty())
}

fn had_scripts(path: &Path, original: Option<&[u8]>) -> Result<bool> {
    let Some(original) = original else {
        return Ok(false);
    };
    let original: Value =
        serde_json::from_slice(original).map_err(|error| SetupError::parse(path, error))?;
    Ok(original.get("scripts").is_some())
}

fn install_action(scripts: &mut Vec<Value>, port: u16) {
    let mut found = false;
    scripts.retain_mut(|script| {
        if !owned(script) {
            return true;
        }
        if found {
            return false;
        }
        found = true;
        *script = action(port);
        true
    });
    if !found {
        scripts.push(action(port));
    }
}

fn action(port: u16) -> Value {
    json!({
        "name": NAME, "command": command(port), "icon": "lint", "stopOnSettle": true,
        "previewUrl": format!("{LOOPBACK}{port}"), "autoOpenPreview": true,
    })
}

fn command(port: u16) -> String {
    format!("skill-issue ui --port {port}")
}

fn owned(script: &Value) -> bool {
    let Some(preview) = script.get("previewUrl").and_then(Value::as_str) else {
        return false;
    };
    let Some(decimal) = preview.strip_prefix(LOOPBACK) else {
        return false;
    };
    let Ok(port) = decimal.parse::<u16>() else {
        return false;
    };
    port != 0
        && decimal == port.to_string()
        && script.get("name").and_then(Value::as_str) == Some(NAME)
        && script.get("command").and_then(Value::as_str) == Some(command(port).as_str())
}

fn check_port(port: u16) -> Result<()> {
    if port == 0 {
        return Err(SetupError::InvalidPort);
    }
    Ok(())
}
