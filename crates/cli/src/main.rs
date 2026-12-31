#![forbid(unsafe_code)]

mod args;
mod commands;
mod eval;
mod output;
mod project;
mod runtime;
mod ui;

use std::{env, io, process::ExitCode};

use clap::{Parser, error::ErrorKind};

use crate::{
    args::{Cli, Command},
    output::{Carrier, Failure},
};

const VERSION: &str = env!("SKILL_ISSUE_VERSION");
const TARGET: &str = env!("SKILL_ISSUE_TARGET");

fn main() -> ExitCode {
    let argv: Vec<_> = env::args_os().collect();
    let carrier = Carrier::detect(&argv[1..]);
    let result = match Cli::try_parse_from(argv) {
        Ok(Cli {
            command: Command::Hook { harness },
        }) => {
            return commands::hook(harness)
                .map_or_else(|error| Carrier::Hook.report(&error), |()| ExitCode::SUCCESS);
        }
        Ok(cli) => dispatch(cli.command, carrier),
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            output::write(io::stdout().lock(), &error.to_string()).map_err(Failure::from)
        }
        Err(_) => Err(Failure::usage(
            "Invalid command or arguments. See skill-issue --help.",
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => carrier.report(&error),
    }
}

fn dispatch(command: Command, carrier: Carrier) -> Result<(), Failure> {
    match command {
        Command::Mcp => commands::mcp(),
        Command::Eval(args) => eval::run(args, carrier),
        Command::Ui(args) => ui::start(args),
        command => carrier.emit(commands::run(command)?),
    }
}
