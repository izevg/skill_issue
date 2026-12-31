use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use skill_issue_application::ApplicationError;
use skill_issue_application::library::AliasesDeps;
use skill_issue_application::ports::{
    AliasOverlayStorePort, OverlayBackupRequest, OverlayReplaceRequest, OverlayRollbackResult,
    StoredOverlaySnapshot,
};
use skill_issue_domain::governance::{
    AliasOverlayEntry, AliasOverlayFile, EvidenceStatus, LiveSkillDigest, STAGE1_RULES_PREIMAGE,
    canonical_alias_set_payload, canonical_corpus_payload, canonical_entry_alias_payload,
};
use skill_issue_domain::safety::PatchOutcome;

use crate::fixtures::make_raw_skill;
use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::system_fakes::{FixedClock, MemoryFs};

pub const PATH: &str = "/central/aliases.toml";
pub const SKILL: &str = "guide";
pub const ALIAS: &str = "query planner";
pub const SKILL_DOC: &str = "---\nname: guide\ndescription: Query plan guide\nroles: [reference]\n---\n[Notes](./notes.md)\n";

// The application treats digests as opaque port outputs. Preserve distinctions between
// fixture inputs, including full plan preimages, without pulling adapters into this crate.
pub fn digest(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:016x}", hasher.finish()).repeat(4)
}

pub fn tagged(bytes: &[u8]) -> String {
    format!("sha256:{}", digest(bytes))
}

pub fn entry(namespace: &str, skill: &str) -> AliasOverlayEntry {
    AliasOverlayEntry {
        namespace: namespace.into(),
        skill_id: skill.into(),
        expected_text_digest: tagged(SKILL_DOC.as_bytes()),
        aliases: vec![ALIAS.into()],
        roles: vec!["reference".into(), "workflow".into()],
        domain: Some("data".into()),
        evidence_status: EvidenceStatus::OperatorReviewedUntested,
        approved_at_ms: 5,
        pins: Default::default(),
    }
}

pub fn overlay_file(entries: Vec<AliasOverlayEntry>) -> AliasOverlayFile {
    AliasOverlayFile {
        entries,
        ..Default::default()
    }
}

pub fn live_skill() -> LiveSkillDigest {
    LiveSkillDigest {
        scope_root_id: "global".into(),
        skill_id: SKILL.into(),
        text_digest: tagged(SKILL_DOC.as_bytes()),
    }
}

pub fn seed_compiler(fs: &MemoryFs) {
    let payloads = [
        canonical_alias_set_payload(&BTreeMap::new()),
        STAGE1_RULES_PREIMAGE.to_vec(),
        canonical_corpus_payload(&[live_skill()]),
        canonical_corpus_payload(&[]),
        canonical_entry_alias_payload(&[ALIAS.into()]),
    ];
    for payload in payloads {
        let hex = digest(&payload);
        fs.set_digest(payload, hex);
    }
}

pub fn fixture_fs() -> MemoryFs {
    let fs = MemoryFs::default();
    let mut guide = make_raw_skill(SKILL, SKILL_DOC, 10);
    guide.file_sha256 = tagged(SKILL_DOC.as_bytes());
    fs.scanned.borrow_mut().push(guide);
    seed_compiler(&fs);
    fs
}

pub fn render(file: &AliasOverlayFile) -> String {
    let mut out = format!("schema_version = {}\n", file.schema_version);
    for entry in &file.entries {
        out.push_str(&format!(
            "\n[[entries]]\nnamespace = {:?}\nskill_id = {:?}\napproved_at_ms = {}\n",
            entry.namespace, entry.skill_id, entry.approved_at_ms
        ));
    }
    out
}

pub fn snapshot(file: AliasOverlayFile) -> StoredOverlaySnapshot {
    let raw_content = render(&file);
    StoredOverlaySnapshot {
        exists: true,
        sha256: digest(raw_content.as_bytes()),
        raw_content,
        parsed: file,
    }
}

pub struct OverlayPort {
    pub image: StoredOverlaySnapshot,
    pub restore_to: BTreeMap<String, StoredOverlaySnapshot>,
    restored_image: RefCell<Option<StoredOverlaySnapshot>>,
    pub patch: PatchOutcome,
    pub imports: BTreeMap<String, AliasOverlayFile>,
    pub rollback: BTreeMap<(Option<String>, bool), OverlayRollbackResult>,
    pub backups: RefCell<Vec<OverlayBackupRequest>>,
    pub replacements: RefCell<Vec<OverlayReplaceRequest>>,
    pub rollback_calls: RefCell<Vec<(Option<String>, bool)>>,
}

impl OverlayPort {
    pub fn new(file: AliasOverlayFile) -> Self {
        Self {
            image: snapshot(file),
            restore_to: BTreeMap::new(),
            restored_image: RefCell::default(),
            patch: PatchOutcome::Applied,
            imports: BTreeMap::new(),
            rollback: BTreeMap::new(),
            backups: RefCell::default(),
            replacements: RefCell::default(),
            rollback_calls: RefCell::default(),
        }
    }
}

impl AliasOverlayStorePort for OverlayPort {
    fn overlay_path(&self) -> &str {
        PATH
    }
    fn read_overlay(&self) -> Result<StoredOverlaySnapshot, ApplicationError> {
        Ok(self
            .restored_image
            .borrow()
            .clone()
            .unwrap_or_else(|| self.image.clone()))
    }
    fn parse_untrusted_overlay(&self, raw: &str) -> Result<AliasOverlayFile, ApplicationError> {
        self.imports
            .get(raw)
            .cloned()
            .ok_or_else(|| ApplicationError::InvalidArgs("unknown fixture import".into()))
    }
    fn render_overlay(&self, file: &AliasOverlayFile) -> Result<String, ApplicationError> {
        Ok(render(file))
    }
    fn sha256_hex(&self, bytes: &[u8]) -> String {
        digest(bytes)
    }
    fn create_backup(&self, req: &OverlayBackupRequest) -> Result<String, ApplicationError> {
        self.backups.borrow_mut().push(req.clone());
        Ok("recovery".into())
    }
    fn apply_replacement(
        &self,
        req: &OverlayReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError> {
        self.replacements.borrow_mut().push(req.clone());
        Ok(self.patch)
    }
    fn rollback(
        &self,
        backup_id: Option<&str>,
        confirm: bool,
    ) -> Result<Option<OverlayRollbackResult>, ApplicationError> {
        let key = (backup_id.map(str::to_owned), confirm);
        self.rollback_calls.borrow_mut().push(key.clone());
        let result = self.rollback.get(&key);
        let post_image = result
            .filter(|outcome| outcome.applied)
            .and_then(|outcome| self.restore_to.get(&outcome.backup_id))
            .cloned()
            .or_else(|| self.restored_image.borrow().clone());
        *self.restored_image.borrow_mut() = post_image;
        Ok(result.cloned())
    }
}

pub fn deps<'a>(
    overlay: &'a OverlayPort,
    fs: &'a MemoryFs,
    store: &'a MemoryStore,
    clock: &'a FixedClock,
    enabled: bool,
) -> AliasesDeps<'a> {
    AliasesDeps {
        overlay,
        fs,
        store,
        clock,
        overlay_enabled: enabled,
    }
}
