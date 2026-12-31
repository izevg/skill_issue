#[path = "catalog/lexical.rs"]
mod lexical;
#[path = "catalog/precedence.rs"]
mod precedence;
#[path = "catalog/publication.rs"]
mod publication;
#[path = "catalog/shortlist.rs"]
mod shortlist;

use std::{collections::BTreeMap, path::Path};

use rusqlite::Connection;
use skill_issue_application::{
    ApplicationError,
    ports::{CatalogPublishRequest, RootKind, ScopedSkillRoot, SkillIssueRecord, StateStorePort},
};
use skill_issue_domain::{
    safety::{SkillIssueCode, SkillIssueSeverity},
    session::ActiveCatalog,
};

use super::{TestResult, database, index, scoped_root};

const STORAGE_DOC: &str = include_str!("../../../../../docs/arch/storage-and-cache.md");

#[test]
fn catalog_collision_persists_a_distinct_error_and_retains_the_first_path() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    let root_path = std::path::Path::new(&root.root_path);
    let skill = "---\nid: public-format\nname: Format\ndescription: Format tables\nkeywords: [format]\n---\n";
    std::fs::create_dir(root_path.join("a-custom"))?;
    std::fs::write(root_path.join("a-custom/SKILL.md"), skill)?;
    std::fs::create_dir(root_path.join("z-custom"))?;
    std::fs::write(root_path.join("z-custom/SKILL.md"), skill)?;

    // Act
    index(&store, dir.path(), &[root])?;
    let winner = store
        .load_skill_record("/project", "public-format")?
        .ok_or("Missing winner")?;
    let issues = store.list_skill_issues(Some("global"))?;
    let row: (String, String) = Connection::open(store.path())?.query_row(
        "SELECT code, severity FROM skill_issues WHERE skill_id = 'public-format'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    // Assert
    assert_eq!(winner.rel_path, "a-custom/SKILL.md");
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].path, "z-custom/SKILL.md");
    assert_eq!(issues[0].code, SkillIssueCode::DuplicateSkillId);
    assert_eq!(issues[0].severity, SkillIssueSeverity::Error);
    assert_eq!(row, ("DUPLICATE_SKILL_ID".into(), "error".into()));
    Ok(())
}

#[test]
fn sqlite_stores_and_reads_each_canonical_diagnostic_code() -> TestResult {
    // Arrange
    use SkillIssueCode::*;
    let (dir, store, _clock) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    let codes = [
        (DescriptionTooLong, "DESCRIPTION_TOO_LONG"),
        (DuplicateKey, "DUPLICATE_KEY"),
        (DuplicateSkillId, "DUPLICATE_SKILL_ID"),
        (InvalidFrontmatter, "INVALID_FRONTMATTER"),
        (InvalidSkillId, "INVALID_SKILL_ID"),
        (MissingDescription, "MISSING_DESCRIPTION"),
        (MissingKeywords, "MISSING_KEYWORDS"),
        (MissingName, "MISSING_NAME"),
        (MissingSkillMd, "MISSING_SKILL_MD"),
        (MixedLineEndings, "MIXED_LINE_ENDINGS"),
        (OversizedBody, "OVERSIZED_BODY"),
        (ResourceMissingRef, "RESOURCE_MISSING_REF"),
    ];
    let issues = codes.map(|(code, wire)| SkillIssueRecord {
        scope_root_id: root.scope_root_id.clone(),
        path: format!("{wire}/SKILL.md"),
        skill_id: None,
        severity: SkillIssueSeverity::Error,
        code,
        message: "Test diagnostic".into(),
        pre_image_sha256: "a".repeat(64),
    });
    let request = CatalogPublishRequest {
        expected_revision: 0,
        records: Vec::new(),
        roots: vec![root],
        catalog: ActiveCatalog {
            revision: 1,
            entries: BTreeMap::new(),
        },
        issues_by_root: vec![("global".into(), issues.to_vec())],
        alias_set_digest: String::new(),
        overlay: None,
    };

    // Act
    store.publish_catalog_atomic(&request)?;
    let round_trip = store.list_skill_issues(Some("global"))?;
    let db = Connection::open(store.path())?;
    let wire_codes = db
        .prepare("SELECT code FROM skill_issues ORDER BY path")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;

    // Assert
    assert_eq!(round_trip, issues);
    assert_eq!(wire_codes, codes.map(|(_, wire)| wire));
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct CanonicalSchema {
    tables: BTreeMap<String, Vec<String>>,
    virtual_tables: BTreeMap<String, String>,
    indexes: BTreeMap<String, String>,
    triggers: BTreeMap<String, String>,
}

fn collapse_ws(raw: &str) -> String {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    joined
        .replace(" ( ", "(")
        .replace("( ", "(")
        .replace(" )", ")")
        .replace(" ,", ",")
}

fn split_top_level_clauses(body: &str) -> Vec<String> {
    let mut clauses = Vec::new();
    let mut start = 0_usize;
    let mut depth = 0_i32;
    let mut in_quote = false;
    for (idx, ch) in body.char_indices() {
        if ch == '\'' {
            in_quote = !in_quote;
        } else if !in_quote {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    clauses.push(collapse_ws(&body[start..idx]));
                    start = idx + 1;
                }
                _ => {}
            }
        }
    }
    let tail = collapse_ws(&body[start..]);
    if !tail.is_empty() {
        clauses.push(tail);
    }
    clauses.sort();
    clauses
}

fn canonicalize_table_ddl(sql: &str) -> TestResult<Vec<String>> {
    let open = sql.find('(').ok_or("Missing '(' in CREATE TABLE")?;
    let close = sql.rfind(')').ok_or("Missing ')' in CREATE TABLE")?;
    Ok(split_top_level_clauses(&sql[open + 1..close]))
}

pub(super) fn inspect_canonical_schema(db: &Connection) -> TestResult<CanonicalSchema> {
    let entries: Vec<(String, String, String)> = db
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE sql IS NOT NULL
               AND name NOT GLOB 'sqlite_*'
               AND (name NOT GLOB 'skills_fts_*' OR sql LIKE 'CREATE VIRTUAL TABLE %')
             ORDER BY type, name",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut schema = CanonicalSchema {
        tables: BTreeMap::new(),
        virtual_tables: BTreeMap::new(),
        indexes: BTreeMap::new(),
        triggers: BTreeMap::new(),
    };
    for (kind, name, sql) in entries {
        let normalized = collapse_ws(&sql);
        match kind.as_str() {
            "table" if normalized.starts_with("CREATE VIRTUAL TABLE ") => {
                schema.virtual_tables.insert(name, normalized);
            }
            "table" => {
                schema.tables.insert(name, canonicalize_table_ddl(&sql)?);
            }
            "index" => {
                schema.indexes.insert(name, normalized);
            }
            "trigger" => {
                schema.triggers.insert(name, normalized);
            }
            _ => {}
        }
    }
    Ok(schema)
}

fn extract_doc_ddl() -> TestResult<String> {
    let section = STORAGE_DOC
        .split("## Relational & FTS5 Schema")
        .nth(1)
        .ok_or("Missing schema section in storage-and-cache.md")?;
    let start = section
        .find("```sql\n")
        .ok_or("Missing SQL code block in storage-and-cache.md")?
        + "```sql\n".len();
    let body = &section[start..];
    let end = body
        .find("\n```")
        .ok_or("Unterminated SQL code block in storage-and-cache.md")?;
    Ok(body[..end].to_owned())
}

#[test]
fn revision_guard_reports_a_session_binding_conflict() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[root])?;
    // Act
    let stale = store.list_eligible_skills_at_revision("/project", 0);
    // Assert
    assert_eq!(
        stale,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    Ok(())
}

#[test]
fn clean_v5_and_documented_ddl_match_canonically_including_predicates_and_triggers() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let clean_db = Connection::open(store.path())?;
    let doc_conn = Connection::open_in_memory()?;
    doc_conn.execute_batch(&extract_doc_ddl()?)?;
    // Act
    let clean = inspect_canonical_schema(&clean_db)?;
    let doc = inspect_canonical_schema(&doc_conn)?;
    let version: u64 = clean_db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    // Assert
    assert_eq!(version, 8);
    assert_eq!(doc, clean);
    assert!(clean.indexes["idx_one_prompt_owner"].contains("WHERE scorer_owner IS NOT NULL"));
    assert!(!clean.tables.contains_key("touch_history"));
    assert!(clean.tables.contains_key("endpoint_clocks"));
    assert!(clean.virtual_tables.contains_key("skills_fts"));
    assert_eq!(
        clean.virtual_tables["skills_fts_vocab"],
        "CREATE VIRTUAL TABLE skills_fts_vocab USING fts5vocab(skills_fts, instance)"
    );
    Ok(())
}

#[test]
fn punctuation_and_operator_words_are_safe_fts_inputs() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[root])?;
    let queries = [
        "spreadsheet -archive",
        "spreadsheet:format",
        "\"spreadsheet",
        "spreadsheet***",
        "spreadsheet OR NOT",
    ];
    // Act
    let hits = queries.map(|query| store.query_lexical_candidates("/project", query));
    // Assert
    assert!(hits.into_iter().all(|hit| {
        hit.is_ok_and(|rows| rows.len() == 1 && rows[0].record.key.skill_id == "format")
    }));
    Ok(())
}

pub(super) fn retrieval_root(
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
        root_path: dir.to_str().ok_or("Non-UTF-8 fixture path")?.into(),
        portable_namespace: (kind == RootKind::Global).then(|| "global".into()),
    })
}

pub(super) fn write_named_skill(dir: &Path, id: &str, desc: &str, body: &str) -> TestResult {
    write_custom_skill(dir, id, id, desc, "database", body)
}

pub(super) fn write_custom_skill(
    dir: &Path,
    id: &str,
    name: &str,
    desc: &str,
    keywords: &str,
    body: &str,
) -> TestResult {
    let skill_dir = dir.join(id);
    std::fs::create_dir_all(&skill_dir)?;
    let kw_line = if keywords.is_empty() {
        "keywords: []".to_string()
    } else {
        format!("keywords: [{keywords}]")
    };
    let text = format!("---\nname: '{name}'\ndescription: '{desc}'\n{kw_line}\n---\n{body}\n");
    std::fs::write(skill_dir.join("SKILL.md"), text)?;
    Ok(())
}
