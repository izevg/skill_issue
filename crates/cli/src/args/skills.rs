use clap::{Args, Subcommand};
use skill_issue_harness::HarnessId;

use super::harness;

#[derive(Args)]
pub(crate) struct Binding {
    #[arg(long, value_parser = harness, requires = "session")]
    pub harness: Option<HarnessId>,
    #[arg(long, requires = "harness")]
    pub session: Option<String>,
}

#[derive(Args, Default)]
pub(crate) struct Window {
    #[arg(long, default_value_t)]
    pub offset_bytes: usize,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub max_bytes: Option<u32>,
    #[arg(long)]
    pub expected_fingerprint: Option<String>,
}

#[derive(Subcommand)]
pub(crate) enum Skills {
    Lookup {
        query: String,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=25))]
        limit: u32,
        #[arg(long)]
        offline: bool,
        #[arg(long, default_value = "true", default_missing_value = "true", num_args = 0..=1, require_equals = true)]
        include_delivered: bool,
        #[command(flatten)]
        binding: Binding,
        #[arg(long)]
        json: bool,
    },
    Load {
        skill_id: String,
        #[command(flatten)]
        window: Window,
        #[command(flatten)]
        binding: Binding,
        #[arg(long)]
        json: bool,
    },
    Resource {
        skill_id: String,
        #[arg(long, conflicts_with = "section")]
        path: Option<String>,
        #[arg(long)]
        section: Option<String>,
        #[command(flatten)]
        window: Window,
        #[arg(long)]
        json: bool,
    },
    Validate {
        #[arg(long)]
        json: bool,
    },
    Repair(Repair),
}

#[derive(Args)]
#[group(id = "repair_options", multiple = true)]
pub(crate) struct Repair {
    #[arg(long)]
    pub root: String,
    #[arg(long)]
    pub skill: String,
    #[arg(long, group = "repair_mode", required_unless_present_any = ["apply", "rollback"])]
    pub plan: bool,
    #[arg(long, group = "repair_mode", requires_all = ["plan_id", "expect_sha256"])]
    pub apply: bool,
    #[arg(long, group = "repair_mode")]
    pub rollback: bool,
    #[arg(long, requires = "apply")]
    pub plan_id: Option<String>,
    #[arg(long, requires = "apply")]
    pub expect_sha256: Option<String>,
    #[arg(long, requires = "rollback")]
    pub backup_id: Option<String>,
    #[arg(long)]
    pub confirm_maintenance: bool,
}

#[derive(Subcommand)]
pub(crate) enum Session {
    Status {
        #[command(flatten)]
        binding: Binding,
        #[arg(long, conflicts_with = "Binding")]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    Prune {
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        older_than_days: Option<u32>,
    },
}
