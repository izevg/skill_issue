use std::path::PathBuf;

use skill_issue_setup::Env;

#[test]
fn env_from_process_reads_non_empty_home_and_derives_data_dir() {
    // Arrange
    let expected_home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(PathBuf::from);

    // Act
    let env = Env::from_process();

    // Assert
    assert!(expected_home.is_some());
    assert_eq!(env.home, expected_home);
    assert!(env.data_dir.is_some());
}
