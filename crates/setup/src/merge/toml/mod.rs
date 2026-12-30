mod mcp;

use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

use super::specs::{Hook, hooks};
use super::{Edit, Edited};
use crate::{HarnessId, Program, owns_hook_command};

pub(super) fn codex(source: &str, edit: Edit<'_>) -> Edited {
    let mut document = parse(source)?;
    let changed = match edit {
        Edit::Install(program) => install_codex_config(&mut document, program)?,
        Edit::Remove { original } => {
            let original = original.map(parse).transpose()?;
            let changed = remove_codex(&mut document, original.as_ref())?;
            mcp::remove(&mut document, original.as_ref())? || changed
        }
    };
    Ok(changed.then(|| document.to_string()))
}

fn install_codex_config(document: &mut DocumentMut, program: &Program) -> Result<bool, String> {
    let hooks = install_codex(
        hook_table(document)?,
        &program.hook_command(HarnessId::Codex),
    )?;
    Ok(mcp::install(document, program)? || hooks)
}

fn hook_table(document: &mut DocumentMut) -> Result<&mut Table, String> {
    document
        .entry("hooks")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(|| "`hooks` is not a table".into())
}

fn install_codex(table: &mut Table, command: &str) -> Result<bool, String> {
    let mut changed = false;
    for spec in hooks(HarnessId::Codex) {
        let groups = array(table, spec.event)?;
        let updated = groups
            .iter_mut()
            .map(|group| update_codex_group(group, spec, command))
            .fold((false, false), combine);
        if !updated.0 {
            let mut group = Table::new();
            if !spec.matcher.is_empty() {
                group.insert("matcher", value(spec.matcher));
            }
            let mut inner = ArrayOfTables::new();
            let mut hook = command_table(spec, command);
            hook.insert("type", value("command"));
            inner.push(hook);
            group.insert("hooks", Item::ArrayOfTables(inner));
            groups.push(group);
        }
        changed |= !updated.0 || updated.1;
    }
    Ok(changed)
}

fn update_codex_group(group: &mut Table, spec: &Hook, command: &str) -> (bool, bool) {
    let Some(inner) = group
        .get_mut("hooks")
        .and_then(Item::as_array_of_tables_mut)
    else {
        return (false, false);
    };
    if !spec.matcher.is_empty() && inner.iter().any(|h| !owned(h, HarnessId::Codex)) {
        return (false, strip(inner, HarnessId::Codex));
    }
    let (matched, mut changed) = inner
        .iter_mut()
        .map(|hook| update(hook, HarnessId::Codex, command))
        .fold((false, false), combine);
    let exclusively_owned = !inner.is_empty() && inner.iter().all(|h| owned(h, HarnessId::Codex));
    if matched && exclusively_owned {
        changed |= sync_matcher(group, spec.matcher);
    }
    (matched, changed)
}

fn remove_codex(
    document: &mut DocumentMut,
    original: Option<&DocumentMut>,
) -> Result<bool, String> {
    let Some(node) = document.get_mut("hooks") else {
        return Ok(false);
    };
    let table = node.as_table_mut().ok_or("`hooks` is not a table")?;
    let base = original
        .and_then(|doc| doc.get("hooks"))
        .and_then(Item::as_table);
    let mut changed = false;
    table.retain(|name, item| {
        let Some(groups) = item.as_array_of_tables_mut() else {
            return true;
        };
        let removed = strip_groups(groups);
        changed |= removed;
        !removed || !groups.is_empty() || base.is_some_and(|base| base.contains_key(name))
    });
    if changed && table.is_empty() && base.is_none() {
        document.remove("hooks");
    }
    Ok(changed)
}

fn strip_groups(groups: &mut ArrayOfTables) -> bool {
    let mut removed = false;
    let mut keep = groups
        .iter_mut()
        .map(|group| {
            let Some(inner) = group
                .get_mut("hooks")
                .and_then(Item::as_array_of_tables_mut)
            else {
                return true;
            };
            let touched = strip(inner, HarnessId::Codex);
            removed |= touched;
            !touched
                || !inner.is_empty()
                || group
                    .iter()
                    .any(|(key, _)| !matches!(key, "hooks" | "matcher"))
        })
        .collect::<Vec<_>>()
        .into_iter();
    groups.retain(|_| keep.next() == Some(true));
    removed
}

pub(super) fn kimi(source: &str, edit: Edit<'_>) -> Edited {
    let mut document = parse(source)?;
    let changed = match edit {
        Edit::Install(program) => install_kimi(
            array(document.as_table_mut(), "hooks")?,
            &program.hook_command(HarnessId::Kimi),
        ),
        Edit::Remove { original } => remove_kimi(&mut document, original)?,
    };
    Ok(changed.then(|| document.to_string()))
}

fn install_kimi(entries: &mut ArrayOfTables, command: &str) -> bool {
    let mut changed = false;
    for spec in hooks(HarnessId::Kimi) {
        let updated = entries
            .iter_mut()
            .filter(|hook| hook.get("event").and_then(Item::as_str) == Some(spec.event))
            .map(|hook| {
                let (matched, cmd_changed) = update(hook, HarnessId::Kimi, command);
                let matcher_changed = matched && sync_matcher(hook, spec.matcher);
                (matched, cmd_changed || matcher_changed)
            })
            .fold((false, false), combine);
        if !updated.0 {
            let mut hook = command_table(spec, command);
            hook.insert("event", value(spec.event));
            hook.insert("matcher", value(spec.matcher));
            entries.push(hook);
        }
        changed |= !updated.0 || updated.1;
    }
    changed
}

fn remove_kimi(document: &mut DocumentMut, original: Option<&str>) -> Result<bool, String> {
    let Some(item) = document.get_mut("hooks") else {
        return Ok(false);
    };
    let entries = item
        .as_array_of_tables_mut()
        .ok_or("`hooks` is not an array of tables")?;
    let changed = strip(entries, HarnessId::Kimi);
    if changed && entries.is_empty() {
        let original = original.map(parse).transpose()?;
        if original.is_none_or(|base| !base.contains_key("hooks")) {
            document.remove("hooks");
        }
    }
    Ok(changed)
}

fn array<'a>(table: &'a mut Table, name: &str) -> Result<&'a mut ArrayOfTables, String> {
    table
        .entry(name)
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or_else(|| format!("`{name}` is not an array of tables"))
}

fn parse(source: &str) -> Result<DocumentMut, String> {
    source
        .parse::<DocumentMut>()
        .map_err(|error| error.to_string())
}

fn command_table(spec: &Hook, command: &str) -> Table {
    let mut hook = Table::new();
    hook.insert("command", value(command));
    hook.insert("timeout", value(spec.timeout));
    hook
}

fn combine(left: (bool, bool), right: (bool, bool)) -> (bool, bool) {
    (left.0 || right.0, left.1 || right.1)
}

fn strip(table: &mut ArrayOfTables, id: HarnessId) -> bool {
    let before = table.len();
    table.retain(|hook| !owned(hook, id));
    before != table.len()
}

fn owned(table: &Table, id: HarnessId) -> bool {
    table
        .get("command")
        .and_then(Item::as_str)
        .is_some_and(|command| owns_hook_command(command, id))
}

fn update(table: &mut Table, id: HarnessId, command: &str) -> (bool, bool) {
    let matched = owned(table, id);
    let changed = matched && table.get("command").and_then(Item::as_str) != Some(command);
    if changed {
        set_command(table, command);
    }
    (matched, changed)
}

fn set_command(table: &mut Table, command: &str) {
    set_string_field(table, "command", command);
}

fn sync_matcher(table: &mut Table, matcher: &str) -> bool {
    if matcher.is_empty() || table.get("matcher").and_then(Item::as_str) == Some(matcher) {
        return false;
    }
    set_string_field(table, "matcher", matcher);
    true
}

fn set_string_field(table: &mut Table, key: &str, text: &str) {
    let mut replacement = toml_edit::Value::from(text);
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        *replacement.decor_mut() = old.decor().clone();
    }
    table.insert(key, Item::Value(replacement));
}
