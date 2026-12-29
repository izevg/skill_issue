//! Official release targets, archive naming, and `SHA256SUMS` lookup.

use super::Version;

/// Name of the checksum manifest attached to every release.
pub const CHECKSUMS_ASSET: &str = "SHA256SUMS";

/// Supported archive packaging format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    /// Gzip-compressed tarball for Unix targets.
    TarGz,
    /// Zip archive for Windows targets.
    Zip,
}

/// Official release target platforms for `skill-issue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// `x86_64-unknown-linux-musl`
    LinuxX64,
    /// `aarch64-unknown-linux-musl`
    LinuxArm64,
    /// `x86_64-apple-darwin`
    MacX64,
    /// `aarch64-apple-darwin`
    MacArm64,
    /// `x86_64-pc-windows-msvc`
    WindowsX64,
    /// `aarch64-pc-windows-msvc`
    WindowsArm64,
}

const TARGET_TRIPLES: [(&str, Target); 6] = [
    ("x86_64-unknown-linux-musl", Target::LinuxX64),
    ("aarch64-unknown-linux-musl", Target::LinuxArm64),
    ("x86_64-apple-darwin", Target::MacX64),
    ("aarch64-apple-darwin", Target::MacArm64),
    ("x86_64-pc-windows-msvc", Target::WindowsX64),
    ("aarch64-pc-windows-msvc", Target::WindowsArm64),
];

impl Target {
    /// Resolves a target from its exact Rust target triple.
    pub fn from_triple(triple: &str) -> Option<Self> {
        TARGET_TRIPLES
            .iter()
            .find(|(name, _)| *name == triple)
            .map(|(_, target)| *target)
    }

    /// Returns the Rust target triple used in asset filenames.
    pub fn triple(self) -> &'static str {
        match self {
            Self::LinuxX64 => "x86_64-unknown-linux-musl",
            Self::LinuxArm64 => "aarch64-unknown-linux-musl",
            Self::MacX64 => "x86_64-apple-darwin",
            Self::MacArm64 => "aarch64-apple-darwin",
            Self::WindowsX64 => "x86_64-pc-windows-msvc",
            Self::WindowsArm64 => "aarch64-pc-windows-msvc",
        }
    }

    /// Archive format for this target.
    pub fn archive_kind(self) -> ArchiveKind {
        match self {
            Self::WindowsX64 | Self::WindowsArm64 => ArchiveKind::Zip,
            Self::LinuxX64 | Self::LinuxArm64 | Self::MacX64 | Self::MacArm64 => ArchiveKind::TarGz,
        }
    }

    /// Canonical archive filename: `skill-issue-<ver>-<triple>.<ext>`.
    pub fn archive_name(self, version: &Version) -> String {
        let ext = match self.archive_kind() {
            ArchiveKind::TarGz => "tar.gz",
            ArchiveKind::Zip => "zip",
        };
        format!("skill-issue-{version}-{}.{ext}", self.triple())
    }

    /// Executable filename contained in the archive.
    pub fn binary_name(self) -> &'static str {
        match self.archive_kind() {
            ArchiveKind::TarGz => "skill-issue",
            ArchiveKind::Zip => "skill-issue.exe",
        }
    }
}

/// Parses a lowercase 64-hex-char SHA-256 digest for exact asset name `asset`.
pub fn checksum_of(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.split_once(char::is_whitespace)?;
        let clean_name = name.trim_start().trim_start_matches('*');
        let valid = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        (clean_name == asset && valid).then(|| hash.to_ascii_lowercase())
    })
}
