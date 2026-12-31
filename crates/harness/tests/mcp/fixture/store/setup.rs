use skill_issue_application::ports::{IndexedSkillRecord, ResourceEntry};
use skill_issue_domain::session::SkillKey;

use super::Store;
use crate::fixture::{BODY, CATALOG, SKILL, fs};

impl Store {
    pub fn with_catalog_names(&mut self, catalog: &[(&str, &str)]) {
        self.records = catalog
            .iter()
            .map(|&(id, display)| {
                let mut record = record();
                record.key.skill_id = id.into();
                record.name = display.into();
                (id.into(), record)
            })
            .collect();
        self.refresh_routes();
    }

    pub fn replace_content(&mut self, bytes: u64, digest: &str, fingerprint: &str) {
        self.records.values_mut().for_each(|record| {
            record.bytes = bytes;
            record.digest = digest.into();
            record.key.version_hash = fingerprint.into();
        });
        self.refresh_routes();
    }

    pub fn add_resources(&mut self, paths: &[&str]) {
        self.records.values_mut().for_each(|record| {
            record
                .resources
                .extend(paths.iter().map(|path| ResourceEntry {
                    rel_path: (*path).into(),
                    kind: "reference".into(),
                    bytes: 0,
                    sha256: "0".repeat(64),
                }));
            record.resource_count = record.resources.len();
        });
        self.refresh_routes();
    }
}

pub(super) fn record() -> IndexedSkillRecord {
    IndexedSkillRecord {
        key: SkillKey::new("global", SKILL, CATALOG),
        rel_path: fs::SKILL_PATH.into(),
        scope_priority: 10,
        name: "SQL optimization".into(),
        description: "Optimize SQL".into(),
        version: "1.0.0".into(),
        keywords: vec!["sql".into()],
        tags: vec![],
        requires: vec![],
        conflicts_with: vec![],
        workflow_only: false,
        pinned: false,
        muted: false,
        digest: format!("sha256:{}", fs::FILE_SHA),
        bytes: BODY.len() as u64,
        available: true,
        recommendable: true,
        token_estimate: 9,
        resource_count: 2,
        resources: fs::resources(),
        governance: Default::default(),
    }
}
