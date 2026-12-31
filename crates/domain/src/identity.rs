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
    /// Returns the canonical lowercase harness identifier string.
    pub fn canonical_id(&self) -> &str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Cursor => "cursor",
            Self::Antigravity => "antigravity",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// True when the harness identifier is non-empty, NUL-free, and unambiguous.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Custom(name) => {
                !name.is_empty()
                    && !name.as_bytes().contains(&0)
                    && !matches!(name.as_str(), "codex" | "claude" | "cursor" | "antigravity")
            }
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

    /// Versioned, typed, length-framed host identity encoding preventing root/child aliasing.
    pub fn canonical_id(&self) -> String {
        match self {
            Self::Root(id) => format!("v1:root:{}:{id}", id.len()),
            Self::Child(id) => format!("v1:child:{}:{id}", id.len()),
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

impl SessionKey {
    /// Canonical byte preimage `harness_id || 0x00 || typed_host_identity` for `session_pk`.
    pub fn canonical_session_key_bytes(&self) -> Vec<u8> {
        let harness = self.harness.canonical_id().as_bytes();
        let host = self.host.canonical_id();
        let mut out = Vec::with_capacity(harness.len() + 1 + host.len());
        out.extend_from_slice(harness);
        out.push(0x00);
        out.extend_from_slice(host.as_bytes());
        out
    }

    /// Injective length-framed string encoding of `(harness, typed_host)` for operation scopes.
    pub fn canonical_session_id(&self) -> String {
        let harness = self.harness.canonical_id();
        let host = self.host.canonical_id();
        format!("v1:{}:{harness}|{}:{host}", harness.len(), host.len())
    }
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

    /// Injective versioned length-framed scope string isolating project, worktree, session,
    /// and generation without delimiter ambiguity (`THM-GOV-02`).
    pub fn canonical_bound_scope_key(&self) -> String {
        let proj = &self.scope.project_root;
        let wt = &self.scope.worktree_id;
        let harness = self.key.harness.canonical_id();
        let host = self.key.host.canonical_id();
        format!(
            "bound-v2:{}:{proj}|{}:{wt}|{}:{harness}|{}:{host}|{}",
            proj.len(),
            wt.len(),
            harness.len(),
            host.len(),
            self.generation
        )
    }
}

/// Appends an 8-byte big-endian length prefix followed by raw bytes.
pub fn encode_length_framed(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// Validates an opaque generation-bound session delivery token (`st_<32 lowercase ASCII hex>`).
pub fn is_valid_session_token(token: &str) -> bool {
    token.strip_prefix("st_").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// Validates a lowercase ASCII identifier slug (`[a-z0-9][a-z0-9._-]{0,max_len-1}`).
pub(crate) fn is_valid_slug(text: &str, max_len: usize) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > max_len {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    first_ok
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// Encodes canonical `SKILL.md` bytes and sorted `(rel_path, sha256_bytes)` manifest entries
/// under the `skill-content-v1` framing contract. Rejects duplicate paths.
pub fn encode_skill_content_v1(
    canonical_bytes: &[u8],
    sorted_resources: &[(&str, [u8; 32])],
) -> Result<Vec<u8>, DomainError> {
    if sorted_resources
        .windows(2)
        .any(|pair| pair[0].0 >= pair[1].0)
    {
        return Err(DomainError::EmptyField("duplicate_or_unsorted_resource"));
    }
    let mut out = Vec::with_capacity(64 + canonical_bytes.len() + sorted_resources.len() * 64);
    encode_length_framed(&mut out, b"skill-content-v1");
    encode_length_framed(&mut out, canonical_bytes);
    out.extend_from_slice(&(sorted_resources.len() as u64).to_be_bytes());
    for (rel_path, digest) in sorted_resources {
        encode_length_framed(&mut out, rel_path.as_bytes());
        out.extend_from_slice(digest);
    }
    Ok(out)
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encodes raw bytes as RFC 4648 URL-safe base64 without padding.
pub fn base64url_no_pad(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64URL[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64URL[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(B64URL[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

/// Formats a verified non-empty host turn identifier as `"host:" + base64url_no_pad(UTF8(id))`.
pub fn host_turn_key(host_turn_id: &str) -> Option<String> {
    (!host_turn_id.is_empty())
        .then(|| format!("host:{}", base64url_no_pad(host_turn_id.as_bytes())))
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
