use super::result;
use crate::{
    error_code,
    fixture::{B, BODY, CATALOG, Error, Fixture},
    init, tool,
};
use serde_json::{Value, json};
use skill_issue_domain::session::DeliveryChannel;
use skill_issue_harness::mcp::McpOptions;

#[test]
fn read_only_window_rejects_stale_generation() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_snapshot_generation(2);
    let call = tool(
        2,
        "load_skill",
        json!({"skill_id":"sql-opt","offset_bytes":0}),
    );

    // Act
    let replies = bound(&fixture, &[call])?;

    // Assert
    assert_eq!(error_code(&replies[1]), "SESSION_BINDING_CONFLICT");
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn delivered_filter_and_status_use_the_verified_catalog_snapshot() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_delivered(DeliveryChannel::Native);
    let calls = [
        tool(2, "search_skills", json!({"query":"sql-opt"})),
        tool(
            3,
            "search_skills",
            json!({"query":"sql-opt","include_delivered":false}),
        ),
        tool(4, "skill_status", json!({})),
    ];

    // Act
    let replies = bound(&fixture, &calls)?;

    // Assert
    assert_eq!(
        result(&replies[1])["results"][0]["delivery_state"],
        "delivered"
    );
    assert_eq!(result(&replies[2])["results"], json!([]));
    assert_eq!(
        result(&replies[3])["session"],
        json!({"context_generation":1,"skills":[{
            "scope_root_id":"global","skill_id":"sql-opt","delivery_state":"delivered","delivered_via":"native"
        }]})
    );
    Ok(())
}

#[test]
fn already_delivered_exposes_delivery_without_a_new_receipt() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_delivered(DeliveryChannel::Mcp);
    let call = tool(2, "load_skill", json!({"skill_id":"sql-opt"}));

    // Act
    let replies = bound(&fixture, &[call])?;

    // Assert
    let response = result(&replies[1]);
    assert_eq!(response["content"], BODY);
    assert_eq!(response["delivery_state"], "delivered");
    assert_eq!(response.get("invocation_id"), None);
    Ok(())
}

#[test]
fn load_window_requires_a_utf8_boundary_and_resumes_from_a_verified_offset() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let start = BODY
        .find('é')
        .ok_or("fixture must contain a multibyte character")?;
    let requests = [start, start + 1, BODY.len() + 1].map(|offset| {
        tool(
            2,
            "load_skill",
            json!({
                "skill_id":"sql-opt","offset_bytes":offset,"expected_fingerprint":CATALOG,
            }),
        )
    });

    // Act
    let replies = bound(&fixture, &requests)?;

    // Assert
    assert_eq!(result(&replies[1])["content"], "é\n");
    assert_eq!(result(&replies[1])["truncated"], true);
    assert_eq!(result(&replies[1])["next_offset"], Value::Null);
    assert_eq!(error_code(&replies[2]), "INVALID_ARGS");
    assert_eq!(error_code(&replies[3]), "INVALID_ARGS");
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn aliases_resolve_unique_display_names_and_agent_suffixes() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_catalog(&[("sql-opt-agent", "SQL Advisor")]);
    let calls =
        [" sql advisor ", "sql-opt"].map(|key| tool(2, "load_skill", json!({"skill_key":key})));

    // Act
    let replies = bound(&fixture, &calls)?;

    // Assert
    assert_eq!(result(&replies[1])["skill_id"], "sql-opt-agent");
    assert_eq!(result(&replies[2])["skill_id"], "sql-opt-agent");
    Ok(())
}

#[test]
fn ambiguous_display_name_cannot_choose_a_catalog_record() -> Result<(), Error> {
    // Arrange
    let fixture =
        Fixture::new()?.with_catalog(&[("first", "SQL Advisor"), ("second", "sql advisor")]);
    let call = tool(2, "load_skill", json!({"skill_key":"sql advisor"}));

    // Act
    let replies = bound(&fixture, &[call])?;

    // Assert
    assert_eq!(error_code(&replies[1]), "SKILL_NOT_FOUND");
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn resources_require_an_explicit_nonblank_selector() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let cases = [
        json!({"skill_id":"sql-opt"}),
        json!({"skill_id":"sql-opt","path":""}),
        json!({"skill_id":"sql-opt","path":" ","section":"Shared"}),
        json!({"skill_id":"sql-opt","section":" "}),
    ];

    // Act
    let replies = bound(
        &fixture,
        &cases.map(|args| tool(2, "read_skill_resource", args)),
    )?;

    // Assert
    assert_eq!(
        replies[1..].iter().map(error_code).collect::<Vec<_>>(),
        vec![&json!("INVALID_ARGS"); 4]
    );
    Ok(())
}

#[test]
fn reference_fallback_does_not_append_separator_when_no_scalar_fits() -> Result<(), Error> {
    // Arrange
    let first = "x".repeat(131_069);
    let fixture = Fixture::new()?
        .with_reference_a(first.clone())
        .with_reference_b(format!("é{B}"));
    let call = tool(2, "load_skill_reference", json!({"skill_key":"sql-opt"}));

    // Act
    let replies = bound(&fixture, &[call])?;

    // Assert
    assert_eq!(result(&replies[1])["references_md"], first);
    assert_eq!(result(&replies[1])["truncated"], true);
    Ok(())
}

fn bound(fixture: &Fixture, calls: &[Value]) -> Result<Vec<Value>, Error> {
    let frames: Vec<_> = std::iter::once(init("2025-06-18"))
        .chain(calls.iter().cloned())
        .collect();
    fixture.transcript(&frames, Some(fixture.binding()?), McpOptions::default())
}

#[test]
fn oversized_bound_skill_uses_a_continuation_without_staging_delivery() -> Result<(), Error> {
    // Arrange
    let cap = 262_144;
    let body = format!("{}é\n", "x".repeat(cap - 1));
    let (fixture, fingerprint) = Fixture::new()?.with_body(body);
    let initial = tool(2, "load_skill", json!({"skill_id":"sql-opt"}));
    let continuation = tool(
        3,
        "load_skill",
        json!({
            "skill_id":"sql-opt","offset_bytes":cap - 1,"expected_fingerprint":fingerprint,
        }),
    );

    // Act
    let replies = bound(&fixture, &[initial, continuation])?;

    // Assert
    let head = result(&replies[1]);
    assert_eq!(head["next_offset"], cap - 1);
    assert_eq!(head["returned_bytes"], cap - 1);
    assert_eq!(head["truncated"], true);
    assert_eq!(head["session_binding"], "bound");
    assert_eq!(head["context_generation"], 1);
    assert_eq!(result(&replies[2])["content"], "é\n");
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn a_byte_limit_prevents_delivery_even_when_it_covers_the_whole_skill() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let call = tool(
        2,
        "load_skill",
        json!({"skill_id":"sql-opt","max_bytes":1024}),
    );

    // Act
    let replies = bound(&fixture, &[call])?;

    // Assert
    assert_eq!(result(&replies[1])["content"], BODY);
    assert_eq!(result(&replies[1])["truncated"], false);
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn window_bounds_and_fingerprint_syntax_are_validated_before_resolution() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let cases = [
        json!({"skill_id":"missing","max_bytes":1}),
        json!({"skill_id":"missing","max_bytes":262145}),
        json!({"skill_id":"missing","expected_fingerprint":"sha256:0"}),
        json!({"skill_id":"missing","expected_fingerprint":format!("other:{}", "0".repeat(64))}),
        json!({"skill_id":"missing","expected_fingerprint":format!("sha256:{}", "G".repeat(64))}),
    ];

    // Act
    let replies = bound(&fixture, &cases.map(|args| tool(2, "load_skill", args)))?;

    // Assert
    assert_eq!(
        replies[1..].iter().map(error_code).collect::<Vec<_>>(),
        vec![&json!("INVALID_ARGS"); 5]
    );
    Ok(())
}

#[test]
fn compatible_ids_must_agree_and_require_the_alias_switch() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let calls = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id":"sql-opt","skill_key":"sql-opt"}),
        ),
    ];
    let disabled = McpOptions {
        compat_tool_aliases: false,
        ..McpOptions::default()
    };

    // Act
    let allowed = fixture.transcript(&calls, None, McpOptions::default())?;
    let rejected = fixture.transcript(&calls, None, disabled)?;

    // Assert
    assert_eq!(result(&allowed[1])["content"], BODY);
    assert_eq!(error_code(&rejected[1]), "INVALID_ARGS");
    Ok(())
}

#[test]
fn unknown_skill_key_does_not_choose_an_unrelated_record() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let call = tool(2, "load_skill", json!({"skill_key":"unrelated"}));

    // Act
    let replies = bound(&fixture, &[call])?;

    // Assert
    assert_eq!(error_code(&replies[1]), "SKILL_NOT_FOUND");
    Ok(())
}

#[test]
fn reference_fallback_reads_only_top_level_markdown_references() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?
        .with_extra_references(&["references/readme.txt", "references/sub/readme.md"]);
    let call = tool(2, "load_skill_reference", json!({"skill_key":"sql-opt"}));

    // Act
    let replies = bound(&fixture, &[call])?;

    // Assert
    assert_eq!(
        result(&replies[1])["references_md"],
        format!("{}\n\n{B}", crate::fixture::A)
    );
    assert_eq!(result(&replies[1])["truncated"], false);
    Ok(())
}
