use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Primitive {
    Noul,
    Choice,
}

#[derive(Args, Default)]
pub(crate) struct Doctor {
    #[arg(long)]
    pub json: bool,
    #[arg(long)]
    pub strict: bool,
    #[arg(long)]
    pub probe_scorer: bool,
    #[arg(long)]
    pub probe_mode: Option<Primitive>,
}

#[derive(Subcommand)]
pub(crate) enum Index {
    Refresh {
        #[arg(long)]
        full: bool,
        #[arg(long)]
        json: bool,
    },
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
pub(crate) struct Update {
    #[arg(long, conflicts_with = "background")]
    pub check: bool,
    #[arg(long)]
    pub background: bool,
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "snake_case")]
pub(crate) enum ReplayMode {
    BaselinePush,
    BaselineSearch,
    Hybrid,
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub(crate) struct Eval {
    #[command(subcommand)]
    pub action: Option<EvalAction>,
    #[arg(long, required = true)]
    pub cases: Option<PathBuf>,
    #[arg(long, required = true)]
    pub mode: Option<ReplayMode>,
    #[arg(long)]
    pub offline: bool,
    #[arg(long)]
    pub jsonl: bool,
}

#[derive(Subcommand)]
pub(crate) enum EvalAction {
    Parity(Parity),
}

#[derive(Args)]
pub(crate) struct Parity {
    #[arg(long)]
    pub fixtures: PathBuf,
    #[arg(long, conflicts_with_all = ["endpoint_a", "endpoint_b"])]
    pub offline_stub: bool,
    #[arg(long, required_unless_present = "offline_stub")]
    pub endpoint_a: Option<String>,
    #[arg(long, required_unless_present = "offline_stub")]
    pub endpoint_b: Option<String>,
    #[arg(long)]
    pub revision_map: Option<PathBuf>,
    #[arg(long, value_delimiter = ',', default_value = "noul,choice")]
    pub modes: Vec<Primitive>,
    #[arg(long)]
    pub thresholds_a: Option<String>,
    #[arg(long)]
    pub thresholds_b: Option<String>,
    #[arg(
        long,
        required_unless_present = "cost_report_only",
        conflicts_with = "cost_report_only"
    )]
    pub max_cost_usd_per_1k: Option<f64>,
    #[arg(long)]
    pub cost_report_only: bool,
    #[arg(long)]
    pub out: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct Ui {
    #[arg(long, default_value_t = skill_issue_setup::DEFAULT_T3_PORT)]
    pub port: u16,
    #[arg(long, conflicts_with = "installer")]
    pub open: bool,
    #[arg(long, conflicts_with = "installer")]
    pub json_ready: bool,
    #[arg(long, group = "installer")]
    pub install_t3: bool,
    #[arg(long, group = "installer")]
    pub print_t3_json: bool,
    #[arg(long, group = "installer")]
    pub install_vscode: bool,
    #[arg(long, group = "installer")]
    pub install_cursor: bool,
}
