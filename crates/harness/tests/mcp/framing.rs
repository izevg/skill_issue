use serde_json::{Value, json};
use skill_issue_harness::mcp::McpOptions;

use crate::{
    fixture::{Error, Fixture, stdout_frames},
    init, request, tool,
};

#[test]
fn negotiates_legacy_revision_without_structured_content() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [init("2025-03-26"), tool(2, "list_skills", json!({}))];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    assert_eq!(frames[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(frames[1]["result"].get("structuredContent"), None);
    let text = frames[1]["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing textual reply")?;
    assert_eq!(serde_json::from_str::<Value>(text)?["count"], 1);
    assert_eq!(frames[1]["result"]["isError"], false);
    Ok(())
}

#[test]
fn negotiates_current_revision_and_repeats_the_same_payload() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [init("2025-06-18"), tool(2, "list_skills", json!({}))];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    let result = &frames[1]["result"];
    let message = result["content"][0]["text"]
        .as_str()
        .ok_or("missing textual reply")?;
    assert_eq!(frames[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        serde_json::from_str::<Value>(message)?,
        result["structuredContent"]
    );
    assert_eq!(result["content"][0]["type"], "text");
    assert_eq!(result["isError"], false);
    Ok(())
}

#[test]
fn unsupported_and_omitted_versions_advertise_current() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;

    // Act
    let future = fixture.transcript(&[init("2099-01-01")], None, McpOptions::default())?;
    let default = fixture.transcript(
        &[request(1, "initialize", json!({}))],
        None,
        McpOptions::default(),
    )?;

    // Assert
    assert_eq!(future[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(default[0]["result"]["protocolVersion"], "2025-06-18");
    Ok(())
}

#[test]
fn before_handshake_both_tool_methods_reject_and_ping_still_works() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        tool(1, "load_skill", json!({"skill_id":"sql-opt"})),
        request(2, "tools/list", json!({})),
        request(3, "ping", json!({})),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    assert_eq!(frames[0]["error"]["code"], -32002);
    assert_eq!(frames[1]["error"]["code"], -32002);
    assert_eq!(frames[2], json!({"jsonrpc":"2.0","id":3,"result":{}}));
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn malformed_frames_continue_and_notifications_emit_no_frames() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = b"{\n[]\n\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":\"p\",\"method\":\"ping\"}\n";

    // Act
    let stdout = fixture.exchange(input, &|| Ok(None), McpOptions::default())?;

    // Assert
    let frames = stdout_frames(&stdout)?;
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["error"]["code"], -32700);
    assert_eq!(frames[1]["error"]["code"], -32600);
    assert_eq!(frames[2], json!({"jsonrpc":"2.0","id":"p","result":{}}));
    assert_eq!(stdout.last(), Some(&b'\n'));
    Ok(())
}

#[test]
fn jsonrpc_dispatch_errors_remain_separate_from_tool_errors() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        request(2, "missing/method", json!({})),
        request(3, "tools/list", json!([])),
        request(4, "initialize", json!({})),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    assert_eq!(frames[1]["error"]["code"], -32601);
    assert_eq!(frames[2]["error"]["code"], -32602);
    assert_eq!(frames[3]["error"]["code"], -32600);
    Ok(())
}

#[test]
fn invalid_initialization_params_do_not_establish_session() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":[]}
{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":42}}
{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#;

    // Act
    let stdout = fixture.exchange(input, &|| Ok(None), McpOptions::default())?;

    // Assert
    let codes: Vec<_> = stdout_frames(&stdout)?
        .iter()
        .filter_map(|frame| frame["error"]["code"].as_i64())
        .collect();
    assert_eq!(codes, [-32602, -32602, -32002]);
    Ok(())
}

#[test]
fn schemas_and_alias_dispatch_follow_the_same_switch() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        request(2, "tools/list", json!({})),
        tool(3, "load_skill", json!({"skill_key":"sql-opt"})),
    ];
    let disabled = McpOptions {
        compat_tool_aliases: false,
        ..McpOptions::default()
    };

    // Act
    let frames = fixture.transcript(&input, None, disabled)?;

    // Assert
    let tools = frames[1]["result"]["tools"]
        .as_array()
        .ok_or("missing MCP tools")?;
    let names: Vec<_> = tools.iter().map(|tool| &tool["name"]).collect();
    assert_eq!(
        names,
        [
            &json!("search_skills"),
            &json!("load_skill"),
            &json!("read_skill_resource"),
            &json!("skill_status")
        ]
    );
    assert_eq!(
        tools[1]["inputSchema"]["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert_eq!(
        tools[1]["inputSchema"].pointer("/properties/skill_key"),
        None
    );
    assert_eq!(
        frames[2]["result"]["structuredContent"]["error"]["code"],
        "INVALID_ARGS"
    );
    Ok(())
}
