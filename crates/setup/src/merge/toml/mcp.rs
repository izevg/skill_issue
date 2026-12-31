use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::Program;
use crate::target::is_skill_issue_binary;

const SERVERS: &str = "mcp_servers";
const NAME: &str = "skill-issue";

pub(super) fn install(document: &mut DocumentMut, program: &Program) -> Result<bool, String> {
    let servers = document
        .entry(SERVERS)
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or("`mcp_servers` is not a table")?;
    if let Some(item) = servers.get_mut(NAME) {
        let server = item
            .as_table_mut()
            .filter(|table| owned(table))
            .ok_or("another MCP server uses the skill-issue name")?;
        let changed = server.get("command").and_then(Item::as_str) != Some(program.executable());
        if changed {
            super::set_command(server, program.executable());
        }
        return Ok(changed);
    }
    let mut server = Table::new();
    let mut args = Array::new();
    args.push("mcp");
    server.insert("command", value(program.executable()));
    server.insert("args", value(args));
    servers.insert(NAME, Item::Table(server));
    Ok(true)
}

pub(super) fn remove(
    document: &mut DocumentMut,
    original: Option<&DocumentMut>,
) -> Result<bool, String> {
    let Some(item) = document.get_mut(SERVERS) else {
        return Ok(false);
    };
    let Some(servers) = item.as_table_mut() else {
        return Ok(false);
    };
    if !servers
        .get(NAME)
        .and_then(Item::as_table)
        .is_some_and(owned)
    {
        return Ok(false);
    }
    servers.remove(NAME);
    if servers.is_empty() && original.is_none_or(|base| !base.contains_key(SERVERS)) {
        document.remove(SERVERS);
    }
    Ok(true)
}

fn owned(table: &Table) -> bool {
    table
        .get("command")
        .and_then(Item::as_str)
        .is_some_and(is_skill_issue_binary)
        && table
            .get("args")
            .and_then(Item::as_array)
            .is_some_and(|args| args.iter().map(toml_edit::Value::as_str).eq([Some("mcp")]))
}
