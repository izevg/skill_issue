use skill_issue_domain::update::{ArchiveKind, Target, Version, VersionError, checksum_of};

#[test]
fn valid_single_checksum_row_parses_lowercase_hex() {
    // Arrange
    let digest = "A".repeat(64);
    let sums = format!("{digest}  skill-issue-0.1.0-aarch64-apple-darwin.tar.gz\n");

    // Act
    let parsed = checksum_of(&sums, "skill-issue-0.1.0-aarch64-apple-darwin.tar.gz");

    // Assert
    assert_eq!(parsed, Some("a".repeat(64)));
}

#[test]
fn duplicate_checksum_rows_for_same_asset_are_rejected() {
    // Arrange
    let d1 = "a".repeat(64);
    let d2 = "b".repeat(64);
    let sums = format!(
        "{d1}  skill-issue-0.1.0-x86_64-unknown-linux-musl.tar.gz\n\
         {d2}  skill-issue-0.1.0-x86_64-unknown-linux-musl.tar.gz\n"
    );

    // Act
    let parsed = checksum_of(&sums, "skill-issue-0.1.0-x86_64-unknown-linux-musl.tar.gz");

    // Assert
    assert_eq!(parsed, None);
}

#[test]
fn single_space_separator_is_rejected() {
    // Arrange
    let digest = "a".repeat(64);
    let sums = format!("{digest} skill-issue-0.1.0-aarch64-apple-darwin.tar.gz\n");

    // Act
    let parsed = checksum_of(&sums, "skill-issue-0.1.0-aarch64-apple-darwin.tar.gz");

    // Assert
    assert_eq!(parsed, None);
}

#[test]
fn windows_target_uses_zip_archive_name() -> Result<(), VersionError> {
    // Arrange
    let ver = Version::parse("v0.1.0")?;

    // Act
    let kind = Target::WindowsX64.archive_kind();
    let name = Target::WindowsX64.archive_name(&ver);

    // Assert
    assert_eq!(kind, ArchiveKind::Zip);
    assert_eq!(name, "skill-issue-0.1.0-x86_64-pc-windows-msvc.zip");
    Ok(())
}

#[test]
fn checksum_rejects_utf8_scalar_crossing_the_digest_boundary() {
    // Arrange
    let asset = "skill-issue-0.1.0-aarch64-apple-darwin.tar.gz";
    let sums = format!("{}\u{e9}  {asset}\n", "a".repeat(63));

    // Act
    let result = checksum_of(&sums, asset);

    // Assert
    assert_eq!(result, None);
}

#[test]
fn release_triples_resolve_to_their_original_assets() {
    // Arrange
    let releases = [
        ("x86_64-unknown-linux-musl", Target::LinuxX64),
        ("aarch64-unknown-linux-musl", Target::LinuxArm64),
        ("x86_64-apple-darwin", Target::MacX64),
        ("aarch64-apple-darwin", Target::MacArm64),
        ("x86_64-pc-windows-msvc", Target::WindowsX64),
        ("aarch64-pc-windows-msvc", Target::WindowsArm64),
    ];

    // Act
    let resolved = releases.map(|(triple, _)| Target::from_triple(triple));

    // Assert
    for ((triple, expected), actual) in releases.into_iter().zip(resolved) {
        assert_eq!(actual, Some(expected));
        assert_eq!(expected.triple(), triple);
    }
}

#[test]
fn gnu_linux_hosts_resolve_to_static_musl_assets() {
    // Arrange
    let hosts = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"];

    // Act
    let resolved = hosts.map(|host| Target::from_triple(host).map(|t| (t, t.triple())));

    // Assert
    assert_eq!(
        resolved,
        [
            Some((Target::LinuxX64, "x86_64-unknown-linux-musl")),
            Some((Target::LinuxArm64, "aarch64-unknown-linux-musl")),
        ]
    );
}

#[test]
fn unsupported_host_has_no_release_target() {
    // Arrange
    let host = "riscv64gc-unknown-linux-gnu";

    // Act
    let target = Target::from_triple(host);

    // Assert
    assert_eq!(target, None);
}
