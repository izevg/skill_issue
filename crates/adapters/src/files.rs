use std::{fs, io, path::Path};

#[cfg(unix)]
pub(crate) fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) use sync_directory_metadata as sync_directory;

#[cfg(not(unix))]
pub(crate) fn sync_directory_metadata(path: &Path) -> io::Result<()> {
    fs::metadata(path).map(|_| ())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn directory_sync_reports_a_missing_path() -> io::Result<()> {
        // Arrange
        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("absent");
        // Act
        let result = sync_directory(&missing);
        // Assert
        assert_eq!(
            result.map_err(|error| error.kind()),
            Err(io::ErrorKind::NotFound)
        );
        Ok(())
    }
}
