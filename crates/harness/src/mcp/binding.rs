use serde::Deserialize;
use serde_json::Value;
use skill_issue_application::ApplicationError;
use skill_issue_domain::session::HarnessNamespace;

use super::{McpContext, rpc};
use crate::protocol::{HarnessId, HookBinding};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    harness_id: String,
    #[serde(alias = "session_id")]
    host_session_id: String,
    #[serde(alias = "child_id_opt")]
    child_id: Option<String>,
    project_root: Option<String>,
    worktree_id: Option<String>,
}

fn conflict() -> ApplicationError {
    ApplicationError::SessionBindingConflict(
        "verified launcher binding conflicts with session claim".into(),
    )
}

fn verify(context: &McpContext<'_>) -> Result<Option<HookBinding>, ApplicationError> {
    let binding = (context.verify_binding)().map_err(|_| conflict())?;
    if binding
        .as_ref()
        .is_some_and(|binding| binding.session.scope.project_root != context.project_root)
    {
        return Err(conflict());
    }
    Ok(binding)
}

pub(super) fn initialize(
    context: &McpContext<'_>,
    params: &Value,
) -> Result<Option<HookBinding>, rpc::Error> {
    let binding = verify(context).map_err(|error| rpc::Error::binding(&error))?;
    if let Some(value) = params.pointer("/_meta/session") {
        let claim: Claim =
            serde_json::from_value(value.clone()).map_err(|_| rpc::Error::binding(&conflict()))?;
        if !claim.consistent(context, binding.as_ref()) {
            return Err(rpc::Error::binding(&conflict()));
        }
    }
    Ok(binding)
}

impl Claim {
    fn consistent(&self, context: &McpContext<'_>, binding: Option<&HookBinding>) -> bool {
        let Some(harness) = HarnessId::from_slug(&self.harness_id) else {
            return false;
        };
        if self.host_session_id.trim().is_empty()
            || self
                .project_root
                .as_ref()
                .is_some_and(|path| path != context.project_root)
        {
            return false;
        }
        binding.is_none_or(|binding| self.matches(harness.into(), binding))
    }

    fn matches(&self, harness: HarnessNamespace, binding: &HookBinding) -> bool {
        harness == binding.session.key.harness
            && self.host_session_id == binding.host_session_id
            && self.child_id == binding.child_id
            && self
                .worktree_id
                .as_ref()
                .is_none_or(|worktree| *worktree == binding.session.scope.worktree_id)
    }
}

pub(super) fn recheck(
    context: &McpContext<'_>,
    prior: Option<&HookBinding>,
) -> Result<Option<HookBinding>, ApplicationError> {
    let current = verify(context)?;
    match (prior, current.as_ref()) {
        (None, None) => Ok(current),
        (Some(prior), Some(binding)) if same_identity(prior, binding) => Ok(current),
        _ => Err(conflict()),
    }
}

fn same_identity(prior: &HookBinding, binding: &HookBinding) -> bool {
    prior.session.key == binding.session.key
        && prior.session.scope == binding.session.scope
        && prior.host_session_id == binding.host_session_id
        && prior.child_id == binding.child_id
}
