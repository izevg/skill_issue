use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{PayloadError, SessionHint};

fn absolute(path: &str, cwd: Option<&str>) -> Result<PathBuf, PayloadError> {
    if path.is_empty() || path.contains('\0') {
        return Err(PayloadError::InvalidPath);
    }
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    cwd.map(Path::new)
        .filter(|cwd| cwd.is_absolute())
        .map(|cwd| cwd.join(path))
        .ok_or(PayloadError::InvalidField("absolute cwd"))
}

/// Resolves the existing directory prefix, keeping the unresolved suffix intact.
pub fn canonical_dir(path: &str, cwd: Option<&str>) -> Result<String, PayloadError> {
    let absolute = absolute(path, cwd)?;
    for prefix in absolute.ancestors() {
        match std::fs::metadata(prefix) {
            Ok(metadata) if metadata.is_dir() => {
                let resolved =
                    dunce::canonicalize(prefix).map_err(|_| PayloadError::InvalidPath)?;
                let suffix = absolute
                    .strip_prefix(prefix)
                    .map_err(|_| PayloadError::InvalidPath)?;
                return utf8(resolved.join(suffix));
            }
            Ok(_) => continue,
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                continue;
            }
            Err(_) => return Err(PayloadError::InvalidPath),
        }
    }
    Err(PayloadError::InvalidPath)
}

/// Canonicalizes a file's parent while preserving its leaf, including a symlink.
pub fn canonical_file(path: &str, cwd: Option<&str>) -> Result<String, PayloadError> {
    let absolute = absolute(path, cwd)?;
    let parent = absolute
        .parent()
        .and_then(Path::to_str)
        .ok_or(PayloadError::InvalidPath)?;
    let leaf = absolute.file_name().ok_or(PayloadError::InvalidPath)?;
    utf8(Path::new(&canonical_dir(parent, None)?).join(leaf))
}

fn utf8(path: PathBuf) -> Result<String, PayloadError> {
    path.into_os_string()
        .into_string()
        .map_err(|_| PayloadError::InvalidPath)
}

impl SessionHint {
    pub(crate) fn resolve_paths(mut self) -> Result<Self, PayloadError> {
        let cwd = self
            .cwd
            .as_deref()
            .map(|path| canonical_dir(path, None))
            .transpose()?;
        let mut roots = Vec::new();
        for path in &self.roots {
            let root = canonical_dir(path, cwd.as_deref())?;
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        self.cwd = cwd.or_else(|| roots.first().cloned());
        self.transcript = self
            .transcript
            .as_deref()
            .map(|path| canonical_file(path, self.cwd.as_deref()))
            .transpose()?;
        self.roots = roots;
        self.model = self
            .model
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty());
        Ok(self)
    }

    pub(crate) fn file_paths(
        &self,
        paths: impl IntoIterator<Item = String>,
    ) -> Result<Vec<String>, PayloadError> {
        let mut result = Vec::new();
        for path in paths {
            let canonical = canonical_file(&path, self.cwd.as_deref())?;
            if !result.contains(&canonical) {
                result.push(canonical);
            }
        }
        Ok(result)
    }
}
