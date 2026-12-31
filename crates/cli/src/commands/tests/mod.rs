use std::{fs, path::Path};

use serde_json::Value;
use skill_issue_adapters::config::{AppPaths, CentralConfig};
use skill_issue_setup::Env;

use crate::{
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime},
};

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn checked<T>(result: Result<T, Failure>) -> TestResult<T> {
    result.map_err(|err| err.envelope.to_string().into())
}

pub(super) fn report(output: ResultOutput) -> TestResult<Value> {
    match output {
        ResultOutput::Report(value) => Ok(value),
        _ => Err("Expected a command report".into()),
    }
}

pub(super) fn runtime(base: &Path) -> TestResult<Runtime> {
    checked(Runtime::open(local(base)?))
}

fn local(base: &Path) -> TestResult<Local> {
    let base = dunce::canonicalize(base)?;
    let paths = AppPaths {
        config_file: base.join("config/config.toml"),
        aliases_file: base.join("config/aliases.toml"),
        state_db: base.join("data/state.db"),
        data_dir: base.join("data"),
        backups_dir: base.join("data/backups"),
        cache_dir: base.join("cache"),
        global_skill_root: base.join(".agents"),
    };
    fs::create_dir_all(&paths.data_dir)?;
    fs::create_dir_all(&paths.global_skill_root)?;
    let config = CentralConfig::new(&paths.config_file).with_operator_home(&base);
    Ok(Local { paths, config })
}

pub(super) fn setup_env(base: &Path) -> Env {
    Env {
        home: Some(base.join("home")),
        data_dir: Some(base.join("data")),
        ..Env::default()
    }
}

#[test]
fn update_command_reports_that_checks_are_disabled() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let local = local(temp.path())?;
    fs::create_dir(temp.path().join("config"))?;
    fs::write(&local.paths.config_file, "[update]\ncheck = false\n")?;
    let command = super::Command::Update(crate::args::Update {
        check: true,
        background: false,
    });

    // Act
    let output = checked(super::housekeeping(command, || Ok(local)))?;
    let value = report(output)?;

    // Assert
    assert_eq!(
        value,
        serde_json::json!({"schema_version":"1","outcome":"Disabled"})
    );
    Ok(())
}
