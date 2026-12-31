//! Phase 2 integration tests: protected literals, EN/RU morphology, Aho-Corasick concepts,
//! SQLite v6 -> v7 migration, and real production-adapter paired holdout ablation benchmark.

mod benchmark;
mod eval;
mod lexical;
mod migration;
mod regression;

use std::path::Path;
use std::sync::Arc;

use skill_issue_adapters::{library_fs::ContainedLibraryFs, sqlite_store::SqliteStore};
use skill_issue_application::{
    library::{IndexDeps, index_library},
    ports::{ClockPort, RootKind, ScopedSkillRoot},
};

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) struct FixedClock(u64);

impl ClockPort for FixedClock {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

pub(crate) fn open_temp_store() -> TestResult<(tempfile::TempDir, SqliteStore, Arc<FixedClock>)> {
    let dir = tempfile::tempdir()?;
    let clock = Arc::new(FixedClock(1_700_000_000_000));
    let store = SqliteStore::open_with_clock(dir.path().join("state.db"), clock.clone())?;
    Ok((dir, store, clock))
}

pub(crate) fn root_descriptor(
    dir: &Path,
    kind: RootKind,
    id: &str,
    priority: u16,
    project: Option<&str>,
) -> TestResult<ScopedSkillRoot> {
    std::fs::create_dir_all(dir)?;
    Ok(ScopedSkillRoot {
        scope_root_id: id.into(),
        scope_kind: kind,
        project_key: project.map(str::to_owned),
        priority,
        root_path: dir.to_str().ok_or("non-UTF-8 path")?.into(),
        portable_namespace: (kind == RootKind::Global).then(|| "global".into()),
    })
}

pub(crate) fn write_skill_md(
    root: &Path,
    id: &str,
    name: &str,
    desc: &str,
    keywords: &[&str],
    body: &str,
) -> TestResult {
    let skill_dir = root.join(id);
    std::fs::create_dir_all(&skill_dir)?;
    let kw_items: Vec<String> = keywords
        .iter()
        .map(|k| serde_json::to_string(k).unwrap_or_default())
        .collect();
    let name_q = serde_json::to_string(name)?;
    let desc_q = serde_json::to_string(desc)?;
    let doc = format!(
        "---\nname: {name_q}\ndescription: {desc_q}\nkeywords: [{}]\n---\n{body}\n",
        kw_items.join(", ")
    );
    std::fs::write(skill_dir.join("SKILL.md"), doc)?;
    Ok(())
}

pub(crate) fn publish_roots(
    store: &SqliteStore,
    base: &Path,
    roots: &[ScopedSkillRoot],
) -> TestResult<u64> {
    let fs = ContainedLibraryFs::new(roots.iter().cloned(), base.join("backups"))?
        .with_cache_dir(base.join("cache"))?;
    let summary = index_library(&IndexDeps { store, fs: &fs }, roots)?;
    Ok(summary.catalog_revision)
}
