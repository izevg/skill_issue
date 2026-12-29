/// Severity of a library validation diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillIssueSeverity {
    /// Excludes the skill from recommendations.
    Error,
    /// Keeps the skill indexed with a warning.
    Warning,
}

/// Canonical diagnostic codes from `skill-library-governance.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

impl SkillIssueCode {
    const WIRE_CODES: [(Self, &'static str); Self::MixedLineEndings as usize + 1] = [
        (Self::InvalidFrontmatter, "INVALID_FRONTMATTER"),
        (Self::DuplicateKey, "DUPLICATE_KEY"),
        (Self::DuplicateSkillId, "DUPLICATE_SKILL_ID"),
        (Self::MissingName, "MISSING_NAME"),
        (Self::MissingDescription, "MISSING_DESCRIPTION"),
        (Self::DescriptionTooLong, "DESCRIPTION_TOO_LONG"),
        (Self::InvalidSkillId, "INVALID_SKILL_ID"),
        (Self::MissingKeywords, "MISSING_KEYWORDS"),
        (Self::OversizedBody, "OVERSIZED_BODY"),
        (Self::MixedLineEndings, "MIXED_LINE_ENDINGS"),
    ];

    /// Returns the stable uppercase code used by the library diagnostics protocol.
    pub const fn wire_code(&self) -> &'static str {
        Self::WIRE_CODES[*self as usize].1
    }

    /// Parses a stable uppercase library diagnostic code.
    pub fn parse_wire_code(wire: &str) -> Option<Self> {
        Self::WIRE_CODES
            .iter()
            .find_map(|&(code, name)| (name == wire).then_some(code))
    }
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
