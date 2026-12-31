use crate::{
    error_code,
    fixture::{Error, Fixture, session, stdout_frames},
    init, request, tool,
};
use serde_json::{Value, json};
use skill_issue_domain::session::HarnessNamespace;
use skill_issue_harness::{mcp::McpOptions, protocol::HookBinding};
use std::{
    cell::RefCell,
    io::{self, Write},
};

#[test]
fn matching_claim_matches_verified_worktree_and_child() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let claim = json!({"harness_id":"codex","host_session_id":"root","project_root":"/project","worktree_id":"wt"});

    // Act
    let reply = initialize_claim(&fixture, claim, Some(fixture.binding()?))?;

    // Assert
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
    Ok(())
}

#[test]
fn independent_claim_conflicts_report_the_same_rpc_error() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let claims = [
        json!({"harness_id":"claude","host_session_id":"root"}),
        json!({"harness_id":"codex","host_session_id":"root","child_id":"wrong"}),
        json!({"harness_id":"codex","host_session_id":"root","worktree_id":"other"}),
        json!({"harness_id":"codex","host_session_id":"root","project_root":"/other"}),
        json!({"harness_id":"codex","host_session_id":" "}),
    ];
    let binding = Some(fixture.binding()?);

    // Act
    let replies = claims.map(|claim| initialize_claim(&fixture, claim, binding.clone()));

    // Assert
    let codes = replies.into_iter().collect::<Result<Vec<_>, _>>()?;
    assert!(codes.iter().all(|reply| reply["error"]["code"] == -32000));
    Ok(())
}

fn initialize_claim(
    fixture: &Fixture,
    claim: Value,
    binding: Option<HookBinding>,
) -> Result<Value, Error> {
    let request = request(1, "initialize", json!({"_meta":{"session":claim}}));
    fixture
        .transcript(&[request], binding, McpOptions::default())?
        .into_iter()
        .next()
        .ok_or_else(|| "no initialize reply".into())
}

#[test]
fn rejects_binding_changes_after_handshake() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let mut other_host = session()?;
    other_host.key.harness = HarnessNamespace::Claude;
    let mut other_tree = session()?;
    other_tree.scope.worktree_id = "other".into();
    let replacements = [other_host, other_tree]
        .map(|reference| HookBinding::from_verified_launcher(reference, "root".into(), None));
    let input = format!(
        "{}\n{}\n",
        init("2025-06-18"),
        tool(2, "list_skills", json!({}))
    );

    // Act
    let results = replacements.map(|replacement| post_handshake(&fixture, &input, replacement));

    // Assert
    let replies = results.into_iter().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        replies.iter().map(error_code).collect::<Vec<_>>(),
        vec![&json!("SESSION_BINDING_CONFLICT"); 2]
    );
    Ok(())
}

fn post_handshake(
    fixture: &Fixture,
    input: &str,
    replacement: Option<HookBinding>,
) -> Result<Value, Error> {
    let authority = RefCell::new(Some(fixture.binding()?));
    let mut output = Vec::new();
    let writer = HandshakeWriter {
        output: &mut output,
        authority: &authority,
        replacement,
    };
    fixture.serve(
        input.as_bytes(),
        writer,
        &|| Ok(authority.borrow().clone()),
        McpOptions::default(),
    )?;
    stdout_frames(&output)?
        .pop()
        .ok_or_else(|| "missing tool reply".into())
}

struct HandshakeWriter<'a> {
    output: &'a mut Vec<u8>,
    authority: &'a RefCell<Option<HookBinding>>,
    replacement: Option<HookBinding>,
}

impl Write for HandshakeWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.output.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.authority.replace(self.replacement.clone());
        Ok(())
    }
}

#[test]
fn invalid_jsonrpc_revision_or_request_id_returns_invalid_request() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = br#"{"jsonrpc":"1.0","id":1,"method":"ping"}
{"jsonrpc":"2.0","id":null,"method":"ping"}
{"jsonrpc":"2.0","id":1.0,"method":"ping"}
{"jsonrpc":"2.0","id":{},"method":"ping"}
{"jsonrpc":"2.0","id":9223372036854775808,"method":"ping"}"#;

    // Act
    let output = fixture.exchange(input, &|| Ok(None), McpOptions::default())?;

    // Assert
    let frames = stdout_frames(&output)?;
    assert_eq!(frames.len(), 5);
    assert!(
        frames[..4]
            .iter()
            .all(|reply| reply["error"]["code"] == -32600 && reply["id"].is_null())
    );
    assert_eq!(
        frames[4],
        json!({"jsonrpc":"2.0","id":9223372036854775808_u64,"result":{}})
    );
    Ok(())
}
