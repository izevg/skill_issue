use std::{fs::File, path::Path};

use skill_issue_application::ApplicationError;
use skill_issue_domain::safety::ObjId;

use super::Node;

pub(in crate::library_fs) enum Entry {
    Node(Node),
    Link(ObjId, String),
}

fn unavailable() -> ApplicationError {
    ApplicationError::ContainmentDenied {
        code: "IO_ERROR",
        detail: "Contained library access requires Unix or Windows".into(),
    }
}

impl Node {
    pub(in crate::library_fs) fn anchor(_: &Path) -> Result<Self, ApplicationError> {
        Err(unavailable())
    }

    pub(in crate::library_fs) fn write_lock(
        &self,
        _: &Path,
        _: bool,
    ) -> Result<File, ApplicationError> {
        Err(unavailable())
    }
}

pub(in crate::library_fs) const REPLACEMENT_AVAILABLE: bool = false;

pub(in crate::library_fs) fn list(_: &Node) -> Result<Vec<String>, ApplicationError> {
    Err(unavailable())
}

pub(in crate::library_fs) fn lookup(_: &Node, _: &str) -> Result<Entry, ApplicationError> {
    Err(unavailable())
}

pub(in crate::library_fs) fn replace(
    _: &Node,
    _: &str,
    _: Node,
    _: &[u8],
    _: impl FnOnce() -> Result<bool, ApplicationError>,
) -> Result<Option<ObjId>, ApplicationError> {
    Err(unavailable())
}

pub(in crate::library_fs) fn create_directory(_: &Node, _: &str) -> Result<(), ApplicationError> {
    Err(unavailable())
}

pub(in crate::library_fs) fn verify_directory(_: &Node) -> Result<(), ApplicationError> {
    Err(unavailable())
}

pub(in crate::library_fs) fn publish(_: &Node, _: &str, _: &[u8]) -> Result<(), ApplicationError> {
    Err(unavailable())
}

pub(in crate::library_fs) fn remove_pair(_: &Node, _: &str) -> Result<(), ApplicationError> {
    Err(unavailable())
}
