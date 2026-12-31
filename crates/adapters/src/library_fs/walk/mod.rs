use std::{
    collections::{BTreeSet, VecDeque},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use skill_issue_application::ApplicationError;
use skill_issue_domain::safety::{
    MAX_EXPANSIONS, MAX_STEPS, ObjId, PathComponent, PinnedFileIdentity, WalkEntry, WalkOutcome,
    WalkStepObservation, validate_relative_path,
};

use super::{contain_io, denied};

#[cfg(any(windows, test))]
mod containment;

#[cfg(test)]
#[path = "../tests/walk.rs"]
mod tests;

#[cfg(unix)]
#[path = "unix.rs"]
mod platform;

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

#[cfg(not(any(unix, windows)))]
#[path = "unsupported/mod.rs"]
mod platform;

pub(super) use platform::{Entry, REPLACEMENT_AVAILABLE, list, lookup, replace};
#[cfg(not(unix))]
pub(super) use platform::{create_directory, publish, remove_pair, verify_directory};

const MAX_DEPTH: usize = 32;

pub(super) struct Node {
    pub file: File,
    pub path: PathBuf,
    pub id: ObjId,
    pub is_dir: bool,
}

impl Node {
    pub(super) fn duplicate(&self) -> Result<Self, ApplicationError> {
        Ok(Self {
            file: self.file.try_clone().map_err(contain_io)?,
            path: self.path.clone(),
            id: self.id,
            is_dir: self.is_dir,
        })
    }

    #[cfg(unix)]
    pub(super) fn write_lock(
        &self,
        _backup_root: &Path,
        shared: bool,
    ) -> Result<File, ApplicationError> {
        let file = self.file.try_clone().map_err(contain_io)?;
        if shared {
            file.lock_shared().map_err(contain_io)?;
        } else {
            file.lock().map_err(contain_io)?;
        }
        Ok(file)
    }

    pub(super) fn read(&self, limit: u64) -> Result<Vec<u8>, ApplicationError> {
        if self.is_dir {
            return Err(denied(WalkOutcome::InvalidFileType));
        }
        let mut output = Vec::new();
        (&self.file)
            .take(limit + 1)
            .read_to_end(&mut output)
            .map_err(contain_io)?;
        if output.len() as u64 > limit {
            return Err(ApplicationError::ContainmentDenied {
                code: "FILE_TOO_LARGE",
                detail: format!("Contained file exceeds {limit} bytes"),
            });
        }
        Ok(output)
    }
}

pub(super) struct Walked {
    pub node: Node,
    pub root_id: ObjId,
    pub root_name: String,
    pub components: Vec<String>,
    pub observations: Vec<WalkStepObservation>,
}

enum Step {
    Component(PathComponent),
    EndLink(ObjId),
}

struct Walk {
    pending: VecDeque<Step>,
    active_links: BTreeSet<ObjId>,
    dirs: Vec<Node>,
    components: Vec<String>,
    root_id: ObjId,
    root_name: String,
    observations: Vec<WalkStepObservation>,
    expansions: usize,
    charged: usize,
}

pub(super) fn resolve(root: Node, rel: &str) -> Result<Walked, ApplicationError> {
    let root_name = root
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("root")
        .to_owned();
    let initial = validate_relative_path(rel).map_err(denied)?;
    if initial.len() > MAX_STEPS {
        return Err(denied(WalkOutcome::DepthExceeded));
    }
    let walk = Walk {
        charged: initial.len(),
        pending: initial.into_iter().map(Step::Component).collect(),
        active_links: BTreeSet::new(),
        root_id: root.id,
        root_name,
        dirs: vec![root],
        components: Vec::new(),
        observations: Vec::new(),
        expansions: 0,
    };
    walk.run()
}

impl Walk {
    fn run(mut self) -> Result<Walked, ApplicationError> {
        while let Some(step) = self.pending.pop_front() {
            match step {
                Step::EndLink(id) => {
                    self.active_links.remove(&id);
                }
                Step::Component(PathComponent::Dot) => {}
                Step::Component(PathComponent::DotDot) => {
                    self.components
                        .pop()
                        .ok_or_else(|| denied(WalkOutcome::EscapeDenied))?;
                    self.dirs.pop();
                }
                Step::Component(PathComponent::Name(name)) => {
                    if let Some(file) = self.visit(name)? {
                        return Ok(self.finish(file));
                    }
                }
            }
        }
        let dir = self
            .dirs
            .pop()
            .ok_or_else(|| denied(WalkOutcome::EscapeDenied))?;
        Ok(self.finish(dir))
    }

    fn visit(&mut self, name: String) -> Result<Option<Node>, ApplicationError> {
        if self.components.len() == MAX_DEPTH {
            return Err(denied(WalkOutcome::DepthExceeded));
        }
        let parent = self
            .dirs
            .last()
            .ok_or_else(|| denied(WalkOutcome::EscapeDenied))?;
        let parent_id = parent.id;
        let entry = match lookup(parent, &name)? {
            Entry::Link(id, target) => {
                self.expand(id, &target)?;
                WalkEntry::SymlinkTarget {
                    link_id: id,
                    target_rel: target,
                }
            }
            Entry::Node(node) => return self.descend(name, parent_id, node),
        };
        self.observations.push(WalkStepObservation {
            parent_id,
            component: name,
            entry,
        });
        Ok(None)
    }

    fn descend(
        &mut self,
        name: String,
        parent_id: ObjId,
        node: Node,
    ) -> Result<Option<Node>, ApplicationError> {
        if node.id.dev != self.root_id.dev {
            return Err(denied(WalkOutcome::EscapeDenied));
        }
        self.components.push(name.clone());
        let (entry, leaf) = if node.is_dir {
            let entry = WalkEntry::DirEntry { dir_id: node.id };
            self.dirs.push(node);
            (entry, None)
        } else {
            if self
                .pending
                .iter()
                .any(|step| matches!(step, Step::Component(_)))
            {
                return Err(denied(WalkOutcome::InvalidFileType));
            }
            let mut display_path = vec![self.root_name.clone()];
            display_path.extend(self.components.iter().cloned());
            let identity = PinnedFileIdentity {
                root_id: self.root_id,
                file_handle: node.id,
                display_path,
            };
            (WalkEntry::ResolvedFile { identity }, Some(node))
        };
        self.observations.push(WalkStepObservation {
            parent_id,
            component: name,
            entry,
        });
        Ok(leaf)
    }

    fn expand(&mut self, id: ObjId, target: &str) -> Result<(), ApplicationError> {
        if id.dev != self.root_id.dev {
            return Err(denied(WalkOutcome::EscapeDenied));
        }
        if !self.active_links.insert(id) {
            return Err(denied(WalkOutcome::SymlinkLoop));
        }
        self.expansions += 1;
        let context = self.components.join("/");
        let combined = if context.is_empty() {
            target.to_owned()
        } else {
            format!("{context}/{target}")
        };
        if Path::new(target).is_absolute() || target.starts_with('\\') {
            return Err(denied(WalkOutcome::EscapeDenied));
        }
        let parts = validate_relative_path(&combined).map_err(denied)?;
        let relative = parts
            .into_iter()
            .skip(self.components.len())
            .collect::<Vec<_>>();
        self.charged += relative.len();
        if self.expansions > MAX_EXPANSIONS || self.charged > MAX_STEPS {
            return Err(denied(WalkOutcome::DepthExceeded));
        }
        self.pending.push_front(Step::EndLink(id));
        for component in relative.into_iter().rev() {
            self.pending.push_front(Step::Component(component));
        }
        Ok(())
    }

    fn finish(self, node: Node) -> Walked {
        Walked {
            node,
            root_id: self.root_id,
            root_name: self.root_name,
            components: self.components,
            observations: self.observations,
        }
    }
}
