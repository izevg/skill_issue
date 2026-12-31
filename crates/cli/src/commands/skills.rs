use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    library::{
        RepairDeps, RepairMode, RepairOutcome, RepairRequest, SkillRepairPlan,
        plan_skill_repair_with_keywords, repair_skill, resolve_repair_skill,
    },
    ports::{ScopedSkillRoot, SkillFileTarget},
    pull::{
        LoadSkillRequest, ReadResourceRequest, SearchRequest, read_skill_resource, search_skills,
        stage_skill_load,
    },
};
use skill_issue_domain::{activation::Tier, safety::KeywordEdit, session::DeliveryChannel};

use crate::{
    args::{Binding, Repair, Skills, Window},
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime, id, verify_unbound},
};

pub(super) fn run(action: Skills) -> Result<ResultOutput, Failure> {
    if let Skills::Lookup {
        query,
        limit,
        offline,
        include_delivered,
        binding,
        ..
    } = action
    {
        return lookup(query, limit as usize, offline, include_delivered, binding)
            .map(ResultOutput::from);
    }
    let runtime = Runtime::open(Local::discover()?)?;
    match action {
        Skills::Load {
            skill_id,
            window,
            binding,
            ..
        } => {
            unbound(&binding)?;
            load(&runtime, &skill_id, window).map(ResultOutput::Content)
        }
        Skills::Resource {
            skill_id,
            path,
            section,
            window,
            ..
        } => resource(&runtime, skill_id, path, section, window).map(ResultOutput::Content),
        Skills::Validate { .. } => validate(&runtime).map(ResultOutput::from),
        Skills::Repair(args) => repair(&runtime, args).map(ResultOutput::from),
        Skills::Lookup { .. } => Err(Failure::usage("Invalid lookup arguments")),
    }
}

fn unbound(binding: &Binding) -> Result<(), Failure> {
    if binding
        .session
        .as_ref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(Failure::usage(
            "Session selector must contain an identifier",
        ));
    }
    Ok(verify_unbound()?)
}

fn lookup(
    query: String,
    limit: usize,
    offline: bool,
    include_delivered: bool,
    binding: Binding,
) -> Result<Value, Failure> {
    if query.trim().is_empty() {
        return Err(Failure::usage("Lookup requires a nonblank query"));
    }
    unbound(&binding)?;
    let runtime = Runtime::open(Local::gated()?)?;
    let result = search_skills(
        &runtime.search(),
        &SearchRequest {
            query,
            limit,
            offline,
            include_delivered,
            session: None,
            project_root: runtime.project().into(),
            operation_id: format!("cli:{}", id(getrandom::fill)?),
            turn_seq: None,
        },
    )?;
    let results: Vec<_> = result.results.iter().map(|hit| json!({
        "scope_root_id":hit.scope_root_id,"skill_id":hit.skill_id,"name":hit.name,
        "description":hit.description,"score_bps":hit.score_bps,
        "tier":match hit.tier { Tier::None => "none", Tier::Optional => "optional", Tier::Required => "required" },
        "content_fingerprint":hit.content_fingerprint,
    })).collect();
    Ok(json!({
        "schema_version":"1","query":result.query,"count":results.len(),"results":results,
        "method":result.method,"ranker":result.ranker,"degraded_reason":result.degraded_reason,
        "session_binding":"unbound",
    }))
}

fn load(runtime: &Runtime, skill_id: &str, window: Window) -> Result<Value, Failure> {
    let project = runtime.project();
    load_from(
        runtime,
        project,
        runtime.root_for(project, skill_id)?,
        skill_id,
        window,
    )
}

pub(crate) fn load_from(
    runtime: &Runtime,
    project: &str,
    root: ScopedSkillRoot,
    skill_id: &str,
    window: Window,
) -> Result<Value, Failure> {
    window.validate(262_144)?;
    let output = stage_skill_load(
        &runtime.load(),
        &LoadSkillRequest {
            skill_id: skill_id.into(),
            project_root: project.into(),
            root,
            channel: DeliveryChannel::Cli,
            expected_fingerprint: window.expected_fingerprint.clone(),
            session: None,
            invocation_id: 0,
            deadline_ms: 0,
        },
    )?;
    let (content, next_offset) = load_window(&output.content, &window)?;
    Ok(json!({
        "schema_version":"1","scope_root_id":output.scope_root_id,"skill_id":output.skill_id,
        "content":content,"returned_bytes":content.len(),"total_bytes":output.total_bytes,
        "offset_bytes":window.offset_bytes,"next_offset":next_offset,
        "truncated":window.offset_bytes > 0 || next_offset.is_some(),
        "file_sha256":output.file_sha256,"content_fingerprint":output.content_fingerprint,
        "session_binding":"unbound",
    }))
}

fn load_window<'a>(content: &'a str, window: &Window) -> Result<(&'a str, Option<usize>), Failure> {
    const MAX_BYTES: usize = 262_144;
    let start = window.offset_bytes;
    let max = window.max_bytes.map_or(MAX_BYTES, |max| max as usize);
    if !content.is_char_boundary(start) {
        return Err(Failure::usage("Invalid load window"));
    }
    let end = content.floor_char_boundary(start.saturating_add(max).min(content.len()));
    Ok((&content[start..end], (end < content.len()).then_some(end)))
}

fn resource(
    runtime: &Runtime,
    skill_id: String,
    path: Option<String>,
    section: Option<String>,
    window: Window,
) -> Result<Value, Failure> {
    window.validate(131_072)?;
    if path.is_none() && section.is_none() {
        return Err(Failure::usage("Specify --path or --section"));
    }
    let root = runtime.root_for(runtime.project(), &skill_id)?;
    let result = read_skill_resource(
        &runtime.load(),
        &ReadResourceRequest {
            skill_id,
            project_root: runtime.project().into(),
            root,
            rel_path: path.unwrap_or_default(),
            section,
            expected_fingerprint: window.expected_fingerprint,
            offset_bytes: window.offset_bytes,
            max_bytes: window.max_bytes.map(|max| max as usize),
        },
    )?;
    Ok(json!({
        "schema_version":"1","skill_id":result.skill_id,"rel_path":result.rel_path,"content":result.content,
        "content_fingerprint":result.resource_fingerprint,"catalog_fingerprint":result.catalog_fingerprint,
        "resource_fingerprint":result.resource_fingerprint,"sha256":result.sha256,"total_bytes":result.total_bytes,
        "offset_bytes":result.offset_bytes,"returned_bytes":result.content.len(),"next_offset":result.next_offset,
        "truncated":result.truncated,
    }))
}

fn validate(runtime: &Runtime) -> Result<Value, Failure> {
    let issues = collect_issues(runtime)?;
    Ok(json!({"schema_version":"1","issue_count":issues.len(),"issues":issues}))
}

pub(super) fn collect_issues(runtime: &Runtime) -> Result<Vec<Value>, Failure> {
    Ok(runtime
        .store
        .list_skill_issues(None)?
        .iter()
        .map(issue_json)
        .collect())
}

pub(crate) fn issue_json(issue: &skill_issue_application::ports::SkillIssueRecord) -> Value {
    use skill_issue_domain::safety::SkillIssueSeverity;
    let severity = match issue.severity {
        SkillIssueSeverity::Error => "error",
        SkillIssueSeverity::Warning => "warning",
    };
    json!({
        "scope_root_id":issue.scope_root_id,"path":issue.path,"skill_id":issue.skill_id,
        "severity":severity,
        "code":issue.code.wire_code(),"message":issue.message,"pre_image_sha256":issue.pre_image_sha256,
    })
}

fn keyword_edit_from_args(args: &Repair) -> Option<KeywordEdit> {
    if !args.add_keyword.is_empty() {
        Some(KeywordEdit::Add(args.add_keyword.clone()))
    } else {
        args.set_keywords.clone().map(KeywordEdit::Set)
    }
}

pub(crate) fn repair(runtime: &Runtime, args: Repair) -> Result<Value, Failure> {
    let root = runtime
        .roots
        .iter()
        .find(|candidate| candidate.scope_root_id == args.root)
        .cloned()
        .ok_or_else(|| ApplicationError::SkillNotFound(args.skill.clone()))?;
    let deps = RepairDeps { fs: &runtime.fs };
    let keyword_edit = keyword_edit_from_args(&args);
    if args.plan || (args.apply && !args.confirm_maintenance) {
        let plan = plan_skill_repair_with_keywords(&deps, &root, &args.skill, keyword_edit)?;
        if args.apply {
            return Err(unconfirmed_repair(plan.as_ref()));
        }
        return Ok(plan.map_or_else(no_repair, plan_report));
    }
    execute_repair(runtime, root, args, keyword_edit)
}

fn execute_repair(
    runtime: &Runtime,
    root: ScopedSkillRoot,
    args: Repair,
    keyword_edit: Option<KeywordEdit>,
) -> Result<Value, Failure> {
    let deps = RepairDeps { fs: &runtime.fs };
    let file = resolve_repair_skill(deps.fs, &root, &args.skill)?
        .ok_or_else(|| ApplicationError::SkillNotFound(args.skill.clone()))?;
    let target = SkillFileTarget {
        scope_root_id: args.root.clone(),
        skill_id: args.skill.clone(),
        target_rel_path: file.rel_path.clone(),
    };
    if args.rollback {
        return rollback(runtime, &args, &target);
    }
    super::governance::preflight_repair_refresh(runtime)?;
    let result = repair_skill(
        &deps,
        &RepairRequest {
            root,
            skill_id: args.skill,
            rel_path: file.rel_path,
            dir_slug: file.dir_slug,
            plan_id: args.plan_id.map(Into::into),
            expected_sha256: args.expect_sha256,
            mode: RepairMode::Apply,
            keyword_edit,
        },
    )?;
    repair_report(runtime, &target, result)
}

fn plan_report(plan: SkillRepairPlan) -> Value {
    json!({
        "schema_version":"1","status":"planned","plan_id":plan.plan_id.as_str(),
        "pre_image_sha256":plan.pre_image_sha256,"post_image_sha256":plan.post_image_sha256,
        "proposed_content":plan.proposed_content,"frontmatter_diff":plan.frontmatter_diff,
        "target":{
            "scope_root_id":plan.target.scope_root_id,"skill_id":plan.target.skill_id,
            "rel_path":plan.target.target_rel_path,"canonical_path":plan.canonical_target_path,
        },
    })
}

fn no_repair() -> Value {
    json!({"schema_version":"1","status":"no_repair_needed"})
}

#[cfg(test)]
#[path = "tests/skills.rs"]
mod tests;

fn unconfirmed_repair(plan: Option<&SkillRepairPlan>) -> Failure {
    let Some(plan) = plan else {
        return Failure::new(
            6,
            "GUARDED_WRITE_REQUIRED",
            "Confirm maintenance before applying a repair",
        );
    };
    let mut failure = Failure::new(
        6,
        "GUARDED_WRITE_REQUIRED",
        &format!(
            "Confirm maintenance before applying repair plan {} (pre-image {}, post-image {})",
            plan.plan_id.as_str(),
            plan.pre_image_sha256,
            plan.post_image_sha256,
        ),
    );
    failure.envelope["error"]["details"] = json!({
        "plan_id":plan.plan_id.as_str(),"pre_image_sha256":plan.pre_image_sha256,
        "post_image_sha256":plan.post_image_sha256,
    });
    failure
}

fn rollback(runtime: &Runtime, args: &Repair, target: &SkillFileTarget) -> Result<Value, Failure> {
    if args.confirm_maintenance && args.backup_id.is_none() {
        return Err(Failure::usage("Confirmed rollback requires --backup-id"));
    }
    let restored = runtime
        .fs
        .rollback_repair(target, args.backup_id.as_deref(), args.confirm_maintenance)?
        .ok_or_else(|| {
            Failure::new(
                4,
                "BACKUP_NOT_FOUND",
                "Backup did not match the scoped target and live image",
            )
        })?;
    if restored.applied {
        super::index_refresh(runtime, false)?;
        return Ok(
            json!({"schema_version":"1","status":"rolled_back","backup_id":restored.backup_id}),
        );
    }
    let mut failure = Failure::new(
        6,
        "GUARDED_WRITE_REQUIRED",
        &format!(
            "Confirm backup {} to restore post-image {}",
            restored.backup_id, restored.post_image_sha256
        ),
    );
    failure.envelope["error"]["details"] = json!({
        "backup_id":restored.backup_id,"pre_image_sha256":restored.pre_image_sha256,
        "post_image_sha256":restored.post_image_sha256,
    });
    Err(failure)
}

fn repair_report(
    runtime: &Runtime,
    target: &SkillFileTarget,
    result: RepairOutcome,
) -> Result<Value, Failure> {
    Ok(match result {
        RepairOutcome::NoRepairNeeded => no_repair(),
        RepairOutcome::Planned { .. } => {
            return Err(Failure::unavailable("Unexpected repair plan during apply"));
        }
        RepairOutcome::Applied {
            plan_id,
            backup_id,
            pre_image_sha256,
            post_image_sha256,
        } => {
            if let Err(refresh_err) = super::index_refresh(runtime, false) {
                return super::governance::compensate_failed_refresh(
                    runtime,
                    target,
                    &backup_id,
                    refresh_err,
                );
            }
            json!({
                "schema_version":"1","status":"applied","plan_id":plan_id.as_str(),"backup_id":backup_id,
                "pre_image_sha256":pre_image_sha256,"post_image_sha256":post_image_sha256,
            })
        }
    })
}
