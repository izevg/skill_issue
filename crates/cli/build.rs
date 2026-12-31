use std::env;

fn main() -> Result<(), env::VarError> {
    let target = env::var("TARGET")?;
    let version = match env::var("SKILL_ISSUE_RELEASE_VERSION") {
        Ok(version) => version,
        Err(env::VarError::NotPresent) => env::var("CARGO_PKG_VERSION")?,
        Err(error) => return Err(error),
    };
    println!("cargo:rerun-if-env-changed=SKILL_ISSUE_RELEASE_VERSION");
    println!("cargo:rustc-env=SKILL_ISSUE_TARGET={target}");
    println!("cargo:rustc-env=SKILL_ISSUE_VERSION={version}");
    Ok(())
}
