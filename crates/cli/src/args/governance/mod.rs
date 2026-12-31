//! CLI argument definitions for local governance (`library aliases` / `overlay`).

use std::path::PathBuf;

use clap::{Args, Subcommand};

#[derive(Args)]
pub(crate) struct AliasEntryArgs {
    #[arg(long)]
    pub namespace: String,
    #[arg(long)]
    pub skill: String,
    #[arg(long = "alias", required = true)]
    pub aliases: Vec<String>,
    #[arg(long = "role")]
    pub roles: Vec<String>,
    #[arg(long)]
    pub domain: Option<String>,
    #[arg(long)]
    pub expected_text_digest: Option<String>,
}

#[derive(Subcommand)]
pub(crate) enum AliasesAction {
    Status {
        #[arg(long)]
        json: bool,
    },
    Plan {
        #[command(flatten)]
        entry: AliasEntryArgs,
        #[arg(long)]
        json: bool,
    },
    Apply {
        #[command(flatten)]
        entry: AliasEntryArgs,
        #[arg(long)]
        plan_id: String,
        #[arg(long)]
        expect_sha256: String,
        #[arg(long)]
        confirm_maintenance: bool,
        #[arg(long)]
        json: bool,
    },
    Rollback {
        #[arg(long)]
        backup_id: Option<String>,
        #[arg(long)]
        confirm_maintenance: bool,
        #[arg(long)]
        json: bool,
    },
    Export {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Import {
        #[arg(long)]
        file: PathBuf,
        #[arg(long, group = "import_mode", required_unless_present = "apply")]
        plan: bool,
        #[arg(long, group = "import_mode", requires_all = ["plan_id", "expect_sha256"])]
        apply: bool,
        #[arg(long, requires = "apply")]
        plan_id: Option<String>,
        #[arg(long, requires = "apply")]
        expect_sha256: Option<String>,
        #[arg(long)]
        confirm_maintenance: bool,
        #[arg(long)]
        json: bool,
    },
}
