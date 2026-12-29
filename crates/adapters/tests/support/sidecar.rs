use std::{fs, io, path::Path};

pub(super) fn read_if_present(database: &Path, suffix: &str) -> io::Result<Vec<u8>> {
    let mut path = database.as_os_str().to_owned();
    path.push(suffix);
    match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        result => result,
    }
}
