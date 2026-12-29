mod admin;
mod maintenance;
mod skills;

use clap::{Parser, Subcommand};
use skill_issue_harness::HarnessId;

pub(crate) use admin::*;
pub(crate) use maintenance::*;
pub(crate) use skills::*;

#[derive(Parser)]
#[command(name = "skill-issue", version = crate::VERSION, about = "Discover and deliver agent skills")]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    Setup(Setup),
    Uninstall(Uninstall),
    Doctor(Doctor),
    Hook {
        #[arg(value_parser = harness)]
        harness: HarnessId,
    },
    Mcp {
        #[arg(long)]
        json: bool,
    },
    Index {
        #[command(subcommand)]
        action: Index,
    },
    Library {
        #[command(subcommand)]
        action: Library,
    },
    Cache {
        #[command(subcommand)]
        action: Cache,
    },
    Skills {
        #[command(subcommand)]
        action: Skills,
    },
    Backups {
        #[command(subcommand)]
        action: Backups,
    },
    Session {
        #[command(subcommand)]
        action: Session,
    },
    Update(Update),
    Plugin {
        #[command(subcommand)]
        target: Plugin,
    },
    Eval(Eval),
    Ui(Ui),
}

pub(super) fn harness(value: &str) -> Result<HarnessId, &'static str> {
    HarnessId::from_slug(value).ok_or("unknown harness")
}
