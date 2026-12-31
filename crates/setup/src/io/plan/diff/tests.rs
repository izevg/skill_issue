use std::path::Path;

use super::unified;

#[test]
fn unified_diff_reports_binary_when_either_side_contains_nul() {
    // Arrange
    let path = Path::new("/tmp/config.json");

    // Act
    let nul_before = unified(path, Some(b"a\0b"), Some(b"clean\n"));
    let nul_after = unified(path, Some(b"clean\n"), Some(b"a\0b"));

    // Assert
    assert_eq!(
        nul_before,
        "--- /tmp/config.json\n+++ /tmp/config.json\nBinary files differ\n"
    );
    assert_eq!(
        nul_after,
        "--- /tmp/config.json\n+++ /tmp/config.json\nBinary files differ\n"
    );
}

#[test]
fn unified_diff_formats_create_and_delete_headers_with_dev_null() {
    // Arrange
    let path = Path::new("/tmp/settings.json");

    // Act
    let created = unified(path, None, Some(b"{}\n"));
    let deleted = unified(path, Some(b"{}\n"), None);

    // Assert
    assert!(created.starts_with("--- /dev/null\n+++ /tmp/settings.json\n"));
    assert!(deleted.starts_with("--- /tmp/settings.json\n+++ /dev/null\n"));
    assert!(!created.contains("No newline at end of file"));
}

#[test]
fn unified_diff_trims_shared_trailing_lines_and_marks_missing_final_newline() {
    // Arrange
    let path = Path::new("/tmp/config.toml");
    let before = b"head = 1\nold = 2\ntail = 3";
    let after = b"head = 1\nnew = 2\ntail = 3";

    // Act
    let middle_change = unified(path, Some(before), Some(after));
    let no_newline = unified(path, Some(b"alpha"), Some(b"beta\n"));

    // Assert
    assert_eq!(
        middle_change,
        "--- /tmp/config.toml\n+++ /tmp/config.toml\n@@ -2,1 +2,1 @@\n-old = 2\n+new = 2\n"
    );
    assert!(no_newline.contains("-alpha\n\\ No newline at end of file\n"));
    assert!(!no_newline.contains("+beta\n\\ No newline at end of file\n"));
}
