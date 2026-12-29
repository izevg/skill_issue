use std::path::{Component, Path, PathBuf};

use skill_issue_application::ApplicationError;
use skill_issue_domain::safety::WalkOutcome;

use super::denied;

pub(super) fn child_path(parent: &Path, name: &str) -> Result<PathBuf, ApplicationError> {
    // Reject Windows device/stream syntax and separators on every host.
    let valid = !name.contains(['/', '\\', ':', '\0'])
        && !name.ends_with(['.', ' '])
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        );
    if !valid {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    Ok(parent.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_paths_exclude_anchors_traversal_and_alternate_streams() {
        // Arrange
        let parent = Path::new("library");
        let names = [
            "..",
            "other/leaf",
            r"other\leaf",
            "skill:stream",
            "skill.",
            "SKILL.md",
        ];
        let rejected = denied(WalkOutcome::EscapeDenied);

        // Act
        let targets = names.map(|name| child_path(parent, name));

        // Assert
        assert_eq!(
            targets,
            [
                Err(rejected.clone()),
                Err(rejected.clone()),
                Err(rejected.clone()),
                Err(rejected.clone()),
                Err(rejected),
                Ok(parent.join("SKILL.md"))
            ]
        );
    }
}
