use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use skill_issue_setup::io::{ApplyGuard, Plan};
use skill_issue_setup::{
    Env, HarnessId, Program, Scope, apply_setup, apply_uninstall, plan_setup, plan_uninstall,
};
use tempfile::TempDir;

pub(super) struct Sandbox {
    root: TempDir,
    pub(super) project: PathBuf,
    pub(super) env: Env,
}

impl Sandbox {
    pub(super) fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        let home = root.path().join("home");
        fs::create_dir(&project)?;
        fs::create_dir(&home)?;
        let env = Env {
            home: Some(home),
            xdg_config: Some(root.path().join("xdg-config")),
            codex_home: Some(root.path().join("codex")),
            hermes_home: Some(root.path().join("hermes")),
            pi_dir: Some(root.path().join("pi")),
            openclaw_dir: Some(root.path().join("openclaw")),
            openclaw_home: None,
            vscode_dir: Some(root.path().join("vscode")),
            cursor_dir: Some(root.path().join("cursor")),
            data_dir: Some(root.path().join("data")),
        };
        Ok(Self { root, project, env })
    }

    pub(super) fn path(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    pub(super) fn write(&self, relative: &str, bytes: impl AsRef<[u8]>) -> io::Result<PathBuf> {
        let path = self.path(relative);
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("fixture path has no parent"))?;
        fs::create_dir_all(parent)?;
        fs::write(&path, bytes)?;
        Ok(path)
    }

    pub(super) fn setup_plan(&self, id: HarnessId) -> skill_issue_setup::Result<Plan> {
        plan_setup(
            &self.env,
            &self.project,
            id,
            Scope::default_for(id),
            &Program::default(),
        )
    }

    pub(super) fn uninstall_plan(
        &self,
        id: HarnessId,
        force: bool,
    ) -> skill_issue_setup::Result<Plan> {
        plan_uninstall(&self.env, &self.project, id, Scope::default_for(id), force)
    }

    pub(super) fn install(&self, id: HarnessId) -> skill_issue_setup::Result<()> {
        let plan = self.setup_plan(id)?;
        apply_setup(&plan, guard(&plan))
    }

    pub(super) fn uninstall(&self, id: HarnessId, force: bool) -> skill_issue_setup::Result<()> {
        let plan = self.uninstall_plan(id, force)?;
        apply_uninstall(&plan, guard(&plan))
    }

    pub(super) fn manifest(&self, plan: &Plan) -> PathBuf {
        self.path("data/backups/setup")
            .join(plan.plan_id())
            .join("manifest.json")
    }

    pub(super) fn manifest_operations(&self) -> super::TestResultValue<Vec<String>> {
        let mut operations = fs::read_dir(self.path("data/backups/setup"))?
            .filter_map(|entry| match entry {
                Ok(entry) if entry.file_name() == "active" => None,
                other => Some(other),
            })
            .map(|entry| {
                read_json(&entry?.path().join("manifest.json")).and_then(|manifest| {
                    manifest["operation"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "missing operation".into())
                })
            })
            .collect::<super::TestResultValue<Vec<_>>>()?;
        operations.sort_unstable();
        Ok(operations)
    }
}

pub(super) fn guard(plan: &Plan) -> ApplyGuard<'_> {
    ApplyGuard {
        plan_id: plan.plan_id(),
        expect_sha256: plan.pre_image_sha256(),
        confirm_maintenance: true,
    }
}

pub(super) fn read_json(path: &Path) -> super::TestResultValue<serde_json::Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
