//! Ownership-keyed idempotent config patching algebra (`THM-PATCH-01`..`THM-PATCH-05`).

use std::collections::BTreeSet;

use super::path_walk::ObjId;
use crate::DomainError;

/// A single key/payload entry inside a config container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Key name inside its container.
    pub key: String,
    /// Value payload.
    pub payload: String,
}

/// Entry paired with its container path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedEntry {
    /// Hierarchical container path segments.
    pub container: Vec<String>,
    /// Entry key and payload.
    pub entry: Entry,
}

/// Abstract structured configuration document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doc {
    /// Ordered entries including foreign entries.
    pub entries: Vec<ScopedEntry>,
    /// Existing container paths.
    pub existing_containers: Vec<Vec<String>>,
}

/// Provenance record describing what a patch owns and newly created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ownership {
    /// Target container path.
    pub target_container: Vec<String>,
    /// Owned entry keys in `target_container`.
    pub owned_keys: Vec<String>,
    /// Containers newly created by the patch (never reused pre-existing ones).
    pub created_containers: Vec<Vec<String>>,
}

/// Validated ownership-keyed patch with unique target keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipKeyedPatch {
    /// Target container path.
    pub target_container: Vec<String>,
    /// Deduplicated entries to upsert.
    pub entries: Vec<Entry>,
    /// Required container paths.
    pub containers: Vec<Vec<String>>,
}

/// Present or absent target file image matching Lean `Safety/Patch.lean`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileImage {
    /// Target entry does not exist.
    Absent,
    /// Target entry exists with stable object identity and SHA-256 digest.
    Present {
        /// Opened target object identity.
        identity: ObjId,
        /// Exact content SHA-256 digest.
        sha256: String,
    },
}

/// Guarded target snapshot binding parent directory identity to target image (`THM-PATCH-05`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedTargetSnapshot {
    /// Parent directory object identity.
    pub parent_dir_identity: ObjId,
    /// Exact target image.
    pub image: FileImage,
}

/// Platform replacement capability under cooperative/conditional locking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplacementCapability {
    /// Conditional replacement verifying exact pre-image and directory entry is available.
    Conditional,
    /// Conditional replacement unavailable; automated apply must refuse.
    Unavailable,
}

/// Guarded replacement plan checking exact parent identity and pre/post images (`THM-PATCH-05`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchPlan {
    /// Expected parent directory identity.
    pub expected_parent_dir: ObjId,
    /// Expected pre-image snapshot.
    pub expected_pre: FileImage,
    /// Expected post-image snapshot.
    pub expected_post: FileImage,
    /// Whether parsing succeeded before planning.
    pub parse_ok: bool,
}

/// Explicit outcome of guarded replacement validation (`THM-PATCH-05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchOutcome {
    /// Pre-image matched, replacement completed, and post-image verified.
    Applied,
    /// Parse failed before any replacement.
    ParseFailed,
    /// Platform lacks conditional/cooperative replacement; operator confirmation required.
    GuardedWriteRequired,
    /// Live pre-image or parent identity did not match the plan.
    PreImageMismatch,
    /// Resulting post-image or target identity failed verification.
    PostImageMismatch,
}

/// Validates and constructs an `OwnershipKeyedPatch` rejecting duplicate keys.
pub fn plan_patch(
    target_container: Vec<String>,
    entries: Vec<Entry>,
    containers: Vec<Vec<String>>,
) -> Result<OwnershipKeyedPatch, DomainError> {
    let mut seen = BTreeSet::new();
    for entry in &entries {
        if !seen.insert(entry.key.as_str()) {
            return Err(DomainError::DuplicatePatchKey(entry.key.clone()));
        }
    }
    Ok(OwnershipKeyedPatch {
        target_container,
        entries,
        containers,
    })
}

fn upsert_entry(entries: &mut Vec<ScopedEntry>, container: &[String], entry: &Entry) {
    if let Some(existing) = entries
        .iter_mut()
        .find(|se| se.container == container && se.entry.key == entry.key)
    {
        existing.entry = entry.clone();
    } else {
        entries.push(ScopedEntry {
            container: container.to_vec(),
            entry: entry.clone(),
        });
    }
}

/// Applies `patch` idempotently, preserving all foreign entries and recording only
/// newly created containers (`THM-PATCH-01`, `THM-PATCH-03`).
pub fn apply_patch(patch: &OwnershipKeyedPatch, doc: &Doc) -> (Doc, Ownership) {
    let mut entries = doc.entries.clone();
    for entry in &patch.entries {
        upsert_entry(&mut entries, &patch.target_container, entry);
    }
    let mut existing = doc.existing_containers.clone();
    let mut created = Vec::new();
    for container in &patch.containers {
        if !existing.contains(container) {
            existing.push(container.clone());
            created.push(container.clone());
        }
    }
    let own = Ownership {
        target_container: patch.target_container.clone(),
        owned_keys: patch.entries.iter().map(|e| e.key.clone()).collect(),
        created_containers: created,
    };
    (
        Doc {
            entries,
            existing_containers: existing,
        },
        own,
    )
}

fn is_strict_prefix(parent: &[String], child: &[String]) -> bool {
    child.len() > parent.len() && child[..parent.len()] == *parent
}

fn is_container_empty(entries: &[ScopedEntry], existing: &[Vec<String>], c: &[String]) -> bool {
    let has_entry = entries.iter().any(|se| se.container == c);
    let has_child = existing.iter().any(|other| is_strict_prefix(c, other));
    !has_entry && !has_child
}

/// Removes owned entries and prunes empty newly created containers to a fixed point
/// while preserving all foreign entries and pre-existing containers (`THM-PATCH-02`..`04`).
pub fn remove_patch(own: &Ownership, doc: &Doc) -> Doc {
    let entries: Vec<ScopedEntry> = doc
        .entries
        .iter()
        .filter(|se| {
            !(se.container == own.target_container && own.owned_keys.contains(&se.entry.key))
        })
        .cloned()
        .collect();
    let mut existing = doc.existing_containers.clone();
    loop {
        let removable = own
            .created_containers
            .iter()
            .position(|c| existing.contains(c) && is_container_empty(&entries, &existing, c));
        let Some(idx) = removable else {
            break;
        };
        let target = &own.created_containers[idx];
        existing.retain(|c| c != target);
    }
    Doc {
        entries,
        existing_containers: existing,
    }
}

fn snapshot_matches(parent: ObjId, image: &FileImage, snap: &GuardedTargetSnapshot) -> bool {
    snap.parent_dir_identity == parent && snap.image == *image
}

/// Validates guarded replacement across pre-check, live target, and post-read (`THM-PATCH-05`).
pub fn verify_guarded_replace(
    plan: &PatchPlan,
    capability: ReplacementCapability,
    pre_check: &GuardedTargetSnapshot,
    live: &GuardedTargetSnapshot,
    post_read: &GuardedTargetSnapshot,
) -> PatchOutcome {
    if !plan.parse_ok {
        return PatchOutcome::ParseFailed;
    }
    if !snapshot_matches(plan.expected_parent_dir, &plan.expected_pre, pre_check) {
        return PatchOutcome::PreImageMismatch;
    }
    if capability == ReplacementCapability::Unavailable {
        return PatchOutcome::GuardedWriteRequired;
    }
    if !snapshot_matches(plan.expected_parent_dir, &plan.expected_pre, live) {
        return PatchOutcome::PreImageMismatch;
    }
    if !snapshot_matches(plan.expected_parent_dir, &plan.expected_post, post_read) {
        return PatchOutcome::PostImageMismatch;
    }
    PatchOutcome::Applied
}
