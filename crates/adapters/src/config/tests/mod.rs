use std::{path::Path, process::Command};

use super::*;

mod paths;

#[test]
fn an_absolute_dotfile_is_not_a_central_config() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let config = CentralConfig::new(dir.path().join(".config.toml"));
    // Act
    let result = config.load_global_config();
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[cfg(unix)]
#[test]
fn non_directory_ancestors_are_io_errors_for_config_and_global_library()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let file = tempfile::NamedTempFile::new()?;
    let config =
        CentralConfig::new(file.path().join("config.toml")).with_operator_home(file.path());
    // Act
    let result = config.load_global_config();
    let readiness = config.global_skill_root_present();
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    assert!(matches!(readiness, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[cfg(unix)]
#[test]
fn central_config_reports_failure_to_inspect_the_repository_marker()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let parent = tempfile::NamedTempFile::new()?;
    let config = parent.path().join("config.toml");
    // Act
    let result = read_settings(&config);
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(detail))
        if detail.starts_with("Cannot inspect repository marker")));
    Ok(())
}

#[test]
fn scorer_accepts_inclusive_state_ema_and_timeout_limits() {
    // Arrange
    let state = 1_000;
    let ema = 10_000;
    // Act
    let result = validate_scorer_bounds(state, 1, ema, 250, 1);
    // Assert
    assert!(result.is_ok());
}

#[test]
fn scorer_rejects_each_out_of_range_setting_independently() {
    // Arrange
    let cases = [
        (999, 1, 0, 250, 1),
        (1000, 0, 0, 250, 1),
        (1000, 1, 10001, 250, 1),
        (1000, 1, 0, 249, 1),
        (1000, 1, 0, 250, 0),
    ];
    // Act
    let results = cases.map(|(state, shortlist, ema, hook, pull)| {
        validate_scorer_bounds(state, shortlist, ema, hook, pull)
    });
    // Assert
    assert!(
        results
            .into_iter()
            .all(|result| matches!(result, Err(ApplicationError::InvalidArgs(_))))
    );
}

#[test]
fn paths_keep_custom_overlay_separate_from_the_main_config()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let paths = paths::layout(dir.path());
    let names = ["custom.toml", "config.toml", "dir/aliases.toml"];
    // Act
    let results = names.map(|name| {
        paths.overlay_store(&AliasOverlayConfig {
            enabled: true,
            file: Some(name.into()),
        })
    });
    // Assert
    let [custom, main, nested] = results;
    let store = custom?;
    use skill_issue_application::ports::AliasOverlayStorePort;
    assert_eq!(
        Path::new(store.overlay_path()),
        dir.path().join("custom.toml")
    );
    assert!(matches!(main, Err(ApplicationError::InvalidArgs(_))));
    assert!(matches!(nested, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[test]
fn update_opt_out_respects_explicit_environment_values() -> std::io::Result<()> {
    // Arrange
    let executable = env::current_exe()?;
    let check = |setting: &str, expected: &str| {
        Command::new(&executable)
            .args([
                "--exact",
                "config::tests::update_opt_out_child",
                "--ignored",
            ])
            .env("SKILL_ISSUE_NO_UPDATE", setting)
            .env("EXPECTED_UPDATE_OPT_OUT", expected)
            .output()
    };
    // Act
    let results = [check("yes", "true")?, check("  Off  ", "false")?];
    // Assert
    assert!(
        results.iter().all(|output| output.status.success()),
        "{results:?}"
    );
    Ok(())
}

#[test]
#[ignore = "launched in an isolated environment by update_opt_out_respects_explicit_environment_values"]
fn update_opt_out_child() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let expected = env::var("EXPECTED_UPDATE_OPT_OUT")? == "true";
    // Act
    let actual = update_opt_out();
    // Assert
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn library_root_keeps_its_valid_portable_namespace() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let home = tempfile::tempdir()?;
    let raw = format!(
        "[[roots]]\npath = {}\nscope_kind = 'extra'\nportable_namespace = 'team'\n",
        serde_json::to_string(&home.path())?
    );
    let config = home.path().join("config.toml");
    fs::write(&config, raw)?;
    // Act
    let loaded = CentralConfig::new(config).load_global_config();
    // Assert
    let roots = loaded?.extra_roots;
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].portable_namespace.as_deref(), Some("team"));
    Ok(())
}
