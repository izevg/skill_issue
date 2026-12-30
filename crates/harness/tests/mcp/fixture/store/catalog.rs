//! Declarative catalog snapshots for each retrieval route and revision.
use super::{
    ApplicationError, IndexedSkillRecord, LexicalCandidateHit, PROJECT, RetrievalSkill, Store,
};
use skill_issue_domain::retrieval::LexicalEvidence;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mode {
    Semantic,
    Pull,
    Session,
    Payload,
}

pub(super) type CatalogRoutes = BTreeMap<(String, u64, Mode), Vec<IndexedSkillRecord>>;

impl Store {
    pub(super) fn refresh_routes(&mut self) {
        self.routes = [Mode::Semantic, Mode::Pull, Mode::Session, Mode::Payload]
            .map(|mode| {
                (
                    (PROJECT.to_owned(), 2, mode),
                    self.records.values().cloned().collect(),
                )
            })
            .into();
    }

    pub(super) fn route(
        &self,
        project: &str,
        rev: u64,
        mode: Mode,
    ) -> Result<&[IndexedSkillRecord], ApplicationError> {
        self.routes
            .get(&(project.to_owned(), rev, mode))
            .map(Vec::as_slice)
            .ok_or_else(|| {
                ApplicationError::SessionBindingConflict("Catalog revision changed".into())
            })
    }

    pub(super) fn projection(
        &self,
        project: &str,
        rev: u64,
        mode: Mode,
    ) -> Result<Vec<RetrievalSkill>, ApplicationError> {
        Ok(self
            .route(project, rev, mode)?
            .iter()
            .map(RetrievalSkill::from)
            .collect())
    }

    pub(super) fn evidence(
        &self,
        project: &str,
        query: &str,
        rev: u64,
        mode: Mode,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        Ok(self
            .projection(project, rev, mode)?
            .into_iter()
            .filter(|row| row.key.skill_id == query)
            .map(|record| LexicalCandidateHit {
                record,
                evidence: LexicalEvidence {
                    bm25: -3.0,
                    project_scope_match: true,
                    ..LexicalEvidence::default()
                },
            })
            .collect())
    }
}
