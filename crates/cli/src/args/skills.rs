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
    #[arg(long, value_parser = clap::value_parser!(u32).range(1024..=262_144))]
    pub max_bytes: Option<u32>,
    #[arg(long)]
    pub expected_fingerprint: Option<String>,
}

impl Window {
    pub fn validate(&self, cap: u32) -> Result<(), crate::output::Failure> {
        if self
            .max_bytes
            .is_some_and(|bytes| !(1024..=cap).contains(&bytes))
            || self
                .expected_fingerprint
                .as_deref()
                .is_some_and(|digest| !valid_fingerprint(digest))
            || (self.offset_bytes > 0 && self.expected_fingerprint.is_none())
        {
            return Err(crate::output::Failure::usage(
                "Invalid content window or fingerprint",
            ));
        }
        Ok(())
    }
}

fn valid_fingerprint(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[derive(Subcommand)]
pub(crate) enum Skills {
    Lookup {
        query: String,
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=25))]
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
        #[arg(long)]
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
    pub json: bool,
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
    #[arg(long = "add-keyword", conflicts_with = "set_keywords")]
    pub add_keyword: Vec<String>,
    #[arg(
        long = "set-keywords",
        value_delimiter = ',',
        conflicts_with = "add_keyword"
    )]
    pub set_keywords: Option<Vec<String>>,
}

impl Repair {
    pub(crate) fn plan_for(root: String, skill: String, keywords: Option<Vec<String>>) -> Self {
        Self {
            json: true,
            root,
            skill,
            plan: true,
            apply: false,
            rollback: false,
            plan_id: None,
            expect_sha256: None,
            backup_id: None,
            confirm_maintenance: false,
            add_keyword: Vec::new(),
            set_keywords: keywords,
        }
    }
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
