//! Verified identities shared by session state and receipt evidence.

use crate::DomainError;

/// Verified harness namespace isolating session IDs across coding agents.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HarnessNamespace {
    /// OpenAI Codex harness.
    Codex,
    /// Claude Code harness.
    Claude,
    /// Cursor harness.
    Cursor,
    /// Antigravity harness.
    Antigravity,
    /// Other explicitly named harness.
    Custom(String),
}

impl HarnessNamespace {
    /// True when the harness identifier is non-empty.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Custom(name) => !name.is_empty(),
            Self::Codex | Self::Claude | Self::Cursor | Self::Antigravity => true,
        }
    }
}

/// Typed host session identity distinguishing root from child/subagent sessions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HostIdentity {
    /// Top-level session ID.
    Root(String),
    /// Subagent/child session ID.
    Child(String),
}

impl HostIdentity {
    /// True when the underlying host identifier is non-empty.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Root(id) | Self::Child(id) => !id.is_empty(),
        }
    }
}

/// Namespaced session lookup key (matches Lean `SessionKey`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionKey {
    /// Harness namespace.
    pub harness: HarnessNamespace,
    /// Typed root or child host identity.
    pub host: HostIdentity,
}

/// Project and worktree scope isolating sessions across repositories.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeKey {
    /// Canonical repository/project root identifier.
    pub project_root: String,
    /// Worktree identifier within the project.
    pub worktree_id: String,
}

impl ScopeKey {
    /// Constructs a scope key.
    pub fn new(project_root: impl Into<String>, worktree_id: impl Into<String>) -> Self {
        Self {
            project_root: project_root.into(),
            worktree_id: worktree_id.into(),
        }
    }

    /// True when both scope components are non-empty.
    pub fn is_valid(&self) -> bool {
        !self.project_root.is_empty() && !self.worktree_id.is_empty()
    }
}

/// Verified namespaced session reference including scope and generation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionRef {
    /// Harness-namespaced host identity.
    pub key: SessionKey,
    /// Project/worktree scope.
    pub scope: ScopeKey,
    /// Context generation (starts at 1 and increases monotonically).
    pub generation: u64,
}

impl SessionRef {
    /// Validates and constructs a root session reference at generation 1.
    pub fn try_root(
        harness: HarnessNamespace,
        scope: ScopeKey,
        host_id: impl Into<String>,
    ) -> Result<Self, DomainError> {
        let host = HostIdentity::Root(host_id.into());
        let candidate = Self {
            key: SessionKey { harness, host },
            scope,
            generation: 1,
        };
        candidate.validate()?;
        Ok(candidate)
    }

    /// Validates and constructs a child session reference at generation 1.
    pub fn try_child(
        harness: HarnessNamespace,
        scope: ScopeKey,
        child_id: impl Into<String>,
    ) -> Result<Self, DomainError> {
        let host = HostIdentity::Child(child_id.into());
        let candidate = Self {
            key: SessionKey { harness, host },
            scope,
            generation: 1,
        };
        candidate.validate()?;
        Ok(candidate)
    }

    /// Validates all identity fields and `generation >= 1`.
    pub fn validate(&self) -> Result<(), DomainError> {
        if !self.key.harness.is_valid() {
            return Err(DomainError::EmptyField("harness"));
        }
        if !self.key.host.is_valid() {
            return Err(DomainError::EmptyField("host_id"));
        }
        if !self.scope.is_valid() {
            return Err(DomainError::EmptyField("scope"));
        }
        if self.generation < 1 {
            return Err(DomainError::EmptyField("generation"));
        }
        Ok(())
    }

    /// Returns a copy targeting `generation`.
    pub fn with_generation(&self, generation: u64) -> Self {
        Self {
            key: self.key.clone(),
            scope: self.scope.clone(),
            generation,
        }
    }
}

/// Scoped skill identity bound to its content/catalog version hash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillKey {
    /// Winning catalog root identifier (`global`, `extra:*`, `project:*`).
    pub scope_root_id: String,
    /// Stable skill identifier.
    pub skill_id: String,
    /// Canonical catalog fingerprint/version hash for this skill revision.
    pub version_hash: String,
}

impl SkillKey {
    /// Constructs a versioned scoped skill key.
    pub fn new(
        scope_root_id: impl Into<String>,
        skill_id: impl Into<String>,
        version_hash: impl Into<String>,
    ) -> Self {
        Self {
            scope_root_id: scope_root_id.into(),
            skill_id: skill_id.into(),
            version_hash: version_hash.into(),
        }
    }

    /// Returns the unversioned `(scope_root_id, skill_id)` map key.
    pub fn slot_id(&self) -> (String, String) {
        (self.scope_root_id.clone(), self.skill_id.clone())
    }

    /// True when all key components are non-empty.
    pub fn is_valid(&self) -> bool {
        !self.scope_root_id.is_empty() && !self.skill_id.is_empty() && !self.version_hash.is_empty()
    }
}
