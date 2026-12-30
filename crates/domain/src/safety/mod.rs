//! Path containment, `SKILL.md` frontmatter validation, and ownership-keyed patching.

pub mod patch;
pub mod path_walk;
pub mod skill_doc;

pub use patch::{
    Doc, Entry, FileImage, GuardedTargetSnapshot, Ownership, OwnershipKeyedPatch, PatchOutcome,
    PatchPlan, ReplacementCapability, ScopedEntry, apply_patch, plan_patch, remove_patch,
    verify_guarded_replace,
};
pub use path_walk::{
    MAX_EXPANSIONS, MAX_STEPS, ObjId, PathComponent, PinnedFileIdentity, WalkEntry, WalkOutcome,
    WalkStepObservation, is_path_under, validate_relative_path, walk_observations,
};
pub use skill_doc::{
    KeywordEdit, MAX_DESCRIPTION_CHARS, MAX_INDEXED_BODY_BYTES, MAX_KEYWORD_CHARS, MAX_KEYWORDS,
    ParsedFrontmatter, SkillDiagnostic, SkillFrontmatter, SkillIssueCode, SkillIssueSeverity,
    SkillValidationReport, YamlValue, find_missing_resource_refs,
    find_missing_resource_refs_in_root, frontmatter_text, is_valid_skill_id, normalize_keywords,
    parse_and_validate_skill_md, plan_frontmatter_repair, resolve_root_relative_target,
    validate_parsed_frontmatter,
};
