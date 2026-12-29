use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use skill_issue_application::{
    ApplicationError,
    ports::{RawSkillFile, ResourceEntry},
};
use skill_issue_domain::safety::{ObjId, WalkOutcome};

use super::{Node, RESOURCE_LIMIT, SKILL_LIMIT, denied, read, walk};
use crate::digest::{hex, sha256_hex};

struct Scanner<'a> {
    anchor: &'a Node,
    ancestors: BTreeSet<ObjId>,
}

pub(super) fn skills(root: Node, root_id: &str) -> Result<Vec<RawSkillFile>, ApplicationError> {
    let mut scanner = Scanner {
        anchor: &root,
        ancestors: BTreeSet::from([root.id]),
    };
    let mut skills = Vec::new();
    scanner.scan(&root, "", root_id, &mut skills)?;
    Ok(skills)
}

fn descendant_path(parent: &str, child: &str) -> String {
    if parent.is_empty() {
        child.to_owned()
    } else {
        format!("{parent}/{child}")
    }
}

impl Scanner<'_> {
    fn scan(
        &mut self,
        dir: &Node,
        rel: &str,
        root_id: &str,
        skills: &mut Vec<RawSkillFile>,
    ) -> Result<(), ApplicationError> {
        let names = walk::list(dir)?;
        if names.iter().any(|name| name == "SKILL.md") {
            skills.push(self.skill(dir, rel, root_id)?);
            return Ok(());
        }
        for name in names {
            let path = descendant_path(rel, &name);
            match self.scan_entry(&path, root_id, skills) {
                Ok(()) => {}
                Err(error @ ApplicationError::ContainmentDenied { .. }) => {
                    eprintln!("Skipping skill library entry {path:?}: {error}");
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn scan_entry(
        &mut self,
        path: &str,
        root_id: &str,
        skills: &mut Vec<RawSkillFile>,
    ) -> Result<(), ApplicationError> {
        let current = walk::resolve(self.anchor.duplicate()?, path)?.node;
        if !current.is_dir {
            return Ok(());
        }
        self.enter(&current)?;
        let result = self.scan(&current, path, root_id, skills);
        self.ancestors.remove(&current.id);
        result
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

fn frame(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

fn fingerprint(bytes: &[u8], resources: &[ResourceEntry]) -> Result<String, ApplicationError> {
    let mut hash = Sha256::new();
    frame(&mut hash, b"skill-content-v1");
    frame(&mut hash, bytes);
    hash.update((resources.len() as u64).to_be_bytes());
    for item in resources {
        frame(&mut hash, item.rel_path.as_bytes());
        for pair in item.sha256.as_bytes().as_chunks::<2>().0 {
            let raw =
                std::str::from_utf8(pair).map_err(|_| denied(WalkOutcome::InvalidFileType))?;
            let byte =
                u8::from_str_radix(raw, 16).map_err(|_| denied(WalkOutcome::InvalidFileType))?;
            hash.update([byte]);
        }
    }
    Ok(format!("sha256:{}", hex(&hash.finalize())))
}
