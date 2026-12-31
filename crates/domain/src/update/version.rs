//! Strict `MAJOR.MINOR.PATCH` release versions ordered numerically.

use std::fmt;

/// Reason a version string was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionError {
    /// Not three dot-separated decimal integers without leading zeros.
    Malformed,
    /// Contains a prerelease or build suffix (`-rc.1`, `+build`).
    Prerelease,
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => f.write_str("not a version of the form X.Y.Z"),
            Self::Prerelease => f.write_str("a prerelease"),
        }
    }
}

/// Stable release version with numeric ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// Development build sentinel (`0.0.0`).
    pub const DEV: Self = Self {
        major: 0,
        minor: 0,
        patch: 0,
    };

    /// Parses `X.Y.Z` with an optional leading `v`.
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        let trimmed = text.trim();
        let stripped = trimmed.strip_prefix('v').unwrap_or(trimmed);
        if let Some(at) = stripped.find(['-', '+']) {
            Self::parse_core(&stripped[..at])?;
            return Err(VersionError::Prerelease);
        }
        Self::parse_core(stripped)
    }

    fn parse_component(part: Option<&str>) -> Result<u64, VersionError> {
        let text = part.ok_or(VersionError::Malformed)?;
        if text.len() > 1 && text.starts_with('0') {
            return Err(VersionError::Malformed);
        }
        text.parse::<u64>().map_err(|_| VersionError::Malformed)
    }

    fn parse_core(core: &str) -> Result<Self, VersionError> {
        let mut parts = core.split('.');
        let major = Self::parse_component(parts.next())?;
        let minor = Self::parse_component(parts.next())?;
        let patch = Self::parse_component(parts.next())?;
        if parts.next().is_some() {
            return Err(VersionError::Malformed);
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }

    /// True iff this version is `0.0.0`.
    pub fn is_dev(&self) -> bool {
        *self == Self::DEV
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}
