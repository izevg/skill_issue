use std::fs::{self, File, Metadata, Permissions};
use std::io::Read;
use std::path::Path;

use super::{image, metadata};
use crate::{Result, SetupError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::io) struct Identity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(not(unix))]
    created: std::time::SystemTime,
}

impl Identity {
    pub(in crate::io) fn from_metadata(_path: &Path, metadata: &Metadata) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            identity_from_created(_path, metadata)
        }
    }

    pub(in crate::io) fn directory(path: &Path) -> Result<Self> {
        let entry = fs::symlink_metadata(path).map_err(|error| SetupError::io(path, error))?;
        if !entry.is_dir() {
            return Err(SetupError::InvalidFileType(path.into()));
        }
        Self::from_metadata(path, &entry)
    }
}

#[cfg(not(unix))]
fn identity_from_created(path: &Path, metadata: &Metadata) -> Result<Identity> {
    Ok(Identity {
        created: metadata
            .created()
            .map_err(|error| SetupError::io(path, error))?,
    })
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Snapshot {
    pub(crate) bytes: Option<Vec<u8>>,
    pub(in crate::io) permissions: Option<Permissions>,
    pub(in crate::io) identity: Option<Identity>,
}

impl Snapshot {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let Some(entry) = metadata(path)? else {
            return Ok(Self::default());
        };
        if !entry.is_file() {
            return Err(SetupError::InvalidFileType(path.into()));
        }
        Self::read_regular(path, &entry)
    }

    fn read_regular(path: &Path, entry: &Metadata) -> Result<Self> {
        let mut file = File::open(path).map_err(|error| SetupError::io(path, error))?;
        let handle = file
            .metadata()
            .map_err(|error| SetupError::io(path, error))?;
        let identity = Identity::from_metadata(path, &handle)?;
        if !handle.is_file() || identity != Identity::from_metadata(path, entry)? {
            return Err(SetupError::InvalidFileType(path.into()));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|error| SetupError::io(path, error))?;
        Ok(Self {
            bytes: Some(bytes),
            permissions: Some(handle.permissions()),
            identity: Some(identity),
        })
    }

    pub(crate) fn text(&self, path: &Path) -> Result<Option<&str>> {
        self.bytes
            .as_deref()
            .map(|bytes| std::str::from_utf8(bytes).map_err(|error| SetupError::parse(path, error)))
            .transpose()
    }

    pub(crate) fn image(&self) -> String {
        image(self.bytes.as_deref())
    }

    pub(in crate::io) fn verify(&self, path: &Path) -> Result<()> {
        let live = Self::read(path)?;
        if self.identity != live.identity
            || self.bytes != live.bytes
            || self.permissions != live.permissions
        {
            return Err(SetupError::PreImage {
                path: path.into(),
                expected: self.image(),
                actual: live.image(),
            });
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn snapshot_rejects_a_regular_file_replaced_after_inspection()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        // Arrange
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("config.json");
        let replacement = directory.path().join("replacement.json");
        fs::write(&path, b"original")?;
        fs::write(&replacement, b"replacement")?;
        let entry = fs::symlink_metadata(&path)?;
        fs::rename(replacement, &path)?;

        // Act
        let result = Snapshot::read_regular(&path, &entry);

        // Assert
        assert!(matches!(result, Err(SetupError::InvalidFileType(rejected)) if rejected == path));
        Ok(())
    }
}
