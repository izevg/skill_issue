use std::{collections::BTreeMap, path::PathBuf};

use skill_issue_application::{
    ApplicationError,
    ports::{CatalogPublishRequest, IndexedSkillRecord, LibraryFsPort, ScopedSkillRoot},
};
use skill_issue_domain::safety::MAX_INDEXED_BODY_BYTES;

use crate::library_fs::ContainedLibraryFs;

pub(in crate::sqlite_store) struct SearchText {
    pub canonical_dir: String,
    pub body: String,
    pub headings: Vec<String>,
}

pub(in crate::sqlite_store) fn prepare(
    req: &CatalogPublishRequest,
) -> Result<Vec<SearchText>, ApplicationError> {
    if req.records.is_empty() {
        return Ok(Vec::new());
    }
    let roots = req
        .roots
        .iter()
        .map(|root| (&root.scope_root_id, root))
        .collect::<BTreeMap<_, _>>();
    // This scanner is used only for reads. No backup or replacement can occur in publication.
    let fs = ContainedLibraryFs::new(req.roots.iter().cloned(), PathBuf::new())?;
    req.records
        .iter()
        .map(|row| {
            let root = roots.get(&row.key.scope_root_id).ok_or_else(|| {
                ApplicationError::InvalidArgs("Catalog row refers to an unregistered root".into())
            })?;
            project(&fs, root, row)
        })
        .collect()
}

fn project(
    fs: &ContainedLibraryFs,
    root: &ScopedSkillRoot,
    row: &IndexedSkillRecord,
) -> Result<SearchText, ApplicationError> {
    let staged = fs.read_contained_file(root, &row.rel_path)?;
    if format!("sha256:{}", staged.sha256) != row.digest
        || staged.total_bytes != row.bytes
        || root.priority != row.scope_priority
    {
        return Err(ApplicationError::FingerprintMismatch(
            row.key.skill_id.clone(),
        ));
    }
    let canonical = dunce::canonicalize(&root.root_path)
        .map_err(|error| ApplicationError::IoError(error.to_string()))?
        .join(row.rel_path.rsplit_once('/').map_or("", |(dir, _)| dir));
    let body = markdown_body(&staged.content);
    let body = &body[..body.floor_char_boundary(MAX_INDEXED_BODY_BYTES)];
    let headings = body
        .lines()
        .filter_map(heading)
        .map(str::to_owned)
        .collect();
    Ok(SearchText {
        canonical_dir: canonical.display().to_string(),
        body: body.into(),
        headings,
    })
}

fn markdown_body(text: &str) -> &str {
    let mut lines = text.split_inclusive('\n');
    if lines
        .next()
        .is_none_or(|line| line.trim_end_matches(['\r', '\n']) != "---")
    {
        return text;
    }
    let mut offset = text.find('\n').map_or(text.len(), |at| at + 1);
    for line in lines {
        offset += line.len();
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return &text[offset..];
        }
    }
    text
}

fn heading(line: &str) -> Option<&str> {
    let (mark, text) = line.trim_start().split_once(' ')?;
    (!mark.is_empty() && mark.len() <= 6 && mark.bytes().all(|ch| ch == b'#'))
        .then_some(text.trim())
}
