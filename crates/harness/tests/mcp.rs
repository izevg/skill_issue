#![forbid(unsafe_code)]

#[path = "mcp/fixture/mod.rs"]
mod fixture;
#[path = "mcp/framing.rs"]
mod framing;
#[path = "mcp/pull.rs"]
mod pull;
#[path = "mcp/review/mod.rs"]
mod review;
#[path = "mcp/security.rs"]
mod security;

use serde_json::{Value, json};

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn init(version: &str) -> Value {
    request(1, "initialize", json!({"protocolVersion":version}))
}

fn tool(id: u64, name: &str, arguments: Value) -> Value {
    request(id, "tools/call", json!({"name":name,"arguments":arguments}))
}

fn error_code(frame: &Value) -> &Value {
    frame
        .pointer("/result/structuredContent/error/code")
        .unwrap_or(&Value::Null)
}
