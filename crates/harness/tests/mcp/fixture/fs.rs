use std::hash::{DefaultHasher, Hash, Hasher};

use skill_issue_application::{
    ApplicationError,
    ports::{
        ArtifactStat, BackupCreateRequest, GuardedReplaceRequest, LibraryFsPort, RawSkillFile,
        ReadFileResult, ResourceEntry, ScopedSkillRoot, SkillResourceReadRequest,
    },
};
use skill_issue_domain::safety::{
    GuardedTargetSnapshot, ObjId, PatchOutcome, PinnedFileIdentity, ReplacementCapability,
    WalkEntry, WalkStepObservation,
};

use super::{A, B, BODY, CATALOG, SKILL, unused_port};

pub const SKILL_PATH: &str = "skills/sql-opt/SKILL.md";
pub const FILE_SHA: &str = "92696dc9e811e68faf040bec181d554d2f7f426b487ce1d878c20bec9b5678a9";
const A_SHA: &str = "871eeeddc06d9172a49396698617763f11dfa52035af54e50d66c98d0bdbdf7d";
const B_SHA: &str = "26e40175a51da3399b8b9aa465970007e6b4ed41a2ec4ea2e99ffa7269239063";
const CATALOG_INPUT: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x10skill-content-v1\x00\x00\x00\x00\x00\x00\x00\x24---\nname: sql-opt\n---\nOptimize SQL.\n\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x0freferences/a.md\x87\x1e\xee\xdd\xc0\x6d\x91\x72\xa4\x93\x96\x69\x86\x17\x76\x3f\x11\xdf\xa5\x20\x35\xaf\x54\xe5\x0d\x66\xc9\x8d\x0b\xdb\xdf\x7d\x00\x00\x00\x00\x00\x00\x00\x0freferences/b.md\x26\xe4\x01\x75\xa5\x1d\xa3\x39\x9b\x8b\x9a\xa4\x65\x97\x00\x07\xe6\xb4\xed\x41\xa2\xec\x4e\xa2\xe9\x9f\xfa\x72\x69\x23\x90\x63";
const ROOT: ObjId = ObjId { dev: 1, ino: 1 };
const SKILLS_DIR: ObjId = ObjId { dev: 1, ino: 2 };
const SKILL_DIR: ObjId = ObjId { dev: 1, ino: 3 };
const REFERENCES: ObjId = ObjId { dev: 1, ino: 4 };

pub struct Files {
    pub reference_b: String,
}

impl LibraryFsPort for Files {
    fn scan_root(&self, _root: &ScopedSkillRoot) -> Result<Vec<RawSkillFile>, ApplicationError> {
        Err(unused_port())
    }

    fn read_contained_file(
        &self,
        root: &ScopedSkillRoot,
        path: &str,
    ) -> Result<ReadFileResult, ApplicationError> {
        [("global", SKILL_PATH)]
            .contains(&(root.scope_root_id.as_str(), path))
            .then(skill_file)
            .ok_or_else(|| ApplicationError::SkillNotFound(path.into()))
    }

    fn read_skill_resource_file(
        &self,
        req: &SkillResourceReadRequest,
    ) -> Result<ReadFileResult, ApplicationError> {
        let key = (req.skill_dir_id, req.resource_rel_path.as_str());
        [
            ((SKILL_DIR, "references/a.md"), ("a.md", A, 11)),
            (
                (SKILL_DIR, "references/b.md"),
                ("b.md", self.reference_b.as_str(), 12),
            ),
        ]
        .into_iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, (leaf, body, ino))| resource_file(leaf, body, ino))
        .ok_or_else(|| ApplicationError::ResourceNotFound(req.resource_rel_path.clone()))
    }

    fn sha256_hex(&self, bytes: &[u8]) -> String {
        [
            (BODY.as_bytes(), FILE_SHA),
            (A.as_bytes(), A_SHA),
            (B.as_bytes(), B_SHA),
            (CATALOG_INPUT, &CATALOG[7..]),
        ]
        .into_iter()
        .find(|(input, _)| *input == bytes)
        .map_or_else(
            || synthetic_selector_hash(bytes),
            |(_, digest)| digest.to_string(),
        )
    }

    fn probe_target(
        &self,
        _root: &str,
        _skill: &str,
        _path: &str,
    ) -> Result<(GuardedTargetSnapshot, ReplacementCapability), ApplicationError> {
        Err(unused_port())
    }

    fn create_durable_backup(
        &self,
        _req: &BackupCreateRequest,
    ) -> Result<String, ApplicationError> {
        Err(unused_port())
    }
    fn apply_guarded_replacement(
        &self,
        _req: &GuardedReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError> {
        Err(unused_port())
    }
    fn resolve_workspace_operand(
        &self,
        _root: &str,
        _operand: &str,
    ) -> Result<Option<String>, ApplicationError> {
        Err(unused_port())
    }
    fn stat_skill_artifact(
        &self,
        _root: &str,
        _path: &str,
    ) -> Result<Option<ArtifactStat>, ApplicationError> {
        Err(unused_port())
    }
}

fn synthetic_selector_hash(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:064x}", hasher.finish())
}

pub fn resources() -> Vec<ResourceEntry> {
    [("references/a.md", A, A_SHA), ("references/b.md", B, B_SHA)]
        .into_iter()
        .map(|(rel_path, content, sha256)| ResourceEntry {
            rel_path: rel_path.into(),
            kind: "reference".into(),
            bytes: content.len() as u64,
            sha256: sha256.into(),
        })
        .collect()
}

fn directory(parent_id: ObjId, component: &str, dir_id: ObjId) -> WalkStepObservation {
    WalkStepObservation {
        parent_id,
        component: component.into(),
        entry: WalkEntry::DirEntry { dir_id },
    }
}

fn file(parent_id: ObjId, root_id: ObjId, id: ObjId, path: &[&str]) -> WalkStepObservation {
    WalkStepObservation {
        parent_id,
        component: path.last().copied().unwrap_or_default().into(),
        entry: WalkEntry::ResolvedFile {
            identity: PinnedFileIdentity {
                root_id,
                file_handle: id,
                display_path: path.iter().map(|part| (*part).into()).collect(),
            },
        },
    }
}

fn skill_file() -> ReadFileResult {
    let id = ObjId { dev: 1, ino: 5 };
    ReadFileResult {
        root_obj_id: ROOT,
        root_name: "library".into(),
        file_obj_id: id,
        content: BODY.into(),
        sha256: FILE_SHA.into(),
        total_bytes: BODY.len() as u64,
        observations: vec![
            directory(ROOT, "skills", SKILLS_DIR),
            directory(SKILLS_DIR, SKILL, SKILL_DIR),
            file(
                SKILL_DIR,
                ROOT,
                id,
                &["library", "skills", SKILL, "SKILL.md"],
            ),
        ],
    }
}

fn resource_file(leaf: &str, content: &str, ino: u64) -> ReadFileResult {
    let id = ObjId { dev: 1, ino };
    ReadFileResult {
        root_obj_id: SKILL_DIR,
        root_name: SKILL.into(),
        file_obj_id: id,
        content: content.into(),
        sha256: String::new(),
        total_bytes: content.len() as u64,
        observations: vec![
            directory(SKILL_DIR, "references", REFERENCES),
            file(REFERENCES, SKILL_DIR, id, &[SKILL, "references", leaf]),
        ],
    }
}
