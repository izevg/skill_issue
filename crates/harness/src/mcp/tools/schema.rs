use serde_json::{Value, json};

use super::{McpOptions, Tool};

pub(in crate::mcp) fn list(options: McpOptions) -> Value {
    let tools: Vec<_> = Tool::enabled(options)
        .map(|tool| {
            json!({
                "name": tool.name(),
                "description": description(tool),
                "inputSchema": input(tool, options.compat_tool_aliases)
            })
        })
        .collect();
    json!({ "tools": tools })
}

fn description(tool: Tool) -> &'static str {
    match tool {
        Tool::Search | Tool::LegacySearch => "Search for relevant skills in the scoped catalog.",
        Tool::Load => "Read the canonical SKILL.md and its resource manifest.",
        Tool::Resource => "Read a contained resource file or markdown section.",
        Tool::Status => "Inspect the index, scorer and verified session status.",
        Tool::List => "List scoped skill identifiers and keywords.",
        Tool::Reference => "Read a skill reference section or its combined markdown references.",
    }
}

fn input(tool: Tool, aliases: bool) -> Value {
    let mut schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "properties": {},
        "additionalProperties": false
    });
    match tool {
        Tool::Search | Tool::LegacySearch => search(&mut schema, tool),
        Tool::Load => load(&mut schema, aliases),
        Tool::Resource => resource(&mut schema),
        Tool::Reference => reference(&mut schema),
        _ => {}
    }
    schema
}

fn key() -> Value {
    json!({"type": "string", "minLength": 1})
}

fn session_token_schema(description: &str) -> Value {
    json!({
        "type": "string",
        "pattern": "^st_[0-9a-f]{32}$",
        "description": description
    })
}

fn search(schema: &mut Value, tool: Tool) {
    schema["properties"] = json!({
        "query": key(),
        "limit": {"type": "integer", "minimum": 1, "maximum": 25, "default": 10}
    });
    schema["required"] = json!(["query"]);
    if matches!(tool, Tool::Search) {
        schema["properties"]["include_delivered"] = json!({"type": "boolean", "default": true});
        schema["properties"]["session_token"] = session_token_schema(
            "Optional session delivery token from the skill recommendation hook; pass it to scope search results to your active session.",
        );
    }
}

fn add_window(schema: &mut Value, cap: usize) {
    schema["properties"]["offset_bytes"] = json!({"type":"integer", "minimum":0, "default":0});
    schema["properties"]["max_bytes"] = json!({"type":"integer", "minimum":1024, "maximum":cap});
    schema["properties"]["expected_fingerprint"] =
        json!({"type":"string", "pattern":"^sha256:[0-9a-f]{64}$"});
    schema["if"] =
        json!({"required":["offset_bytes"], "properties":{"offset_bytes":{"minimum":1}}});
    schema["then"] = json!({"required":["expected_fingerprint"]});
}

fn load(schema: &mut Value, aliases: bool) {
    schema["properties"]["skill_id"] = key();
    if aliases {
        schema["properties"]["skill_key"] = key();
        schema["anyOf"] = json!([{"required":["skill_id"]}, {"required":["skill_key"]}]);
    } else {
        schema["required"] = json!(["skill_id"]);
    }
    schema["properties"]["session_token"] = session_token_schema(
        "Optional session delivery token from the skill recommendation hook; pass it so delivery is attributed to your active session.",
    );
    add_window(schema, super::load::LOAD_CAP);
}

fn resource(schema: &mut Value) {
    schema["properties"] = json!({
        "skill_id": key(),
        "path": key(),
        "section": key(),
        "session_token": session_token_schema(
            "Optional session delivery token from the skill recommendation hook; pass it to resolve project-scoped skill resources for your active session.",
        )
    });
    schema["required"] = json!(["skill_id"]);
    schema["anyOf"] = json!([{"required":["path"]}, {"required":["section"]}]);
    add_window(schema, super::load::RESOURCE_CAP);
}

fn reference(schema: &mut Value) {
    schema["properties"] = json!({
        "skill_key": key(),
        "section": {"type": "string"},
        "session_token": session_token_schema(
            "Optional session delivery token from the skill recommendation hook; pass it to resolve project-scoped skill references for your active session.",
        )
    });
    schema["required"] = json!(["skill_key"]);
}
