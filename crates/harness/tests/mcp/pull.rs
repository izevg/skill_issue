use serde_json::json;
use skill_issue_harness::mcp::McpOptions;

use crate::{
    error_code,
    fixture::{A, B, BODY, Error, Fixture},
    init, request, tool,
};

#[test]
fn primary_tools_use_application_catalog_and_resource_reads() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        tool(2, "search_skills", json!({"query":"sql-opt"})),
        tool(3, "load_skill", json!({"skill_id":"SQL-OPT"})),
        tool(
            4,
            "read_skill_resource",
            json!({"skill_id":"sql-opt","path":"references/a.md"}),
        ),
        tool(5, "skill_status", json!({})),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    let search = &frames[1]["result"]["structuredContent"];
    let load = &frames[2]["result"]["structuredContent"];
    let resource = &frames[3]["result"]["structuredContent"];
    let status = &frames[4]["result"]["structuredContent"];
    assert_eq!(search["results"][0]["skill_id"], "sql-opt");
    assert_eq!(search["session_binding"], "unbound");
    assert_eq!(search["results"][0].get("delivery_state"), None);
    assert_eq!(load["content"], BODY);
    assert_eq!(load["version"], "1.0.0");
    assert_eq!(resource["content"], A);
    assert_eq!(status["indexed_skills"], 1);
    assert_eq!(status.get("session"), None);
    Ok(())
}

#[test]
fn compatibility_tools_keep_legacy_shapes_and_reference_fallback() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        request(2, "tools/list", json!({})),
        tool(3, "list_skills", json!({})),
        tool(4, "search_skill", json!({"query":"sql-opt"})),
        tool(5, "load_skill", json!({"skill_key":"sql-opt"})),
        tool(
            6,
            "load_skill_reference",
            json!({"skill_key":"sql-opt","section":"missing"}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    assert_eq!(
        frames[1]["result"]["tools"].as_array().map(Vec::len),
        Some(7)
    );
    let list = &frames[2]["result"]["structuredContent"];
    assert_eq!(
        list,
        &json!({"count":1,"skills":[{"skill_id":"sql-opt","skill_key":"sql-opt","keywords":["sql"]}]})
    );
    let search = &frames[3]["result"]["structuredContent"];
    assert_eq!(search["results"][0]["skill_key"], "sql-opt");
    assert_eq!(search["results"][0].get("skill_id"), None);
    assert_eq!(search.get("ranker"), None);
    assert_eq!(frames[4]["result"]["structuredContent"]["content"], BODY);
    assert_eq!(
        frames[5]["result"]["structuredContent"],
        json!({
            "skill_key":"sql-opt","section":"missing","references_md":format!("{A}\n\n{B}"),
            "version":"1.0.0","fallback_full_references":true,"truncated":false
        })
    );
    Ok(())
}

#[test]
fn legacy_search_can_expose_extended_fields_and_ranker() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let options = McpOptions {
        compat_extended_fields: true,
        expose_ranker: true,
        ..McpOptions::default()
    };
    let input = [
        init("2025-06-18"),
        tool(2, "search_skill", json!({"query":"sql-opt","limit":1})),
    ];

    // Act
    let frames = fixture.transcript(&input, None, options)?;

    // Assert
    let result = &frames[1]["result"]["structuredContent"];
    assert_eq!(result["ranker"], "fts5");
    assert_eq!(result["results"][0]["scope_root_id"], "global");
    assert_eq!(result["results"][0]["skill_key"], "sql-opt");
    assert_eq!(result["results"][0].get("skill_id"), None);
    Ok(())
}

#[test]
fn conflicting_id_and_key_are_rejected_before_staging() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let args = json!({"skill_id":"sql-opt","skill_key":"SQL-OPT"});

    // Act
    let frames = bound_load(&fixture, args)?;

    // Assert
    assert_eq!(error_code(&frames[1]), "INVALID_ARGS");
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn load_selector_window_is_read_only_even_with_exact_verified_binding() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let args = json!({"skill_id":"sql-opt","offset_bytes":0});

    // Act
    let frames = bound_load(&fixture, args)?;

    // Assert
    let load = &frames[1]["result"]["structuredContent"];
    assert_eq!(load["content"], BODY);
    assert_eq!(load["session_binding"], "bound");
    assert_eq!(load.get("invocation_id"), None);
    assert_eq!(load.get("delivery_state"), None);
    assert!(fixture.staged().is_empty());
    Ok(())
}

fn bound_load(fixture: &Fixture, args: serde_json::Value) -> Result<Vec<serde_json::Value>, Error> {
    let input = [init("2025-06-18"), tool(2, "load_skill", args)];
    fixture.transcript(&input, Some(fixture.binding()?), McpOptions::default())
}

#[test]
fn invalid_tool_schema_fields_do_not_enter_use_cases() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id":"sql-opt","offset_bytes":1}),
        ),
        tool(3, "search_skills", json!({"query":"sql-opt","limit":26})),
        tool(
            4,
            "read_skill_resource",
            json!({"skill_id":"sql-opt","path":"references/a.md","session_id":"other"}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    assert_eq!(
        frames[1..].iter().map(error_code).collect::<Vec<_>>(),
        vec![&json!("INVALID_ARGS"); 3]
    );
    Ok(())
}

#[test]
fn reference_fallback_enforces_combined_budget_across_files() -> Result<(), Error> {
    // Arrange
    let cap = 131_072;
    let fixture = Fixture::new()?.with_reference_b("x".repeat(cap - 1));
    let call = tool(2, "load_skill_reference", json!({"skill_key":"sql-opt"}));

    // Act
    let frames = fixture.transcript(&[init("2025-06-18"), call], None, McpOptions::default())?;

    // Assert
    let result = &frames[1]["result"]["structuredContent"];
    let markdown = result["references_md"]
        .as_str()
        .ok_or("missing reference markdown")?;
    assert_eq!(markdown.len(), cap);
    assert!(markdown.starts_with(A));
    assert_eq!(result["truncated"], true);
    Ok(())
}
