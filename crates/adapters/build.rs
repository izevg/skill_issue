fn main() {
    if let Ok(target) = std::env::var("TARGET") {
        println!("cargo:rustc-env=SKILL_ISSUE_TARGET={target}");
    }
}
