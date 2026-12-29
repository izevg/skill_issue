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
    MAX_DESCRIPTION_CHARS, MAX_INDEXED_BODY_BYTES, ParsedFrontmatter, SkillDiagnostic,
    SkillFrontmatter, SkillIssueCode, SkillIssueSeverity, SkillValidationReport, YamlValue,
    find_missing_resource_refs, frontmatter_text, parse_and_validate_skill_md,
    validate_parsed_frontmatter,
};
