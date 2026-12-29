mod resource;

use serde::Deserialize;
use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    ports::{IndexedSkillRecord, ScopedSkillRoot},
    pull::{LoadSkillRequest, list_skills, stage_skill_load},
};
use skill_issue_domain::session::DeliveryChannel;

use super::{Scope, catalog::root_kind, invalid, nonblank};

pub(super) use resource::{reference, resource};

pub(super) const LOAD_CAP: usize = 262_144;
pub(super) const RESOURCE_CAP: usize = 131_072;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoadArgs {
    skill_id: Option<String>,
    skill_key: Option<String>,
    #[serde(flatten)]
    window: Window,
}

#[derive(Deserialize, Default)]
struct Window {
    offset_bytes: Option<usize>,
    max_bytes: Option<usize>,
    expected_fingerprint: Option<String>,
}

impl Window {
    fn validate(&self, cap: usize) -> Result<(), ApplicationError> {
        if self
            .max_bytes
            .is_some_and(|bytes| !(1024..=cap).contains(&bytes))
            || self
                .expected_fingerprint
                .as_ref()
                .is_some_and(|digest| !valid_fingerprint(digest))
            || (self.offset() > 0 && self.expected_fingerprint.is_none())
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn offset(&self) -> usize {
        self.offset_bytes.unwrap_or_default()
    }
}

fn valid_fingerprint(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn input_key(input: &LoadArgs, aliases: bool) -> Result<&str, ApplicationError> {
    match (&input.skill_id, &input.skill_key, aliases) {
        (_, Some(_), false) => Err(invalid()),
        (Some(id), Some(key), true) if id != key => Err(invalid()),
        (Some(id), _, _) | (None, Some(id), true) => Ok(id),
        _ => Err(invalid()),
    }
}

struct Target {
    root: ScopedSkillRoot,
    record: IndexedSkillRecord,
}

fn target(scope: &Scope<'_>, id: &str) -> Result<Target, ApplicationError> {
    nonblank(id)?;
    let store = scope.server.deps.load.store;
    let id = id.trim();
    let record = match store
        .load_skill_record(scope.project(), id)?
        .filter(|record| record.available)
    {
        Some(record) => record,
        None => resolve_compat(scope, id)?,
    };
    let root = store
        .load_skill_root(&record.key.scope_root_id)?
        .ok_or_else(|| ApplicationError::FingerprintMismatch(record.key.skill_id.clone()))?;
    Ok(Target { root, record })
}

fn resolve_compat(scope: &Scope<'_>, id: &str) -> Result<IndexedSkillRecord, ApplicationError> {
    let mut records = list_skills(scope.server.deps.load.store, scope.project())?;
    let folded = id.to_lowercase();
    let suffix = format!("{folded}-agent");
    for predicate in [
        |record: &IndexedSkillRecord, key: &str| record.key.skill_id.to_lowercase() == key,
        |record: &IndexedSkillRecord, key: &str| record.name.to_lowercase() == key,
    ] {
        if let Some(index) = unique_index(&records, |record| predicate(record, &folded)) {
            return Ok(records.swap_remove(index));
        }
    }
    unique_index(&records, |record| {
        record.key.skill_id.to_lowercase() == suffix
    })
    .map(|index| records.swap_remove(index))
    .ok_or_else(|| ApplicationError::SkillNotFound(id.into()))
}

fn unique_index(
    records: &[IndexedSkillRecord],
    matches: impl Fn(&IndexedSkillRecord) -> bool,
) -> Option<usize> {
    let mut candidates = records
        .iter()
        .enumerate()
        .filter(|(_, record)| record.available && matches(record));
    let (index, _) = candidates.next()?;
    candidates.next().is_none().then_some(index)
}

pub(super) fn load(scope: &Scope<'_>, input: LoadArgs) -> Result<Value, ApplicationError> {
    input.window.validate(LOAD_CAP)?;
    let target = target(
        scope,
        input_key(&input, scope.server.options.compat_tool_aliases)?,
    )?;
    let request = stage_request(scope, &target, &input.window);
    if request.session.is_none() {
        verify_read_only_scope(scope)?;
    }
    let output = stage_skill_load(&scope.server.deps.load, &request)?;
    render_load(
        scope,
        &target,
        &output,
        &input.window,
        request.invocation_id,
    )
}

fn verify_read_only_scope(scope: &Scope<'_>) -> Result<(), ApplicationError> {
    let Some(session) = scope.session else {
        return Ok(());
    };
    let deps = &scope.server.deps.load;
    deps.store
        .load_session_snapshot(session, deps.clock.now_ms())?
        .filter(|snapshot| snapshot.session == *session)
        .map(|_| ())
        .ok_or_else(|| {
            ApplicationError::SessionBindingConflict("session scope or generation changed".into())
        })
}

fn stage_request(scope: &Scope<'_>, target: &Target, window: &Window) -> LoadSkillRequest {
    let record = &target.record;
    let whole = window.offset_bytes.is_none()
        && window.max_bytes.is_none()
        && record.bytes <= LOAD_CAP as u64;
    let session = scope.session.filter(|_| whole).cloned();
    let context = scope.server.context;
    let invocation_id = session
        .as_ref()
        .map(|_| (context.next_invocation_id)())
        .unwrap_or_default();
    let deadline_ms = i64::try_from(
        scope
            .server
            .deps
            .load
            .clock
            .now_ms()
            .saturating_add(context.load_receipt_timeout_ms),
    )
    .unwrap_or(i64::MAX);
    LoadSkillRequest {
        skill_id: record.key.skill_id.clone(),
        project_root: scope.project().into(),
        root: target.root.clone(),
        channel: DeliveryChannel::Mcp,
        expected_fingerprint: Some(
            window
                .expected_fingerprint
                .clone()
                .unwrap_or_else(|| record.key.version_hash.clone()),
        ),
        session,
        invocation_id,
        deadline_ms,
    }
}

fn render_load(
    scope: &Scope<'_>,
    target: &Target,
    output: &skill_issue_application::pull::LoadSkillOutput,
    window: &Window,
    invocation_id: u64,
) -> Result<Value, ApplicationError> {
    let offset = window.offset();
    let (content, next_offset, truncated) = slice(
        &output.content,
        offset,
        window.max_bytes.unwrap_or(LOAD_CAP),
    )?;
    let mut value = load_json(scope, target, output);
    value["content"] = json!(content);
    value["offset_bytes"] = json!(offset);
    value["returned_bytes"] = json!(content.len());
    value["next_offset"] = json!(next_offset);
    value["truncated"] = json!(truncated);
    if let Some(session) = scope.session {
        value["context_generation"] = json!(session.generation);
        if let Some(state) = output.delivery_state {
            value["delivery_state"] = json!(state);
        }
        if output.load_staged {
            value["invocation_id"] = json!(invocation_id);
        }
    }
    Ok(value)
}

fn load_json(
    scope: &Scope<'_>,
    target: &Target,
    output: &skill_issue_application::pull::LoadSkillOutput,
) -> Value {
    let record = &target.record;
    let resources: Vec<_> = record.resources.iter().map(|entry| json!({
        "rel_path":entry.rel_path,"kind":entry.kind,"bytes":entry.bytes,"sha256":entry.sha256
    })).collect();
    json!({
        "schema_version":"1","session_binding":scope.binding_label(),"scope_root_id":output.scope_root_id,
        "skill_id":output.skill_id,"name":record.name,"description":record.description,"version":record.version,
        "provenance":{"scope_kind":root_kind(target.root.scope_kind),"root_path":target.root.root_path,
            "rel_path":record.rel_path,"shadowed_scope_root_ids":[]},
        "content_fingerprint":output.content_fingerprint,"file_sha256":output.file_sha256,
        "total_bytes":output.total_bytes,"token_estimate":record.token_estimate,"resources":resources
    })
}

fn slice(
    value: &str,
    offset: usize,
    cap: usize,
) -> Result<(&str, Option<usize>, bool), ApplicationError> {
    if !value.is_char_boundary(offset) {
        return Err(invalid());
    }
    let end = value.floor_char_boundary(offset.saturating_add(cap).min(value.len()));
    let next = (end < value.len()).then_some(end);
    Ok((&value[offset..end], next, offset > 0 || next.is_some()))
}
