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
pub const FILE_SHA: &str = "aa40e068dba7aa3a0a6e5cd99042bc6fff60159628847ccbead733a5f5dd5d28";
const A_SHA: &str = "871eeeddc06d9172a49396698617763f11dfa52035af54e50d66c98d0bdbdf7d";
const B_SHA: &str = "26e40175a51da3399b8b9aa465970007e6b4ed41a2ec4ea2e99ffa7269239063";
const CATALOG_INPUT: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x10skill-content-v1\x00\x00\x00\x00\x00\x00\x00&---\x0aname: sql-opt\x0a---\x0aOptimize SQL.\xc3\xa9\x0a\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x0freferences/a.md\x87\x1e\xee\xdd\xc0m\x91r\xa4\x93\x96i\x86\x17v?\x11\xdf\xa5 5\xafT\xe5\x0df\xc9\x8d\x0b\xdb\xdf}\x00\x00\x00\x00\x00\x00\x00\x0freferences/b.md&\xe4\x01u\xa5\x1d\xa39\x9b\x8b\x9a\xa4e\x97\x00\x07\xe6\xb4\xedA\xa2\xecN\xa2\xe9\x9f\xfari#\x90c";
const ROOT: ObjId = ObjId { dev: 1, ino: 1 };
const SKILLS_DIR: ObjId = ObjId { dev: 1, ino: 2 };
const SKILL_DIR: ObjId = ObjId { dev: 1, ino: 3 };
const REFERENCES: ObjId = ObjId { dev: 1, ino: 4 };

pub struct Files {
    pub skill_body: String,
    pub reference_a: String,
    pub reference_b: String,
    pub workspace_target: Result<Option<String>, ApplicationError>,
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
            .then(|| self.skill_file())
            .ok_or_else(|| ApplicationError::SkillNotFound(path.into()))
    }

    fn read_skill_resource_file(
        &self,
        req: &SkillResourceReadRequest,
    ) -> Result<ReadFileResult, ApplicationError> {
        let key = (req.skill_dir_id, req.resource_rel_path.as_str());
        [
            (
                (SKILL_DIR, "references/a.md"),
                ("a.md", self.reference_a.as_str(), 11),
            ),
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
        self.workspace_target.clone()
    }
    fn stat_skill_artifact(
        &self,
        root: &str,
        path: &str,
    ) -> Result<Option<ArtifactStat>, ApplicationError> {
        Ok(
            (root == "global" && path == format!("/library/{SKILL_PATH}")).then(|| ArtifactStat {
                digest: format!("sha256:{}", self.sha256_hex(self.skill_body.as_bytes())),
                file_handle: 5,
                utf8_bytes: self.skill_body.len() as u64,
                canonical_path: path.into(),
            }),
        )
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

impl Files {
    pub fn content_identity(&self, extra_references: &[&str]) -> (String, String) {
        let bytes = self.skill_body.as_bytes();
        let manifest_start = 32 + BODY.len() + 8;
        let extra: Vec<_> = extra_references
            .iter()
            .flat_map(|path| {
                [
                    (path.len() as u64).to_be_bytes().to_vec(),
                    path.as_bytes().to_vec(),
                    vec![0; 32],
                ]
            })
            .flatten()
            .collect();
        let manifest = [
            &CATALOG_INPUT[..24],
            &(bytes.len() as u64).to_be_bytes(),
            bytes,
            &((2 + extra_references.len()) as u64).to_be_bytes(),
            &CATALOG_INPUT[manifest_start..],
            &extra,
        ]
        .concat();
        (
            format!("sha256:{}", self.sha256_hex(bytes)),
            format!("sha256:{}", self.sha256_hex(&manifest)),
        )
    }

    fn skill_file(&self) -> ReadFileResult {
        let id = ObjId { dev: 1, ino: 5 };
        ReadFileResult {
            root_obj_id: ROOT,
            root_name: "library".into(),
            file_obj_id: id,
            content: self.skill_body.clone(),
            sha256: self.sha256_hex(self.skill_body.as_bytes()),
            total_bytes: self.skill_body.len() as u64,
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
