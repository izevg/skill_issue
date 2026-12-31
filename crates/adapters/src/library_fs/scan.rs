use std::collections::BTreeSet;

use skill_issue_application::{
    ApplicationError,
    ports::{RawSkillFile, ResourceEntry, SkillIssueRecord},
};
use skill_issue_domain::safety::{ObjId, SkillIssueCode, SkillIssueSeverity, WalkOutcome};

use super::{Node, RESOURCE_LIMIT, SKILL_LIMIT, denied, read, walk};
use crate::digest::sha256_hex;

#[cfg(test)]
#[path = "tests/scanner_limit.rs"]
mod tests;

struct Scanner<'a> {
    anchor: &'a Node,
    ancestors: BTreeSet<ObjId>,
}

pub(super) fn skills_and_issues(
    root: Node,
    root_id: &str,
) -> Result<(Vec<RawSkillFile>, Vec<SkillIssueRecord>), ApplicationError> {
    let mut scanner = Scanner {
        anchor: &root,
        ancestors: BTreeSet::from([root.id]),
    };
    let mut skills = Vec::new();
    let mut issues = Vec::new();
    scanner.scan(&root, "", root_id, &mut skills, &mut issues)?;
    Ok((skills, issues))
}

fn descendant_path(parent: &str, child: &str) -> String {
    if parent.is_empty() {
        child.to_owned()
    } else {
        format!("{parent}/{child}")
    }
}

fn missing_skill_issue(root_id: &str, rel: &str) -> SkillIssueRecord {
    SkillIssueRecord {
        scope_root_id: root_id.to_owned(),
        path: rel.to_owned(),
        skill_id: None,
        severity: SkillIssueSeverity::Warning,
        code: SkillIssueCode::MissingSkillMd,
        message: format!("skill directory '{rel}' is missing SKILL.md"),
        pre_image_sha256: String::new(),
    }
}

fn is_resource_dir(name: &str) -> bool {
    matches!(name, "references" | "scripts" | "assets")
}

fn has_boilerplate_segment(rel: &str) -> bool {
    rel.split('/').any(|segment| {
        matches!(
            segment,
            "examples"
                | "example"
                | "build"
                | "dist"
                | "target"
                | "fixtures"
                | "samples"
                | "node_modules"
                | "__pycache__"
        )
    })
}

fn should_report_missing_skill(rel: &str, found_skill: bool, has_resource_dir: bool) -> bool {
    !rel.is_empty() && !found_skill && has_resource_dir && !has_boilerplate_segment(rel)
}

impl Scanner<'_> {
    fn scan(
        &mut self,
        dir: &Node,
        rel: &str,
        root_id: &str,
        skills: &mut Vec<RawSkillFile>,
        issues: &mut Vec<SkillIssueRecord>,
    ) -> Result<bool, ApplicationError> {
        let names = walk::list(dir)?;
        if names.iter().any(|name| name == "SKILL.md") {
            skills.push(self.skill(dir, rel, root_id)?);
            return Ok(true);
        }
        let scoped = self.scoped_global_names(rel, root_id, &names)?;
        let (found_skill, has_resource_dir) = self.scan_children(
            rel,
            scoped.as_deref().unwrap_or(&names),
            root_id,
            skills,
            issues,
        )?;
        if should_report_missing_skill(rel, found_skill, has_resource_dir) {
            issues.push(missing_skill_issue(root_id, rel));
        }
        Ok(found_skill)
    }

    fn scoped_global_names(
        &self,
        rel: &str,
        root_id: &str,
        names: &[String],
    ) -> Result<Option<Vec<String>>, ApplicationError> {
        // A successful directory listing establishes absence. Once present, a
        // broken or inaccessible skills entry must never broaden the scan.
        if !rel.is_empty() || root_id != "global" || !names.iter().any(|name| name == "skills") {
            return Ok(None);
        }
        let skills = walk::resolve(self.anchor.duplicate()?, "skills")?;
        if !skills.node.is_dir {
            return Err(denied(WalkOutcome::InvalidFileType));
        }
        self.global_skill_dirs(names).map(Some)
    }

    fn global_skill_dirs(&self, names: &[String]) -> Result<Vec<String>, ApplicationError> {
        let mut kept = Vec::new();
        for name in names {
            if name == "skills" || self.is_direct_skill_dir(name)? {
                kept.push(name.clone());
            }
        }
        Ok(kept)
    }

    fn is_direct_skill_dir(&self, name: &str) -> Result<bool, ApplicationError> {
        let entry = match walk::resolve(self.anchor.duplicate()?, name) {
            Ok(entry) => entry,
            Err(error @ ApplicationError::ContainmentDenied { .. }) => {
                eprintln!("Skipping skill library sibling {name:?}: {error}");
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        Ok(entry.node.is_dir
            && walk::list(&entry.node)?
                .iter()
                .any(|item| item == "SKILL.md"))
    }

    fn scan_children(
        &mut self,
        rel: &str,
        names: &[String],
        root_id: &str,
        skills: &mut Vec<RawSkillFile>,
        issues: &mut Vec<SkillIssueRecord>,
    ) -> Result<(bool, bool), ApplicationError> {
        let mut found_skill = false;
        let mut has_resource_dir = false;
        for name in names {
            let path = descendant_path(rel, name);
            match self.scan_entry(&path, root_id, skills, issues) {
                Ok(EntryKind::SkillTree) => found_skill = true,
                Ok(EntryKind::Directory) => has_resource_dir |= is_resource_dir(name),
                Ok(EntryKind::RegularFile) => {}
                Err(error @ ApplicationError::ContainmentDenied { .. }) => {
                    eprintln!("Skipping skill library entry {path:?}: {error}");
                }
                Err(error) => return Err(error),
            }
        }
        Ok((found_skill, has_resource_dir))
    }

    fn scan_entry(
        &mut self,
        path: &str,
        root_id: &str,
        skills: &mut Vec<RawSkillFile>,
        issues: &mut Vec<SkillIssueRecord>,
    ) -> Result<EntryKind, ApplicationError> {
        let current = walk::resolve(self.anchor.duplicate()?, path)?.node;
        if !current.is_dir {
            return Ok(EntryKind::RegularFile);
        }
        self.enter(&current)?;
        let result = self.scan(&current, path, root_id, skills, issues);
        self.ancestors.remove(&current.id);
        Ok(if result? {
            EntryKind::SkillTree
        } else {
            EntryKind::Directory
        })
    }

    fn enter(&mut self, dir: &Node) -> Result<(), ApplicationError> {
        if self.ancestors.len() > 32 {
            return Err(denied(WalkOutcome::DepthExceeded));
        }
        if !self.ancestors.insert(dir.id) {
            return Err(denied(WalkOutcome::SymlinkLoop));
        }
        Ok(())
    }

    fn skill(
        &self,
        dir: &Node,
        rel: &str,
        root_id: &str,
    ) -> Result<RawSkillFile, ApplicationError> {
        let path = descendant_path(rel, "SKILL.md");
        let read = read(self.anchor.duplicate()?, &path, SKILL_LIMIT)?;
        let mut resources = Vec::new();
        let mut scanner = Scanner {
            anchor: dir,
            ancestors: BTreeSet::from([dir.id]),
        };
        scanner.resources(dir, "", &mut resources)?;
        resources.sort_unstable_by(|left, right| left.rel_path.cmp(&right.rel_path));
        let dir_slug = dir
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| denied(WalkOutcome::InvalidFileType))?
            .to_owned();
        Ok(RawSkillFile {
            root_id: root_id.into(),
            dir_slug,
            rel_path: path,
            root_obj_id: read.root_obj_id,
            root_name: read.root_name,
            file_obj_id: read.file_obj_id,
            observations: read.observations,
            content_fingerprint: fingerprint(read.content.as_bytes(), &resources)?,
            content: read.content,
            file_sha256: format!("sha256:{}", read.sha256),
            bytes: read.total_bytes,
            resources,
        })
    }

    fn resources(
        &mut self,
        dir: &Node,
        rel: &str,
        out: &mut Vec<ResourceEntry>,
    ) -> Result<(), ApplicationError> {
        for name in walk::list(dir)? {
            let path = descendant_path(rel, &name);
            if path == "SKILL.md" {
                continue;
            }
            let current = walk::resolve(self.anchor.duplicate()?, &path)?.node;
            if current.is_dir {
                self.enter(&current)?;
                self.resources(&current, &path, out)?;
                self.ancestors.remove(&current.id);
            } else {
                out.push(resource(path, &current)?);
            }
        }
        Ok(())
    }
}

fn resource(rel_path: String, node: &Node) -> Result<ResourceEntry, ApplicationError> {
    let bytes = node.read(RESOURCE_LIMIT)?;
    let kind = match rel_path.split('/').next() {
        Some("references") => "reference",
        Some("scripts") => "script",
        Some("assets") => "asset",
        _ => "other",
    };
    Ok(ResourceEntry {
        rel_path,
        kind: kind.into(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
    })
}

fn fingerprint(bytes: &[u8], resources: &[ResourceEntry]) -> Result<String, ApplicationError> {
    let mut entries: Vec<(&str, [u8; 32])> = Vec::with_capacity(resources.len());
    for item in resources {
        let mut digest = [0_u8; 32];
        for (slot, pair) in digest
            .iter_mut()
            .zip(item.sha256.as_bytes().as_chunks::<2>().0)
        {
            let raw =
                std::str::from_utf8(pair).map_err(|_| denied(WalkOutcome::InvalidFileType))?;
            *slot =
                u8::from_str_radix(raw, 16).map_err(|_| denied(WalkOutcome::InvalidFileType))?;
        }
        entries.push((item.rel_path.as_str(), digest));
    }
    let framed = skill_issue_domain::identity::encode_skill_content_v1(bytes, &entries)
        .map_err(|_| denied(WalkOutcome::InvalidFileType))?;
    Ok(format!("sha256:{}", sha256_hex(&framed)))
}

enum EntryKind {
    SkillTree,
    RegularFile,
    Directory,
}
