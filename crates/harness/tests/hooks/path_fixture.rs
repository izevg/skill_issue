use std::path::PathBuf;

#[cfg(windows)]
const DRIVE: &str = "C:";
#[cfg(not(windows))]
const DRIVE: &str = "";

pub fn native_frame(json: &str) -> String {
    json.replace("\"/", &format!("\"{DRIVE}/"))
}

pub fn native_path(path: &str) -> PathBuf {
    PathBuf::from(format!("{DRIVE}{path}"))
}
