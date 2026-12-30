/// Severity of a library validation diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillIssueSeverity {
    /// Excludes the skill from recommendations.
    Error,
    /// Keeps the skill indexed with a warning.
    Warning,
}

/// Canonical diagnostic codes from `skill-library-governance.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkillIssueCode {
    /// Missing/invalid delimiters, unclosed quote, bad indentation, or type mismatch.
    InvalidFrontmatter,
    /// Duplicate key inside frontmatter.
    DuplicateKey,
    /// The same resolved ID is declared in multiple directories in one scope.
    DuplicateSkillId,
    /// Missing `name` field.
    MissingName,
    /// Missing or blank `description`.
    MissingDescription,
    /// Description exceeds 600 characters.
    DescriptionTooLong,
    /// Invalid `skill_id` syntax.
    InvalidSkillId,
    /// Missing `keywords` list.
    MissingKeywords,
    /// Body exceeds 256 KiB.
    OversizedBody,
    /// Mixed LF/CRLF line endings inside frontmatter (requires manual resolution).
    MixedLineEndings,
    /// Skill subdirectory contains resources or files without `SKILL.md`.
    MissingSkillMd,
    /// Relative markdown link in `SKILL.md` targets a missing local resource.
    ResourceMissingRef,
    /// Optional advisory facet (`role`, `roles`, `domain`) is invalid or oversized and ignored.
    InvalidFacet,
}

macro_rules! wire_codes {
    ($($variant:ident => $code:literal),+ $(,)?) => {
        impl SkillIssueCode {
            /// Returns the stable uppercase code used by the library diagnostics protocol.
            pub const fn wire_code(&self) -> &'static str {
                match self {
                    $(Self::$variant => $code),+
                }
            }

            /// Parses a stable uppercase library diagnostic code.
            pub fn parse_wire_code(wire: &str) -> Option<Self> {
                match wire {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

wire_codes! {
    InvalidFrontmatter => "INVALID_FRONTMATTER",
    DuplicateKey => "DUPLICATE_KEY",
    DuplicateSkillId => "DUPLICATE_SKILL_ID",
    MissingName => "MISSING_NAME",
    MissingDescription => "MISSING_DESCRIPTION",
    DescriptionTooLong => "DESCRIPTION_TOO_LONG",
    InvalidSkillId => "INVALID_SKILL_ID",
    MissingKeywords => "MISSING_KEYWORDS",
    OversizedBody => "OVERSIZED_BODY",
    MixedLineEndings => "MIXED_LINE_ENDINGS",
    MissingSkillMd => "MISSING_SKILL_MD",
    ResourceMissingRef => "RESOURCE_MISSING_REF",
    InvalidFacet => "INVALID_FACET",
}

/// Single structured validation diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDiagnostic {
    /// Diagnostic code.
    pub code: SkillIssueCode,
    /// Error or warning severity.
    pub severity: SkillIssueSeverity,
    /// Human-readable English diagnostic message.
    pub message: String,
}
