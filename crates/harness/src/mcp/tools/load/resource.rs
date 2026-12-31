use serde::Deserialize;
use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    pull::{ReadResourceOutput, ReadResourceRequest, read_skill_resource},
};

use super::{RESOURCE_CAP, Scope, Target, Window, target};
use crate::mcp::tools::{invalid, nonblank};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::mcp::tools) struct ResourceArgs {
    skill_id: String,
    path: Option<String>,
    section: Option<String>,
    session_token: Option<String>,
    #[serde(flatten)]
    window: Window,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::mcp::tools) struct ReferenceArgs {
    skill_key: String,
    section: Option<String>,
    session_token: Option<String>,
}

pub(in crate::mcp::tools) fn resource(
    scope: &Scope<'_>,
    args: ResourceArgs,
) -> Result<Value, ApplicationError> {
    args.window.validate(RESOURCE_CAP)?;
    let path = resource_path(args.path, args.section.as_deref())?;
    let resolved = scope.resolve_with_token(args.session_token.as_deref())?;
    let effective = scope.with_session(resolved.session.as_ref());
    let target = target(&effective, &args.skill_id)?;
    let result = read(&effective, &target, path, args.section, args.window)?;
    let mut value = json!({
        "schema_version":"1","session_binding":effective.binding_label(),
        "skill_id":result.skill_id,"rel_path":result.rel_path,"content":result.content,
        "content_fingerprint":result.resource_fingerprint,"catalog_fingerprint":result.catalog_fingerprint,
        "resource_fingerprint":result.resource_fingerprint,"sha256":result.sha256,"total_bytes":result.total_bytes,
        "offset_bytes":result.offset_bytes,"returned_bytes":result.content.len(),"next_offset":result.next_offset,
        "truncated":result.truncated
    });
    attach_scope_fields(&mut value, &effective, resolved.token_stale);
    Ok(value)
}

fn resource_path(path: Option<String>, section: Option<&str>) -> Result<String, ApplicationError> {
    match path {
        Some(path) => {
            nonblank(&path)?;
            validate_path(&path)?;
            Ok(path)
        }
        None => {
            nonblank(section.ok_or_else(invalid)?)?;
            Ok(String::new())
        }
    }
}

fn validate_path(path: &str) -> Result<(), ApplicationError> {
    if path.contains(['\\', '\0', ':'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(ApplicationError::ContainmentDenied {
            code: "PATH_TRAVERSAL",
            detail: "resource path must remain inside its skill directory".into(),
        });
    }
    Ok(())
}

fn read(
    scope: &Scope<'_>,
    target: &Target,
    path: String,
    section: Option<String>,
    window: Window,
) -> Result<ReadResourceOutput, ApplicationError> {
    read_skill_resource(
        &scope.server.deps.load,
        &ReadResourceRequest {
            skill_id: target.record.key.skill_id.clone(),
            project_root: scope.project().into(),
            root: target.root.clone(),
            rel_path: path,
            section,
            offset_bytes: window.offset(),
            max_bytes: window.max_bytes,
            expected_fingerprint: window.expected_fingerprint,
        },
    )
}

pub(in crate::mcp::tools) fn reference(
    scope: &Scope<'_>,
    args: ReferenceArgs,
) -> Result<Value, ApplicationError> {
    nonblank(&args.skill_key)?;
    let resolved = scope.resolve_with_token(args.session_token.as_deref())?;
    let effective = scope.with_session(resolved.session.as_ref());
    let target = target(&effective, &args.skill_key)?;
    let section = args.section.filter(|section| !section.trim().is_empty());
    let (content, truncated, fallback) = resolve_reference(&effective, &target, &section)?;
    let mut value = reference_json(&target, section, content, truncated, fallback);
    if args.session_token.is_some() {
        value["session_binding"] = json!(effective.binding_label());
        attach_scope_fields(&mut value, &effective, resolved.token_stale);
    }
    Ok(value)
}

fn resolve_reference(
    scope: &Scope<'_>,
    target: &Target,
    section: &Option<String>,
) -> Result<(String, bool, bool), ApplicationError> {
    if section.is_some() {
        return match read(
            scope,
            target,
            String::new(),
            section.clone(),
            Window::default(),
        ) {
            Ok(output) => Ok((output.content, output.truncated, false)),
            Err(ApplicationError::ResourceNotFound(_)) => {
                let (content, truncated) = concatenate(scope, target)?;
                Ok((content, truncated, true))
            }
            Err(error) => Err(error),
        };
    }
    let (content, truncated) = concatenate(scope, target)?;
    Ok((content, truncated, true))
}

fn attach_scope_fields(value: &mut Value, scope: &Scope<'_>, token_stale: bool) {
    if let Some(session) = scope.session {
        value["context_generation"] = json!(session.generation);
    }
    if token_stale {
        value["session_token_stale"] = json!(true);
    }
}

fn reference_json(
    target: &Target,
    section: Option<String>,
    content: String,
    truncated: bool,
    fallback: bool,
) -> Value {
    json!({
        "skill_key":target.record.key.skill_id,"section":section,"references_md":content,
        "version":target.record.version,"fallback_full_references":fallback,"truncated":truncated
    })
}

fn concatenate(scope: &Scope<'_>, target: &Target) -> Result<(String, bool), ApplicationError> {
    let mut paths: Vec<_> = target
        .record
        .resources
        .iter()
        .map(|resource| &resource.rel_path)
        .filter(|path| {
            path.strip_prefix("references/")
                .is_some_and(|name| !name.contains('/') && name.ends_with(".md"))
        })
        .collect();
    paths.sort_unstable();
    let mut combined = String::new();
    for path in paths {
        let sep = if combined.is_empty() { "" } else { "\n\n" };
        let remaining = RESOURCE_CAP.saturating_sub(combined.len() + sep.len());
        if remaining == 0 {
            return Ok((combined, true));
        }
        let window = Window {
            max_bytes: Some(remaining),
            ..Window::default()
        };
        let output = read(scope, target, path.clone(), None, window)?;
        if !output.content.is_empty() {
            combined.push_str(sep);
            combined.push_str(&output.content);
        }
        if output.truncated {
            return Ok((combined, true));
        }
    }
    Ok((combined, false))
}
