use std::path::{Path, PathBuf};

use skill_issue_harness::plugins::{
    HERMES_PLUGIN, OPENCLAW_MANIFEST, OPENCLAW_PLUGIN, OPENCODE_PLUGIN, PI_EXTENSION,
};

use super::env::{Env, Scope};
use super::storage::{canonical_target, checked_child, metadata, parent};
use crate::merge::Format;
use crate::{HarnessId, Result, SetupError};

#[derive(Clone, Copy)]
pub(super) enum Contents {
    Config(Format),
    Plugin(&'static [u8]),
}

pub(super) struct TargetFile {
    pub(super) path: PathBuf,
    pub(super) contents: Contents,
}

pub(super) fn files(
    env: &Env,
    project: &Path,
    harness: HarnessId,
    scope: Scope,
    include_alternates: bool,
) -> Result<Vec<TargetFile>> {
    let mut targets = match scope {
        Scope::Project => project_files(project, harness, include_alternates)?,
        Scope::User => user_files(env, harness)?,
    };
    for filing in &mut targets {
        let boundary = scope_boundary(env, project, scope, &filing.path)?;
        let relative = filing
            .path
            .strip_prefix(boundary)
            .map_err(|_| SetupError::InvalidPath(filing.path.clone()))?;
        let marker = canonical_target(&boundary.join(".skill-issue-boundary"))?;
        filing.path = checked_child(parent(&marker)?, relative)?;
    }
    Ok(targets)
}

fn scope_boundary<'a>(
    env: &'a Env,
    project: &'a Path,
    scope: Scope,
    path: &Path,
) -> Result<&'a Path> {
    match scope {
        Scope::Project => Ok(project),
        Scope::User => [
            env.home.as_deref(),
            env.xdg_config.as_deref(),
            env.codex_home.as_deref(),
            env.hermes_home.as_deref(),
            env.pi_dir.as_deref(),
            env.openclaw_dir.as_deref(),
            env.openclaw_home.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|base| path.starts_with(base))
        .max_by_key(|base| base.components().count())
        .ok_or_else(|| SetupError::InvalidPath(path.into())),
    }
}

fn project_files(root: &Path, id: HarnessId, include_alternates: bool) -> Result<Vec<TargetFile>> {
    let files = match id {
        HarnessId::Codex => codex(&root.join(".codex"), &root.join(".codex")),
        HarnessId::Antigravity => config(root, ".agents/hooks.json", Format::Json(id)),
        HarnessId::Claude => config(root, ".claude/settings.json", Format::Json(id)),
        HarnessId::Cursor => config(root, ".cursor/hooks.json", Format::Json(id)),
        HarnessId::Qoder => config(root, ".qoder/settings.json", Format::Json(id)),
        HarnessId::ZCode => project_zcode(root, include_alternates)?,
        HarnessId::Opencode => vec![plugin(
            root,
            ".opencode/plugins/skill-issue.ts",
            OPENCODE_PLUGIN,
        )],
        HarnessId::Pi => vec![plugin(root, ".pi/extensions/skill-issue.ts", PI_EXTENSION)],
        _ => return Err(SetupError::UserScopeOnly(id.as_str())),
    };
    Ok(files)
}

fn user_files(env: &Env, id: HarnessId) -> Result<Vec<TargetFile>> {
    let files = match id {
        HarnessId::Codex => codex(&env.home()?.join(".codex"), &env.codex_dir()?),
        HarnessId::Kimi => config(env.home()?, ".kimi-code/config.toml", Format::Kimi),
        HarnessId::Opencode | HarnessId::Pi | HarnessId::Hermes | HarnessId::Openclaw => {
            user_plugins(env, id)?
        }
        _ => config(env.home()?, user_hook_path(id)?, Format::Json(id)),
    };
    Ok(files)
}

fn user_plugins(env: &Env, id: HarnessId) -> Result<Vec<TargetFile>> {
    let files = match id {
        HarnessId::Opencode => vec![plugin(
            &env.opencode_dir()?,
            "plugins/skill-issue.ts",
            OPENCODE_PLUGIN,
        )],
        HarnessId::Pi => vec![plugin(
            &env.home_or(&env.pi_dir, ".pi/agent")?,
            "extensions/skill-issue.ts",
            PI_EXTENSION,
        )],
        HarnessId::Hermes => hermes(&env.hermes_dir()?),
        HarnessId::Openclaw => openclaw(&env.openclaw_dir()?),
        _ => return Err(SetupError::InvalidPath(id.as_str().into())),
    };
    Ok(files)
}

fn user_hook_path(id: HarnessId) -> Result<&'static str> {
    match id {
        HarnessId::Antigravity => Ok(".gemini/config/hooks.json"),
        HarnessId::Claude => Ok(".claude/settings.json"),
        HarnessId::Cursor => Ok(".cursor/hooks.json"),
        HarnessId::Qoder => Ok(".qoder/settings.json"),
        HarnessId::ZCode => Ok(".zcode/cli/config.json"),
        _ => Err(SetupError::InvalidPath(id.as_str().into())),
    }
}

fn project_zcode(root: &Path, include_alternates: bool) -> Result<Vec<TargetFile>> {
    let standard = root.join(".zcode/config.json");
    let alternate = root.join("zcode.json");
    let standard_exists = metadata(&standard)?.is_some();
    let alternate_exists = metadata(&alternate)?.is_some();
    let targets = match (standard_exists, alternate_exists, include_alternates) {
        (false, true, _) => vec![alternate],
        (true, true, true) => vec![standard, alternate],
        _ => vec![standard],
    };
    Ok(targets
        .into_iter()
        .map(|path| TargetFile {
            path,
            contents: Contents::Config(Format::Json(HarnessId::ZCode)),
        })
        .collect())
}

fn codex(toml: &Path, json: &Path) -> Vec<TargetFile> {
    let mut files = config(toml, "config.toml", Format::Codex);
    files.extend(config(json, "hooks.json", Format::Json(HarnessId::Codex)));
    files
}

fn hermes(root: &Path) -> Vec<TargetFile> {
    const MANIFEST: &str = "name: skill-issue\nversion: \"1.0\"\ndescription: Advisory skill recommendations\nprovides_hooks:\n  - on_session_start\n  - on_session_end\n  - pre_llm_call\n  - transform_tool_result\n";
    let plugin_root = root.join("plugins/skill-issue");
    let mut files = vec![
        plugin(&plugin_root, "plugin.py", HERMES_PLUGIN),
        plugin(
            &plugin_root,
            "__init__.py",
            "from .plugin import register as register\n",
        ),
        plugin(&plugin_root, "plugin.yaml", MANIFEST),
    ];
    files.extend(config(root, "config.yaml", Format::Hermes));
    files
}

fn openclaw(root: &Path) -> Vec<TargetFile> {
    let root = root.join("extensions/skill-issue");
    vec![
        plugin(&root, "index.js", OPENCLAW_PLUGIN),
        plugin(&root, "openclaw.plugin.json", OPENCLAW_MANIFEST),
    ]
}

fn config(root: &Path, name: &str, format: Format) -> Vec<TargetFile> {
    vec![TargetFile {
        path: root.join(name),
        contents: Contents::Config(format),
    }]
}

fn plugin(root: &Path, name: &str, bytes: &'static str) -> TargetFile {
    TargetFile {
        path: root.join(name),
        contents: Contents::Plugin(bytes.as_bytes()),
    }
}

pub(crate) fn native_roots(
    env: &Env,
    project: &Path,
    id: HarnessId,
    scope: Scope,
) -> Result<Vec<PathBuf>> {
    match scope {
        Scope::Project => Ok(project_skill_root(project, id).into_iter().collect()),
        Scope::User => user_skill_roots(env, id),
    }
}

fn project_skill_root(project: &Path, id: HarnessId) -> Option<PathBuf> {
    let relative = match id {
        HarnessId::Codex => ".codex/skills",
        HarnessId::Antigravity => ".gemini/skills",
        HarnessId::Claude => ".claude/skills",
        HarnessId::Cursor => ".cursor/skills",
        HarnessId::Qoder => ".qoder/skills",
        HarnessId::ZCode => ".zcode/skills",
        HarnessId::Opencode => ".opencode/skills",
        HarnessId::Pi => ".pi/skills",
        _ => return None,
    };
    Some(project.join(relative))
}

fn user_skill_roots(env: &Env, id: HarnessId) -> Result<Vec<PathBuf>> {
    let mut roots = match id {
        HarnessId::Codex => vec![
            env.codex_dir()?.join("skills"),
            env.home()?.join(".codex/skills"),
        ],
        HarnessId::Antigravity => vec![
            env.home()?.join(".gemini/antigravity/skills"),
            env.home()?.join(".gemini/skills"),
        ],
        _ => vec![user_skill_base(env, id)?.join("skills")],
    };
    roots.dedup();
    Ok(roots)
}

fn user_skill_base(env: &Env, id: HarnessId) -> Result<PathBuf> {
    match id {
        HarnessId::Kimi => Ok(env.home()?.join(".kimi-code")),
        HarnessId::Opencode => env.opencode_dir(),
        HarnessId::Hermes => env.hermes_dir(),
        HarnessId::Pi => env.home_or(&env.pi_dir, ".pi/agent"),
        HarnessId::Openclaw => env.openclaw_dir(),
        _ => Ok(env.home()?.join(format!(".{}", id.as_str()))),
    }
}
