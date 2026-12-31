#![cfg(unix)]

mod cli;
mod http;
mod r2;
mod revision;

use std::{fs, path::PathBuf};

use super::support::{Sandbox, TestResult};

fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut out = String::from("sha256:");
    for byte in Sha256::digest(bytes) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(super) fn configure_foreign_project(
    sandbox: &Sandbox,
    namespace: Option<&str>,
) -> TestResult<(PathBuf, String)> {
    let foreign_proj = sandbox.path().join("foreign-proj");
    let foreign_skills = sandbox.path().join("foreign-skills");
    fs::create_dir_all(&foreign_proj)?;
    fs::create_dir_all(&foreign_skills)?;
    let proj_canon = dunce::canonicalize(&foreign_proj)?;
    let skills_canon = dunce::canonicalize(&foreign_skills)?;
    let ns_line =
        namespace.map_or_else(String::new, |ns| format!("portable_namespace = \"{ns}\"\n"));
    let cfg = format!(
        "[aliases]\nenabled = true\n\n[projects.\"{}\"]\n[[projects.\"{}\".roots]]\npath = \"{}\"\nscope_kind = \"project\"\n{ns_line}",
        proj_canon.display(),
        proj_canon.display(),
        skills_canon.display(),
    );
    sandbox.write("config/skill-issue/config.toml", &cfg)?;
    Ok((proj_canon, cfg))
}
