mod catalog;
mod load;
pub(crate) use load::observed_selector;
mod schema;

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use skill_issue_application::{ApplicationError, pull::ConfirmLoadRequest};
use skill_issue_domain::session::{SessionRef, is_valid_session_token};

use super::{McpOptions, Server};
use crate::protocol::HookBinding;

pub(super) use schema::list;

#[derive(Clone, Copy)]
enum Tool {
    Search,
    Load,
    Resource,
    Status,
    List,
    LegacySearch,
    Reference,
}

impl Tool {
    const PRIMARY: [Self; 4] = [Self::Search, Self::Load, Self::Resource, Self::Status];
    const ALIASES: [Self; 3] = [Self::List, Self::LegacySearch, Self::Reference];

    fn name(self) -> &'static str {
        match self {
            Self::Search => "search_skills",
            Self::Load => "load_skill",
            Self::Resource => "read_skill_resource",
            Self::Status => "skill_status",
            Self::List => "list_skills",
            Self::LegacySearch => "search_skill",
            Self::Reference => "load_skill_reference",
        }
    }

    fn enabled(options: McpOptions) -> impl Iterator<Item = Self> {
        Self::PRIMARY.into_iter().chain(
            Self::ALIASES
                .into_iter()
                .filter(move |_| options.compat_tool_aliases),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    name: String,
    #[serde(default = "empty_object")]
    arguments: Value,
    #[serde(default, rename = "_meta")]
    _meta: Option<Value>,
}

fn empty_object() -> Value {
    json!({})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

pub(super) struct ToolCallOutput {
    pub value: Value,
    pub pending_confirm: Option<ConfirmLoadRequest>,
}

impl ToolCallOutput {
    pub(super) fn plain(value: Value) -> Self {
        Self {
            value,
            pending_confirm: None,
        }
    }
}

pub(super) struct ResolvedScope {
    pub session: Option<SessionRef>,
    pub token_bound: bool,
    pub token_stale: bool,
}

struct Scope<'a> {
    server: &'a Server<'a>,
    session: Option<&'a SessionRef>,
}

impl Scope<'_> {
    fn binding_label(&self) -> &'static str {
        if self.session.is_some() {
            "bound"
        } else {
            "unbound"
        }
    }

    fn with_session<'a>(&'a self, session: Option<&'a SessionRef>) -> Scope<'a> {
        Scope {
            server: self.server,
            session,
        }
    }

    fn project(&self) -> &str {
        // The launch project validates initialize claims only. Unbound lookups see global roots.
        self.session.map_or("", |s| s.scope.project_root.as_str())
    }

    fn resolve_with_token(&self, token: Option<&str>) -> Result<ResolvedScope, ApplicationError> {
        let Some(tok) = token else {
            return Ok(ResolvedScope {
                session: self.session.cloned(),
                token_bound: false,
                token_stale: false,
            });
        };
        if !is_valid_session_token(tok) {
            return Err(invalid());
        }
        let deps = &self.server.deps.load;
        let resolved = deps
            .store
            .resolve_session_delivery_token(tok, deps.clock.now_ms())?;
        if let Some(bound) = self.session {
            if resolved.as_ref() != Some(bound) {
                return Err(ApplicationError::SessionBindingConflict(
                    "session_token does not match bound session".into(),
                ));
            }
            return Ok(ResolvedScope {
                session: Some(bound.clone()),
                token_bound: false,
                token_stale: false,
            });
        }
        Ok(match resolved {
            Some(session) => ResolvedScope {
                session: Some(session),
                token_bound: true,
                token_stale: false,
            },
            None => ResolvedScope {
                session: None,
                token_bound: false,
                token_stale: true,
            },
        })
    }
}

pub(super) fn call(
    server: &Server<'_>,
    binding: Option<&HookBinding>,
    params: Value,
) -> Result<ToolCallOutput, ApplicationError> {
    let call: Call = args(params)?;
    let tool = Tool::enabled(server.options)
        .find(|tool| tool.name() == call.name)
        .ok_or_else(invalid)?;
    let scope = Scope {
        server,
        session: binding.map(|binding| &binding.session),
    };
    dispatch(&scope, tool, call.arguments)
}

fn dispatch(
    scope: &Scope<'_>,
    tool: Tool,
    value: Value,
) -> Result<ToolCallOutput, ApplicationError> {
    match tool {
        Tool::Search | Tool::LegacySearch => args(value)
            .and_then(|args| catalog::search(scope, tool, args))
            .map(ToolCallOutput::plain),
        Tool::Load => args(value).and_then(|args| load::load(scope, args)),
        Tool::Resource => args(value)
            .and_then(|args| load::resource(scope, args))
            .map(ToolCallOutput::plain),
        Tool::Status => args::<Empty>(value)
            .and_then(|_| catalog::status(scope))
            .map(ToolCallOutput::plain),
        Tool::List => args::<Empty>(value)
            .and_then(|_| catalog::list(scope))
            .map(ToolCallOutput::plain),
        Tool::Reference => args(value)
            .and_then(|args| load::reference(scope, args))
            .map(ToolCallOutput::plain),
    }
}

fn invalid() -> ApplicationError {
    ApplicationError::InvalidArgs("invalid MCP tool arguments".into())
}

fn args<T: DeserializeOwned>(value: Value) -> Result<T, ApplicationError> {
    if value
        .as_object()
        .is_none_or(|object| object.values().any(Value::is_null))
    {
        return Err(invalid());
    }
    serde_json::from_value(value).map_err(|_| invalid())
}

fn nonblank(value: &str) -> Result<(), ApplicationError> {
    if value.trim().is_empty() {
        Err(invalid())
    } else {
        Ok(())
    }
}
