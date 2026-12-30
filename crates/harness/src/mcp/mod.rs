//! Synchronous JSON-RPC stdio server backed by shared pull use cases.
mod binding;
mod error;
mod rpc;
mod tools;
pub(crate) use tools::observed_selector;

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    ports::ScopedSkillRoot,
    pull::{LoadDeps, SearchDeps},
};

use crate::protocol::HookBinding;

pub use error::error_envelope;

/// Launcher supplies project scope, binding verification and globally unique operation IDs.
pub struct McpContext<'a> {
    pub project_root: &'a str,
    pub library_root: &'a ScopedSkillRoot,
    pub scoped_roots: &'a [ScopedSkillRoot],
    pub verify_binding: &'a dyn Fn() -> Result<Option<HookBinding>, ApplicationError>,
    pub next_invocation_id: &'a dyn Fn() -> u64,
    pub load_receipt_timeout_ms: u64,
    pub server_version: &'a str,
}

pub struct McpDeps<'a> {
    pub search: SearchDeps<'a>,
    pub load: LoadDeps<'a>,
}

#[derive(Debug, Clone, Copy)]
pub struct McpOptions {
    pub compat_tool_aliases: bool,
    pub compat_extended_fields: bool,
    pub expose_ranker: bool,
}

impl Default for McpOptions {
    fn default() -> Self {
        Self {
            compat_tool_aliases: true,
            compat_extended_fields: false,
            expose_ranker: false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum McpServeError {
    #[error("MCP startup configuration failed")]
    Startup(#[source] ApplicationError),
    #[error("MCP stdio transport failed")]
    Transport(#[from] io::Error),
}

/// Validate startup config before emitting any frames and serve until EOF.
pub fn serve(
    reader: impl BufRead,
    mut writer: impl Write,
    deps: &McpDeps<'_>,
    context: &McpContext<'_>,
    options: McpOptions,
) -> Result<(), McpServeError> {
    crate::validate_runtime_config(deps.search.config).map_err(McpServeError::Startup)?;
    let mut server = Server {
        deps,
        context,
        options,
        initialized: None,
    };
    for line in reader.split(b'\n') {
        if let Some(reply) = server.handle(&line?) {
            serde_json::to_writer(&mut writer, &reply).map_err(io::Error::other)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

const LEGACY: &str = "2025-03-26";
const CURRENT: &str = "2025-06-18";

struct Initialized {
    protocol: &'static str,
    binding: Option<HookBinding>,
}

struct Server<'a> {
    deps: &'a McpDeps<'a>,
    context: &'a McpContext<'a>,
    options: McpOptions,
    initialized: Option<Initialized>,
}

impl Server<'_> {
    fn handle(&mut self, line: &[u8]) -> Option<Value> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        let request = match rpc::decode(line) {
            Ok(request) => request,
            Err(error) => return Some(error.reply(Value::Null)),
        };
        let id = request.id?;
        let response = match self.dispatch(&request.method, request.params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => error.reply(id),
        };
        Some(response)
    }

    fn dispatch(&mut self, method: &str, params: Value) -> Result<Value, rpc::Error> {
        match method {
            "initialize" => self.initialize(&params),
            "ping" => Ok(json!({})),
            "tools/list" | "tools/call" => self.tools(method, params),
            _ => Err(rpc::Error::METHOD),
        }
    }

    fn initialize(&mut self, params: &Value) -> Result<Value, rpc::Error> {
        if self.initialized.is_some() {
            return Err(rpc::Error::INVALID_REQUEST);
        }
        if !params.is_object() {
            return Err(rpc::Error::PARAMS);
        }
        let protocol = match params.get("protocolVersion") {
            None => CURRENT,
            Some(Value::String(value)) if value == LEGACY => LEGACY,
            Some(Value::String(_)) => CURRENT,
            _ => return Err(rpc::Error::PARAMS),
        };
        let binding = binding::initialize(self.context, params)?;
        self.initialized = Some(Initialized { protocol, binding });
        Ok(json!({
            "protocolVersion": protocol,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "skill-issue", "version": self.context.server_version}
        }))
    }

    fn tools(&self, method: &str, params: Value) -> Result<Value, rpc::Error> {
        let state = self
            .initialized
            .as_ref()
            .ok_or(rpc::Error::NOT_INITIALIZED)?;
        if !params.is_object() {
            return Err(rpc::Error::PARAMS);
        }
        if method == "tools/list" {
            return Ok(tools::list(self.options));
        }
        let binding = binding::recheck(self.context, state.binding.as_ref());
        let result = binding.and_then(|binding| tools::call(self, binding.as_ref(), params));
        Ok(tool_result(result, state.protocol))
    }
}

fn tool_result(result: Result<Value, ApplicationError>, protocol: &str) -> Value {
    let is_error = result.is_err();
    let value = match result {
        Ok(value) => value,
        Err(error) => error_envelope(&error),
    };
    let mut result =
        json!({ "content": [{"type": "text", "text": value.to_string()}], "isError": is_error });
    if protocol == CURRENT {
        result["structuredContent"] = value;
    }
    result
}
