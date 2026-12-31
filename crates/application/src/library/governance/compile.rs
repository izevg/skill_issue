//! Bridges scanned skill records and configured roots to the pure domain overlay compiler.

use std::collections::{BTreeMap, BTreeSet};

use skill_issue_domain::governance::{
    AliasOverlayFile, EffectiveEvidenceStatus, LiveSkillDigest, NamespaceBinding,
    OverlayCompilation, OverlayContextDigests, OverlayStatus, STAGE1_RULES_PREIMAGE, ScopeTier,
    canonical_alias_set_payload, canonical_corpus_payload, compile_overlay,
};

use crate::ports::{IndexedSkillRecord, LocalReplayAttestation, RootKind, ScopedSkillRoot};

/// Maps a root classification to its computed advisory `ScopeTier`.
pub const fn scope_tier_for_kind(kind: RootKind) -> ScopeTier {
    match kind {
        RootKind::Global => ScopeTier::Global,
        RootKind::Extra => ScopeTier::Extra,
        RootKind::Project => ScopeTier::Project,
    }
}

/// Extracts portable namespace bindings from configured trusted roots.
///
/// The global root defaults to `"global"` when no explicit namespace is configured.
pub fn namespace_bindings_for_roots(roots: &[ScopedSkillRoot]) -> Vec<NamespaceBinding> {
    let mut out = Vec::new();
    for root in roots {
        let ns = root
            .portable_namespace
            .as_deref()
            .or_else(|| (root.scope_kind == RootKind::Global).then_some("global"));
        if let Some(namespace) = ns {
            out.push(NamespaceBinding {
                namespace: namespace.to_owned(),
                scope_root_id: root.scope_root_id.clone(),
            });
        }
    }
    out
}

/// Returns the canonical empty `alias_set_digest` when no active overlay aliases exist.
pub fn empty_alias_set_digest(sha256_hex: impl Fn(&[u8]) -> String) -> String {
    let empty = BTreeMap::new();
    format!(
        "sha256:{}",
        sha256_hex(&canonical_alias_set_payload(&empty))
    )
}

/// Compiles a central alias overlay against full-population `LiveSkillDigest` rows and an
/// independently persisted `LocalReplayAttestation` (failing closed when absent or stale).
pub fn compile_from_live_digests(
    overlay: &AliasOverlayFile,
    roots: &[ScopedSkillRoot],
    live: &[LiveSkillDigest],
    attestation: Option<&LocalReplayAttestation>,
    sha256_hex: impl Fn(&[u8]) -> String,
) -> OverlayCompilation {
    let namespaces = namespace_bindings_for_roots(roots);
    let corpus_digest = format!("sha256:{}", sha256_hex(&canonical_corpus_payload(live)));
    let rules_digest = format!("sha256:{}", sha256_hex(STAGE1_RULES_PREIMAGE));
    let test_set_digest =
        attestation.and_then(|att| att.test_set_for(&corpus_digest, &rules_digest));
    let digests = OverlayContextDigests {
        corpus_digest,
        rules_digest,
        test_set_digest,
    };
    let mut compiled = compile_overlay(overlay, &namespaces, live, &digests, sha256_hex);
    // The domain checked individual pins. The replay also has to cover the entire active set.
    if attestation.is_some_and(|att| att.alias_digest != compiled.alias_set_digest) {
        for entry in compiled.active.values_mut() {
            if entry.evidence_status == EffectiveEvidenceStatus::LocalReplayVerified {
                entry.evidence_status = EffectiveEvidenceStatus::StaleUnverified;
            }
        }
    }
    compiled
}

/// Compiles a central alias overlay file against trusted roots and live scanned skill records.
pub fn compile_library_overlay(
    overlay: &AliasOverlayFile,
    roots: &[ScopedSkillRoot],
    records: &[IndexedSkillRecord],
    attestation: Option<&LocalReplayAttestation>,
    sha256_hex: impl Fn(&[u8]) -> String,
) -> OverlayCompilation {
    let live: Vec<LiveSkillDigest> = records
        .iter()
        .map(|rec| LiveSkillDigest {
            scope_root_id: rec.key.scope_root_id.clone(),
            skill_id: rec.key.skill_id.clone(),
            text_digest: rec.digest.clone(),
        })
        .collect();
    compile_from_live_digests(overlay, roots, &live, attestation, sha256_hex)
}

fn merge_roles(base: &mut Vec<String>, extra: &[String]) {
    let mut seen: BTreeSet<String> = base.iter().cloned().collect();
    for role in extra {
        if seen.insert(role.clone()) {
            base.push(role.clone());
        }
    }
}

/// Projects compiled active aliases and advisory facets onto winning records without changing
/// `key.version_hash` (`content_fingerprint`), `tags`, or `workflow_only`.
pub fn apply_overlay_to_records(
    records: &mut [IndexedSkillRecord],
    compilation: &OverlayCompilation,
) {
    let quarantined_slots: BTreeSet<(&str, &str)> = compilation
        .quarantined
        .iter()
        .filter_map(|q| Some((q.scope_root_id.as_deref()?, q.skill_id.as_str())))
        .collect();
    for rec in records {
        let slot = rec.key.slot_id();
        if let Some(entry) = compilation.active.get(&slot) {
            rec.governance.effective_aliases = entry.aliases.clone();
            merge_roles(&mut rec.governance.roles, &entry.roles);
            if entry.domain.is_some() {
                rec.governance.domain = entry.domain.clone();
            }
            rec.governance.overlay_status = OverlayStatus::Active;
            rec.governance.evidence_status = Some(entry.evidence_status);
        } else if quarantined_slots.contains(&(slot.0.as_str(), slot.1.as_str())) {
            rec.governance.effective_aliases.clear();
            rec.governance.overlay_status = OverlayStatus::Quarantined;
            rec.governance.evidence_status = None;
        } else {
            rec.governance.effective_aliases.clear();
            rec.governance.overlay_status = OverlayStatus::None;
            rec.governance.evidence_status = None;
        }
    }
}

pub(super) fn unified_diff(path: &str, before: &str, after: &str) -> String {
    let old_count = before.lines().count();
    let new_count = after.lines().count();
    let mut patch = format!(
        "--- a/{path}\n+++ b/{path}\n@@ -{},{} +{},{} @@\n",
        usize::from(old_count > 0),
        old_count,
        usize::from(new_count > 0),
        new_count
    );
    for line in before.split_inclusive('\n') {
        patch.push('-');
        patch.push_str(line);
        if !line.ends_with('\n') {
            patch.push('\n');
        }
    }
    for line in after.split_inclusive('\n') {
        patch.push('+');
        patch.push_str(line);
        if !line.ends_with('\n') {
            patch.push('\n');
        }
    }
    patch
}

#[cfg(test)]
mod tests {
    use super::unified_diff;

    #[test]
    fn diff_ends_each_changed_line_once() {
        // Arrange
        let before = "schema_version = 1\nold";
        let after = "schema_version = 1\nnew";

        // Act
        let diff = unified_diff("aliases.toml", before, after);

        // Assert
        assert_eq!(
            diff,
            concat!(
                "--- a/aliases.toml\n+++ b/aliases.toml\n@@ -1,2 +1,2 @@\n",
                "-schema_version = 1\n-old\n+schema_version = 1\n+new\n",
            )
        );
    }
}
