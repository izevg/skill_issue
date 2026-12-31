use super::result;
use crate::{
    error_code,
    fixture::{Error, Fixture},
    init, request, tool,
};
use serde_json::json;
use skill_issue_harness::mcp::McpOptions;

#[test]
fn primary_and_extended_legacy_search_carry_matching_catalog_metadata() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let requests = [
        init("2025-06-18"),
        tool(2, "search_skills", json!({"query":"sql-opt"})),
        tool(3, "search_skill", json!({"query":"sql-opt"})),
    ];
    let options = McpOptions {
        compat_extended_fields: true,
        ..McpOptions::default()
    };

    // Act
    let replies = fixture.transcript(&requests, None, options)?;

    // Assert
    let hits = replies[1..]
        .iter()
        .map(|reply| &result(reply)["results"][0]);
    assert!(
        hits.clone()
            .all(|hit| hit["version"] == "1.0.0" && hit["tier"] == "none")
    );
    assert!(
        hits.clone()
            .all(|hit| hit["keywords"] == json!(["sql"]) && hit["resource_count"] == 2)
    );
    assert!(hits.into_iter().all(|hit| hit["token_estimate"] == 9));
    Ok(())
}

#[test]
fn primary_search_includes_metadata_under_default_compatibility_options() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let call = tool(2, "search_skills", json!({"query":"sql-opt"}));

    // Act
    let replies = fixture.transcript(&[init("2025-06-18"), call], None, McpOptions::default())?;

    // Assert
    assert_eq!(result(&replies[1])["results"][0]["version"], "1.0.0");
    Ok(())
}

#[test]
fn legacy_search_rejects_primary_only_filters() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let call = tool(
        2,
        "search_skill",
        json!({"query":"sql-opt","limit":1,"include_delivered":false}),
    );

    // Act
    let replies = fixture.transcript(&[init("2025-06-18"), call], None, McpOptions::default())?;

    // Assert
    assert_eq!(error_code(&replies[1]), "INVALID_ARGS");
    Ok(())
}

#[test]
fn status_without_arguments_defaults_to_empty_and_describes_degradation() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_unhealthy_store();
    let call = request(2, "tools/call", json!({"name":"skill_status"}));

    // Act
    let replies = fixture.transcript(&[init("2025-06-18"), call], None, McpOptions::default())?;

    // Assert
    let status = result(&replies[1]);
    assert_eq!(
        status["degraded_reasons"],
        json!(["store_unhealthy", "scorer_disabled", "transport"])
    );
    assert_eq!(status["scorer"]["endpoint_host"], "scorer.invalid");
    assert_eq!(
        status["scoped_roots"],
        json!([{"scope_root_id":"global","scope_kind":"global","root_path":"/library"}])
    );
    Ok(())
}

#[test]
fn tool_list_advertises_the_actual_argument_and_window_contracts() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let call = request(2, "tools/list", json!({}));

    // Act
    let replies = fixture.transcript(&[init("2025-06-18"), call], None, McpOptions::default())?;

    // Assert
    let tools = replies[1]["result"]["tools"]
        .as_array()
        .ok_or("missing tools")?;
    let schemas: Vec<_> = tools.iter().map(|tool| &tool["inputSchema"]).collect();
    assert_eq!(
        tools[0]["description"],
        "Search for relevant skills in the scoped catalog."
    );
    assert_eq!(
        schemas[0]["properties"]["query"],
        json!({"type":"string","minLength":1})
    );
    assert_eq!(schemas[1]["properties"]["max_bytes"]["maximum"], 262144);
    assert_eq!(schemas[1]["properties"]["skill_key"]["minLength"], 1);
    assert_eq!(schemas[2]["properties"]["max_bytes"]["maximum"], 131072);
    assert_eq!(
        schemas[2]["anyOf"],
        json!([{"required":["path"]},{"required":["section"]}])
    );
    assert_eq!(schemas[5]["required"], json!(["query"]));
    assert_eq!(schemas[6]["required"], json!(["skill_key"]));
    let token_tools = [schemas[0], schemas[1], schemas[2], schemas[6]];
    assert!(token_tools.iter().all(|schema| {
        let token = &schema["properties"]["session_token"];
        token["type"] == "string"
            && token["pattern"] == "^st_[0-9a-f]{32}$"
            && token["description"]
                .as_str()
                .is_some_and(|desc| !desc.is_empty())
    }));
    Ok(())
}
