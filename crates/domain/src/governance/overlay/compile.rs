//! Deterministic alias overlay compiler enforcing namespace uniqueness, text-digest pinning,
//! and strict quarantine exclusion.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    AliasOverlayEntry, AliasOverlayFile, CompiledAliasEntry, EffectiveEvidenceStatus,
    EvidenceStatus, LiveSkillDigest, NamespaceBinding, OVERLAY_SCHEMA_VERSION, OverlayCompilation,
    OverlayContextDigests, QuarantineReason, QuarantinedAliasEntry, canonical_alias_set_payload,
    canonical_entry_alias_payload, is_valid_namespace, is_valid_sha256_digest, normalize_aliases,
};
use crate::governance::facets::{normalize_domain, normalize_roles};
use crate::safety::is_valid_skill_id;

fn quarantine(
    entry: &AliasOverlayEntry,
    scope_root_id: Option<String>,
    reason: QuarantineReason,
    message: impl Into<String>,
) -> QuarantinedAliasEntry {
    QuarantinedAliasEntry {
        namespace: entry.namespace.clone(),
        scope_root_id,
        skill_id: entry.skill_id.clone(),
        reason,
        message: message.into(),
    }
}

fn resolve_namespaces(
    bindings: &[NamespaceBinding],
) -> (BTreeMap<String, String>, BTreeMap<String, Vec<String>>) {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in bindings {
        let roots = grouped.entry(item.namespace.clone()).or_default();
        if !roots.contains(&item.scope_root_id) {
            roots.push(item.scope_root_id.clone());
        }
    }
    let mut unique = BTreeMap::new();
    let mut ambiguous = BTreeMap::new();
    for (ns, mut roots) in grouped {
        roots.sort();
        if roots.len() == 1 {
            if let Some(root) = roots.into_iter().next() {
                unique.insert(ns, root);
            }
        } else if roots.len() > 1 {
            ambiguous.insert(ns, roots);
        }
    }
    (unique, ambiguous)
}

fn evaluate_evidence(
    entry: &AliasOverlayEntry,
    alias_digest: &str,
    ctx: &OverlayContextDigests,
) -> EffectiveEvidenceStatus {
    match entry.evidence_status {
        EvidenceStatus::OperatorReviewedUntested => {
            EffectiveEvidenceStatus::OperatorReviewedUntested
        }
        EvidenceStatus::LocalReplayVerified => {
            let pins_valid = entry.pins.corpus_digest.as_deref()
                == Some(ctx.corpus_digest.as_str())
                && entry.pins.rules_digest.as_deref() == Some(ctx.rules_digest.as_str())
                && entry.pins.alias_digest.as_deref() == Some(alias_digest)
                && ctx.test_set_digest.as_deref().is_some_and(|expected| {
                    is_valid_sha256_digest(expected)
                        && entry.pins.test_set_digest.as_deref() == Some(expected)
                });
            if pins_valid {
                EffectiveEvidenceStatus::LocalReplayVerified
            } else {
                EffectiveEvidenceStatus::StaleUnverified
            }
        }
    }
}

struct CompileContext<'a> {
    unique_ns: &'a BTreeMap<String, String>,
    ambiguous_ns: &'a BTreeMap<String, Vec<String>>,
    live_map: &'a BTreeMap<(String, String), String>,
    digests: &'a OverlayContextDigests,
}

fn compile_single(
    entry: &AliasOverlayEntry,
    ctx: &CompileContext<'_>,
    sha256_hex: &impl Fn(&[u8]) -> String,
) -> Result<CompiledAliasEntry, QuarantinedAliasEntry> {
    if !is_valid_namespace(&entry.namespace) {
        return Err(quarantine(
            entry,
            None,
            QuarantineReason::InvalidNamespace,
            format!("invalid portable namespace '{}'", entry.namespace),
        ));
    }
    if ctx.ambiguous_ns.contains_key(&entry.namespace) {
        return Err(quarantine(
            entry,
            None,
            QuarantineReason::AmbiguousNamespace,
            format!(
                "namespace '{}' maps to multiple local roots",
                entry.namespace
            ),
        ));
    }
    let Some(scope_root_id) = ctx.unique_ns.get(&entry.namespace) else {
        return Err(quarantine(
            entry,
            None,
            QuarantineReason::UnmappedNamespace,
            format!(
                "namespace '{}' is not mapped to any trusted root",
                entry.namespace
            ),
        ));
    };
    if !is_valid_skill_id(&entry.skill_id) {
        return Err(quarantine(
            entry,
            Some(scope_root_id.clone()),
            QuarantineReason::InvalidSkillId,
            format!("invalid skill_id '{}'", entry.skill_id),
        ));
    }
    if !is_valid_sha256_digest(&entry.expected_text_digest) {
        return Err(quarantine(
            entry,
            Some(scope_root_id.clone()),
            QuarantineReason::InvalidTextDigest,
            "expected_text_digest must be sha256:<64 lowercase hex>",
        ));
    }
    validate_live_and_fields(entry, scope_root_id, ctx, sha256_hex)
}

fn validate_live_and_fields(
    entry: &AliasOverlayEntry,
    scope_root_id: &str,
    ctx: &CompileContext<'_>,
    sha256_hex: &impl Fn(&[u8]) -> String,
) -> Result<CompiledAliasEntry, QuarantinedAliasEntry> {
    let key = (scope_root_id.to_owned(), entry.skill_id.clone());
    let Some(live_digest) = ctx.live_map.get(&key) else {
        return Err(quarantine(
            entry,
            Some(scope_root_id.to_owned()),
            QuarantineReason::MissingSkill,
            format!(
                "skill '{}' not found in root '{}'",
                entry.skill_id, scope_root_id
            ),
        ));
    };
    if *live_digest != entry.expected_text_digest {
        return Err(quarantine(
            entry,
            Some(scope_root_id.to_owned()),
            QuarantineReason::TextDigestMismatch,
            format!(
                "stale expected_text_digest for '{}': expected {}, live {}",
                entry.skill_id, entry.expected_text_digest, live_digest
            ),
        ));
    }
    if entry.approved_at_ms == 0 {
        return Err(quarantine(
            entry,
            Some(scope_root_id.to_owned()),
            QuarantineReason::InvalidApproval,
            "approved_at_ms must be a positive Unix millisecond timestamp",
        ));
    }
    build_compiled_entry(entry, scope_root_id, ctx.digests, sha256_hex)
}

fn build_compiled_entry(
    entry: &AliasOverlayEntry,
    scope_root_id: &str,
    digests: &OverlayContextDigests,
    sha256_hex: &impl Fn(&[u8]) -> String,
) -> Result<CompiledAliasEntry, QuarantinedAliasEntry> {
    let Some(aliases) = normalize_aliases(&entry.aliases) else {
        return Err(quarantine(
            entry,
            Some(scope_root_id.to_owned()),
            QuarantineReason::InvalidAliases,
            "aliases must be non-empty, bounded, and free of control characters",
        ));
    };
    let Some(roles) = normalize_roles(&entry.roles) else {
        return Err(quarantine(
            entry,
            Some(scope_root_id.to_owned()),
            QuarantineReason::InvalidFacets,
            "overlay advisory roles violate length or count bounds",
        ));
    };
    let Some(domain) = normalize_domain(entry.domain.as_deref()) else {
        return Err(quarantine(
            entry,
            Some(scope_root_id.to_owned()),
            QuarantineReason::InvalidFacets,
            "overlay advisory domain violates length or control-character bounds",
        ));
    };
    let alias_digest = format!(
        "sha256:{}",
        sha256_hex(&canonical_entry_alias_payload(&aliases))
    );
    let evidence_status = evaluate_evidence(entry, &alias_digest, digests);
    Ok(CompiledAliasEntry {
        namespace: entry.namespace.clone(),
        scope_root_id: scope_root_id.to_owned(),
        skill_id: entry.skill_id.clone(),
        expected_text_digest: entry.expected_text_digest.clone(),
        aliases,
        roles,
        domain,
        evidence_status,
        approved_at_ms: entry.approved_at_ms,
        alias_digest,
    })
}

type EntryKey<'a> = (&'a str, &'a str);

fn duplicate_keys(file: &AliasOverlayFile) -> BTreeSet<EntryKey<'_>> {
    let decoded = file
        .entries
        .iter()
        .map(|entry| (entry.namespace.as_str(), entry.skill_id.as_str()));
    let malformed = file
        .malformed_entries
        .iter()
        .map(|entry| (entry.namespace.as_str(), entry.skill_id.as_str()));
    let mut seen = BTreeSet::new();
    decoded
        .chain(malformed)
        .filter(|key| !key.0.is_empty() && !key.1.is_empty() && !seen.insert(*key))
        .collect()
}

fn duplicate(key: EntryKey<'_>) -> QuarantinedAliasEntry {
    QuarantinedAliasEntry {
        namespace: key.0.to_owned(),
        skill_id: key.1.to_owned(),
        scope_root_id: None,
        reason: QuarantineReason::DuplicateEntryKey,
        message: "Duplicate overlay key; all occurrences quarantined".into(),
    }
}

/// Deterministically compiles an alias overlay against trusted namespace mappings and live skills.
///
/// Any invalid, unmapped, ambiguous, duplicate, missing, or stale-digest entry is quarantined
/// and strictly excluded from `active` and `alias_set_digest`.
pub fn compile_overlay(
    file: &AliasOverlayFile,
    namespaces: &[NamespaceBinding],
    live_skills: &[LiveSkillDigest],
    digests: &OverlayContextDigests,
    sha256_hex: impl Fn(&[u8]) -> String,
) -> OverlayCompilation {
    let (unique_ns, ambiguous_ns) = resolve_namespaces(namespaces);
    let duplicates = duplicate_keys(file);
    let live_map: BTreeMap<(String, String), String> = live_skills
        .iter()
        .map(|s| {
            (
                (s.scope_root_id.clone(), s.skill_id.clone()),
                s.text_digest.clone(),
            )
        })
        .collect();
    let ctx = CompileContext {
        unique_ns: &unique_ns,
        ambiguous_ns: &ambiguous_ns,
        live_map: &live_map,
        digests,
    };
    let mut active = BTreeMap::new();
    let mut quarantined = Vec::new();
    for item in &file.malformed_entries {
        let key = (item.namespace.as_str(), item.skill_id.as_str());
        quarantined.push(if duplicates.contains(&key) {
            duplicate(key)
        } else {
            item.clone()
        });
    }
    for entry in &file.entries {
        let key = (entry.namespace.as_str(), entry.skill_id.as_str());
        if duplicates.contains(&key) {
            quarantined.push(duplicate(key));
            continue;
        }
        if file.schema_version != OVERLAY_SCHEMA_VERSION {
            quarantined.push(quarantine(
                entry,
                None,
                QuarantineReason::UnsupportedSchemaVersion,
                format!(
                    "unsupported alias overlay schema_version {}",
                    file.schema_version
                ),
            ));
            continue;
        }
        match compile_single(entry, &ctx, &sha256_hex) {
            Ok(compiled) => {
                active.insert(
                    (compiled.scope_root_id.clone(), compiled.skill_id.clone()),
                    compiled,
                );
            }
            Err(q) => quarantined.push(q),
        }
    }
    // Bind every recoverable diagnostic, including codec errors and unsupported documents.
    for item in &mut quarantined {
        item.scope_root_id = unique_ns.get(&item.namespace).cloned();
    }
    let alias_set_digest = format!(
        "sha256:{}",
        sha256_hex(&canonical_alias_set_payload(&active))
    );
    OverlayCompilation {
        schema_version: file.schema_version,
        active,
        quarantined,
        ambiguous_namespaces: ambiguous_ns,
        alias_set_digest,
    }
}
