mod admin;
mod governance;
mod host;
mod maintenance;
mod skills;
#[cfg(test)]
mod tests;

use crate::{
    args::Command,
    output::{Failure, ResultOutput},
    runtime::Local,
};

pub(crate) use admin::{breaker_label, doctor, index_refresh, index_status, session_status};
pub(crate) use governance::{audit_report_json, skill_governance_fields};
pub(crate) use host::{hook, mcp};
pub(crate) use maintenance::ui_installer;
pub(crate) use skills::{issue_json, load_from, repair};

pub(crate) fn run(command: Command) -> Result<ResultOutput, Failure> {
    match command {
        Command::Setup(args) => maintenance::setup(args),
        Command::Uninstall(args) => maintenance::uninstall(args),
        Command::Library { action } => maintenance::library(action),
        Command::Plugin { target } => maintenance::plugin(target),
        Command::Skills { action } => skills::run(action),
        Command::Session { action } => admin::session(action),
        Command::Doctor(args) => admin::doctor_command(args),
        Command::Index { action } => admin::index(action),
        command => housekeeping(command, Local::discover),
    }
}

fn housekeeping(
    command: Command,
    discover_local: impl FnOnce() -> Result<Local, Failure>,
) -> Result<ResultOutput, Failure> {
    match command {
        Command::Backups { .. } => admin::backups(),
        Command::Cache { action } => admin::cache(action),
        Command::Update(args) => host::update(&discover_local()?, args),
        _ => Err(Failure::usage("Command must use its protocol stream")),
    }
}
