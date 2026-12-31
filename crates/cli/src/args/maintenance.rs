use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};
use skill_issue_harness::HarnessId;
use skill_issue_setup::Scope;

use super::{AliasesAction, harness};

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ScopeArg {
    User,
    Project,
}

impl From<ScopeArg> for Scope {
    fn from(scope: ScopeArg) -> Self {
        match scope {
            ScopeArg::User => Self::User,
            ScopeArg::Project => Self::Project,
        }
    }
}

#[derive(Args)]
pub(crate) struct Guard {
    #[arg(long, group = "write_mode")]
    pub dry_run: bool,
    #[arg(long, group = "write_mode")]
    pub plan: bool,
    #[arg(long, group = "write_mode", requires_all = ["plan_id", "expect_sha256"])]
    pub apply: bool,
    #[arg(long, requires = "apply")]
    pub plan_id: Option<String>,
    #[arg(long, requires = "apply")]
    pub expect_sha256: Option<String>,
    #[arg(long)]
    pub confirm_maintenance: bool,
}

#[derive(Args)]
pub(crate) struct Setup {
    #[arg(value_parser = harness, required_unless_present = "detect")]
    pub harness: Option<HarnessId>,
    #[arg(long)]
    pub scope: Option<ScopeArg>,
    #[arg(long, conflicts_with = "write_mode")]
    pub detect: bool,
    #[command(flatten)]
    pub guard: Guard,
    #[arg(long)]
    pub command: Option<String>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args)]
pub(crate) struct Uninstall {
    #[arg(value_parser = harness, required_unless_present = "all", conflicts_with = "all")]
    pub harness: Option<HarnessId>,
    #[arg(long)]
    pub all: bool,
    #[arg(long)]
    pub scope: Option<ScopeArg>,
    #[command(flatten)]
    pub guard: Guard,
    #[arg(long)]
    pub force: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand)]
pub(crate) enum Library {
    Isolate {
        #[arg(value_parser = harness)]
        harness: HarnessId,
        #[arg(long)]
        scope: Option<ScopeArg>,
        #[command(flatten)]
        guard: Guard,
    },
    Restore {
        #[arg(long)]
        backup_id: String,
        #[arg(long)]
        confirm_maintenance: bool,
    },
    Audit {
        #[arg(long)]
        project_root: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    #[command(visible_alias = "overlay")]
    Aliases {
        #[command(subcommand)]
        action: AliasesAction,
    },
}

#[derive(Subcommand)]
pub(crate) enum Cache {
    Clear {
        #[arg(long, group = "cache_target")]
        mutants: bool,
        #[arg(long, group = "cache_target")]
        scorer: bool,
        #[arg(long, group = "cache_target")]
        project_ctx: bool,
        #[arg(long, group = "cache_target")]
        all: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum Backups {
    Prune,
}

#[derive(Subcommand)]
pub(crate) enum Plugin {
    Orca {
        #[arg(long)]
        out: PathBuf,
    },
    Vscode {
        #[arg(long)]
        out: PathBuf,
    },
}
