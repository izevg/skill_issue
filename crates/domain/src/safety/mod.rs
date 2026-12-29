//! Path containment, `SKILL.md` frontmatter validation, and ownership-keyed patching.

pub mod patch;
pub mod path_walk;
pub mod skill_doc;

pub use patch::{
    Doc, Entry, Ownership, OwnershipKeyedPatch, PatchOutcome, PatchPlan, ScopedEntry, apply_patch,
    plan_patch, remove_patch,
};
pub use path_walk::{
    MAX_EXPANSIONS, MAX_STEPS, ObjId, PathComponent, WalkOutcome, check_contained_walk,
    is_path_under, validate_relative_path,
};
pub use skill_doc::{
    MAX_DESCRIPTION_CHARS, MAX_INDEXED_BODY_BYTES, SkillDiagnostic, SkillFrontmatter,
    SkillIssueCode, SkillIssueSeverity, SkillValidationReport, parse_and_validate_skill_md,
};
