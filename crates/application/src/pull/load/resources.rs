//! Handle-anchored resource reads and continuation fingerprints.

use skill_issue_domain::safety::{ObjId, WalkEntry, walk_observations};

use super::sections::{find_heading, normalize_heading};
use super::{
    DEFAULT_RESOURCE_MAX_BYTES, LoadDeps, encode_field, load_record, map_walk_outcome,
    read_catalog_file, verify_catalog_bytes,
};
use crate::ApplicationError;
use crate::ports::{ReadFileResult, ScopedSkillRoot, SkillResourceReadRequest};

/// Request to read a contained relative resource file inside a single skill directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResourceRequest {
    /// Owning skill identifier.
    pub skill_id: String,
    /// Canonical project root.
    pub project_root: String,
    /// Root handle containing the skill directory.
    pub root: ScopedSkillRoot,
    /// Relative path strictly inside the selected skill directory.
    pub rel_path: String,
    /// Optional Markdown heading. An empty path searches the indexed references.
    pub section: Option<String>,
    /// Resource continuation fingerprint returned from the initial window.
    pub expected_fingerprint: Option<String>,
    /// Starting UTF-8 byte offset (`0` default).
    pub offset_bytes: usize,
    /// Optional maximum UTF-8 bytes returned (capped at `131072`).
    pub max_bytes: Option<usize>,
}

/// Output returned by `read_skill_resource` (strictly non-delivering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResourceOutput {
    /// Owning skill identifier.
    pub skill_id: String,
    /// Contained relative path inside the skill directory.
    pub rel_path: String,
    /// Sliced UTF-8 content window.
    pub content: String,
    /// Resource SHA-256 digest.
    pub sha256: String,
    /// Scoped catalog fingerprint bound to this resource read.
    pub catalog_fingerprint: String,
    /// Fingerprint binding the catalog, path selector and exact resource bytes.
    pub resource_fingerprint: String,
    /// Total file length in bytes.
    pub total_bytes: u64,
    /// Byte offset where this window started.
    pub offset_bytes: usize,
    /// Next UTF-8 scalar offset, or `None` at EOF.
    pub next_offset: Option<usize>,
    /// True when the returned window omits bytes before or after it.
    pub truncated: bool,
}

fn skill_dir_from_rel(rel_path: &str) -> &str {
    match rel_path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

fn slice_utf8_window(
    content: &str,
    offset: usize,
    max_bytes: usize,
) -> Result<(String, Option<usize>, bool), ApplicationError> {
    if offset > content.len() || !content.is_char_boundary(offset) {
        return Err(ApplicationError::InvalidArgs(
            "offset_bytes must lie on a UTF-8 scalar boundary within file bounds".into(),
        ));
    }
    let cap = max_bytes.clamp(1, DEFAULT_RESOURCE_MAX_BYTES);
    let mut end = offset.saturating_add(cap).min(content.len());
    while end > offset && !content.is_char_boundary(end) {
        end -= 1;
    }
    let next_offset = (end < content.len()).then_some(end);
    let truncated = offset > 0 || end < content.len();
    Ok((content[offset..end].to_string(), next_offset, truncated))
}

fn validate_resource_rel_path(rel_path: &str) -> Result<(), ApplicationError> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.contains(['\\', '\0'])
        || rel_path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            detail: format!("resource path escapes skill directory: {rel_path}"),
        });
    }
    Ok(())
}

struct ResourceAnchor {
    record: crate::ports::IndexedSkillRecord,
    root: ScopedSkillRoot,
    directory: ObjId,
}

fn resolve_anchor(
    deps: &LoadDeps<'_>,
    req: &ReadResourceRequest,
) -> Result<ResourceAnchor, ApplicationError> {
    let (record, root) = load_record(deps, &req.project_root, &req.skill_id, &req.root)?;
    let (skill, identity) = read_catalog_file(deps.fs, &root, &record)?;
    verify_catalog_bytes(deps.fs, &skill, &record)?;
    let skill_dir_id = skill
        .observations
        .iter()
        .find_map(|step| match &step.entry {
            WalkEntry::ResolvedFile { identity: found } if *found == identity => {
                Some(step.parent_id)
            }
            _ => None,
        })
        .ok_or_else(|| ApplicationError::FingerprintMismatch(req.skill_id.clone()))?;
    Ok(ResourceAnchor {
        record,
        root,
        directory: skill_dir_id,
    })
}

fn read_verified_resource(
    deps: &LoadDeps<'_>,
    anchor: &ResourceAnchor,
    path: &str,
) -> Result<ReadFileResult, ApplicationError> {
    validate_resource_rel_path(path)?;
    let read = deps
        .fs
        .read_skill_resource_file(&SkillResourceReadRequest {
            root: anchor.root.clone(),
            skill_dir_rel_path: skill_dir_from_rel(&anchor.record.rel_path).to_string(),
            skill_dir_id: anchor.directory,
            resource_rel_path: path.to_string(),
        })?;
    verify_resource_walk(&read, anchor.directory, path)?;
    Ok(read)
}

fn verify_resource_walk(
    read: &ReadFileResult,
    directory: ObjId,
    selector: &str,
) -> Result<(), ApplicationError> {
    if read.root_obj_id != directory {
        return Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            detail: "resource walk used a different skill directory".into(),
        });
    }
    let identity = map_walk_outcome(
        walk_observations(directory, &read.root_name, selector, &read.observations),
        selector,
    )?;
    if identity.file_handle != read.file_obj_id {
        return Err(ApplicationError::FingerprintMismatch(selector.into()));
    }
    Ok(())
}

fn section_paths<'a>(anchor: &'a ResourceAnchor, path: &'a str) -> Vec<&'a str> {
    let mut paths: Vec<_> = if path.is_empty() {
        anchor
            .record
            .resources
            .iter()
            .filter_map(|entry| {
                let reference = entry.rel_path.strip_prefix("references/")?;
                (reference.ends_with(".md") && !reference.contains('/'))
                    .then_some(entry.rel_path.as_str())
            })
            .collect()
    } else {
        vec![path]
    };
    paths.sort_unstable();
    paths.dedup();
    paths
}

fn select_section(
    deps: &LoadDeps<'_>,
    anchor: &ResourceAnchor,
    path: &str,
    section: &str,
) -> Result<(String, String), ApplicationError> {
    let mut found = Vec::new();
    for path in section_paths(anchor, path) {
        let resource = read_verified_resource(deps, anchor, path)?;
        if let Some(heading) = find_heading(&resource.content, section) {
            found.push((heading.exact, path, heading.content.to_string()));
        }
    }
    let best = found
        .iter()
        .map(|(exact, _, _)| *exact)
        .max()
        .ok_or_else(|| ApplicationError::ResourceNotFound(section.to_string()))?;
    let mut matches = found.into_iter().filter(|(exact, _, _)| *exact == best);
    let (_, path, content) = matches
        .next()
        .ok_or_else(|| ApplicationError::ResourceNotFound(section.to_string()))?;
    let mut others: Vec<_> = matches.map(|(_, path, _)| path.to_string()).collect();
    if best && !others.is_empty() {
        others.insert(0, path.to_string());
        return Err(ApplicationError::AmbiguousResource {
            section: section.into(),
            candidates: others,
        });
    }
    Ok((path.to_string(), content))
}

/// Reads a path- or heading-selected UTF-8 resource window from the winning skill directory.
pub fn read_skill_resource(
    deps: &LoadDeps<'_>,
    req: &ReadResourceRequest,
) -> Result<ReadResourceOutput, ApplicationError> {
    if req.offset_bytes > 0 && req.expected_fingerprint.is_none() {
        return Err(ApplicationError::InvalidArgs(
            "expected_fingerprint is required when offset_bytes > 0".into(),
        ));
    }
    let anchor = resolve_anchor(deps, req)?;
    let section = req.section.as_deref().map(normalize_heading);
    let (path, bytes) = match section.as_deref() {
        Some("") => {
            return Err(ApplicationError::InvalidArgs(
                "resource section must not be empty".into(),
            ));
        }
        Some(heading) => select_section(deps, &anchor, &req.rel_path, heading)?,
        None => (
            req.rel_path.clone(),
            read_verified_resource(deps, &anchor, &req.rel_path)?.content,
        ),
    };
    finish_window(deps, req, anchor, path, bytes, section.as_deref())
}

fn finish_window(
    deps: &LoadDeps<'_>,
    req: &ReadResourceRequest,
    anchor: ResourceAnchor,
    path: String,
    bytes: String,
    section: Option<&str>,
) -> Result<ReadResourceOutput, ApplicationError> {
    let record = anchor.record;
    let mut selector = Vec::new();
    encode_field(&mut selector, req.rel_path.as_bytes());
    encode_field(&mut selector, path.as_bytes());
    encode_field(&mut selector, section.unwrap_or("").as_bytes());
    let mut input = Vec::new();
    for field in [
        record.key.version_hash.as_bytes(),
        selector.as_slice(),
        bytes.as_bytes(),
    ] {
        encode_field(&mut input, field);
    }
    let resource_fingerprint = format!("sha256:{}", deps.fs.sha256_hex(&input));
    if req
        .expected_fingerprint
        .as_ref()
        .is_some_and(|expected| *expected != resource_fingerprint)
    {
        return Err(ApplicationError::FingerprintMismatch(path));
    }
    let max_bytes = req.max_bytes.unwrap_or(DEFAULT_RESOURCE_MAX_BYTES);
    let (content, next_offset, truncated) = slice_utf8_window(&bytes, req.offset_bytes, max_bytes)?;
    Ok(ReadResourceOutput {
        skill_id: record.key.skill_id,
        rel_path: path,
        content,
        sha256: format!("sha256:{}", deps.fs.sha256_hex(bytes.as_bytes())),
        catalog_fingerprint: record.key.version_hash,
        resource_fingerprint,
        total_bytes: bytes.len() as u64,
        offset_bytes: req.offset_bytes,
        next_offset,
        truncated,
    })
}
