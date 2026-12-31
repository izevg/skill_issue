# Storage, Concurrency, and Cache Architecture

`skill-issue` persists authoritative runtime state and durable rollback backups in embedded SQLite (WAL mode + FTS5) plus `~/.local/share/skill-issue/backups/`. The cache root at `~/.cache/skill-issue` holds disposable artifacts and protected [updater state](#updater-state-and-removal). There is no PostgreSQL dependency, no vector database, and no background daemon required in `v0.1.0`.

## Storage Locations and Config Discovery

| Artifact | Default Path (macOS / Linux) | Windows Default | Mutability / Disposability |
|---|---|---|---|
| **Canonical global skill library** | `~/.agents/` | `%USERPROFILE%\.agents\` | Authoritative `SKILL.md` directories, references, scripts, assets. **Sole global root** (never silently replaced by env var). |
| **User config (sole config file)** | `~/.config/skill-issue/config.toml` (respects `XDG_CONFIG_HOME`) | `%APPDATA%\skill-issue\config.toml` (fallback `%LOCALAPPDATA%\skill-issue\config.toml`) | Additive scoped roots, `[scorer.invocation]` governor defaults, thresholds, retention TTLs, per-endpoint privacy opt-ins (`[scorer.privacy."<endpoint_key>"]`), UI bind settings, and tightening-only `[projects."<canonical_repo_path>"]` overrides. `skill-issue` **never** creates, writes, or reads a config file inside user project repositories. |
| **SQLite state & index DB** | `~/.local/share/skill-issue/state.db` (respects `XDG_DATA_HOME`) | `%LOCALAPPDATA%\skill-issue\state.db` | Durable scoped catalog + FTS5 table, harness-namespaced session FSM, lifetime session POST count, `turn_reservations`, `endpoint_debits`, monotone HTTP 429 `retry_until_ms`, verdict ledger, idempotency receipts, circuit breaker, monotonic UI event log, telemetry aggregates. |
| **Durable rollback backups** | `~/.local/share/skill-issue/backups/{setup,repair}/` | `%LOCALAPPDATA%\skill-issue\backups\{setup,repair}\` | **Durable** (NOT in disposable cache). Original bytes + pre/post-image SHA-256 manifests for reversible config patches and approved `SKILL.md` repairs. |
| **Cache root** | `~/.cache/skill-issue/` (respects `XDG_CACHE_HOME`) | `%LOCALAPPDATA%\skill-issue\cache\` | Ordinary cache clears, including scorer and context cleanup, leave `update/state.json` and `update.lock` untouched. Manual reset or uninstall may remove `update/` only with [exclusive access against all manual and background updaters](#updater-state-and-removal) for the entire removal, including protection against new starts. |

### Centralized Configuration Precedence (`config.toml`)

Effective configuration merges in strict order (later overrides earlier, except security, privacy, and governor limits which may only **tighten** in `[projects."<canonical_repo_path>"]`):

1. Compiled non-endpoint defaults (no hardcoded URLs, no default model pins).
2. Central user config: `$XDG_CONFIG_HOME/skill-issue/config.toml` (default `~/.config/skill-issue/config.toml` on Unix/macOS; `%APPDATA%\skill-issue\config.toml`, fallback `%LOCALAPPDATA%\skill-issue\config.toml`, on Windows).
3. Matching per-project table inside the central `config.toml`: `[projects."<canonical_repo_path>"]` (matched by canonicalized repository/worktree root). Project sections may add additive scoped skill roots (`scope_kind = "project"` or `"extra"`) and may ONLY **tighten** policy: lower POST caps, increase debounce, shorten cache TTL, or restrict invocation profile in strict order `every-turn > adaptive > pull-only`. They can NEVER loosen endpoint-wide limits, allow `"unlimited"`, weaken global privacy/security denials, or replace `~/.agents`.
4. Explicit environment variables (`SYSTEMONE_MODEL_URL`, `SYSTEMONE_MODEL_PIN`, `SYSTEMONE_API_KEY`, `SKILL_ISSUE_DB`, `SKILL_ISSUE_CACHE_DIR`, `SKILL_ISSUE_DATA_DIR`).
5. Explicit CLI flags.

> **Sole global library rule:** `SKILL_ISSUE_LIBRARY_ROOT` is **not** accepted to silently replace `~/.agents`. Additional skill directories are registered strictly as **additive scoped roots** (`scope_kind = 'project'` or explicit named extra roots) inside the centralized `config.toml` so one authoritative global library remains unified across harnesses.
> **Zero project repo dotfiles:** `skill-issue` never creates, writes, or reads any config dotfile inside user project repositories.

### Scorer Invocation & Privacy Policy Defaults

```toml
[scorer.invocation]
profile = "adaptive"          # every-turn | adaptive | pull-only
max_posts_per_turn = 6        # positive integer, or "unlimited" (global user config only)
max_posts_per_minute = 12     # positive integer, or "unlimited" (global user config only)
max_posts_per_session = 60    # positive integer, or "unlimited" (global user config only)
debounce_ms = 1500            # 0 disables time coalescing
cache_ttl_s = 300             # 0 disables scorer cache use

[scorer.privacy."<endpoint_key>"]
allow_read_signals = false    # opt-in for allowlisted READ DOMAINS tags (never raw paths)

[update]
check = true                  # global-only; false disables all update checks and installs
auto = true                   # global-only; false checks and notifies without installing
```

Reject negative, overflowing, and unknown values. `"unlimited"` is accepted only in global user config and can never be introduced or restored by `[projects."<canonical_repo_path>"]`. `[update]` is strictly global-only and cannot be overridden per project (the binary is shared across all projects). `doctor` displays the effective limits for the active scope.

## SQLite Configuration

Every connection executes on open:

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 2000;        -- 500 ms default on foreground hooks
PRAGMA temp_store = MEMORY;
PRAGMA wal_autocheckpoint = 1000;
```

- Schema migrations are versioned via `PRAGMA user_version` inside `BEGIN IMMEDIATE ... COMMIT`.
- No long-lived write transactions. Reads run outside write locks; writes execute short `BEGIN IMMEDIATE` transactions with bounded retries.
- On foreground hook lock timeout, fail open (emit harness no-op JSON, exit `0`, log to `stderr`).

## Relational & FTS5 Schema

The canonical schema lives in `crates/adapters/src/sqlite_store/schema.sql` at `PRAGMA user_version = 7`. The migrations in `crates/adapters/src/sqlite_store/migrate.rs` follow `v1 -> v2 -> v3 -> v4 -> v5 -> v6 -> v7`. Adapter tests compare the canonical SQLite catalog from a clean database with the SQL listing below and with independent upgrades from populated v1, v2, v4, v5, and v6 databases. The comparisons require exact agreement on tables, constraints, foreign key actions, virtual tables, indexes including partial-index predicates, and triggers.

Phase 2 persists pinned `analyzer_version` and `glossary_version` in `catalog_meta` and projects
symmetric protected literals, EN/RU Snowball stems, and word-boundary Aho-Corasick concept tokens
into the `analysis` column of the single `skills_fts` virtual table. `indexed_token_count` counts
only the five canonical content columns (`name`, `description`, `keywords`, `headings`, `body_text`)
so document length normalization and Phase 0 baseline ablation remain invariant. Updating
`analyzer_version` or `glossary_version` never changes `content_fingerprint` (`delivery_identity`).

Catalog publication commits `catalog_meta.overlay_json`, the alias-set digest, skill facets and
FTS5 rows in one transaction. The projection contains the compiled decisions, including
quarantine diagnostics. Audit compares pending decisions with this snapshot and reports
`overlay.refresh_required` when they differ. A disabled overlay has a null projection.
Opening a preview v6 database without this column invalidates fixture-derived attestations.
An enabled catalog with legacy aliases requires an index refresh before audit. Fixture replay
uses synthetic catalogs and never certifies operator aliases.

A v4 upgrade classifies each stored description with Rust `trim().is_empty()`, just like a fresh scan. A blank entry remains active for pull and can shadow a lower-priority entry. If the active catalog changes, the migration advances the revision and updates session bindings and native origins in the same transaction. A count-only upgrade preserves the revision.

Both migration and publication start with zero token counts. One scan of `SELECT doc FROM skills_fts_vocab` accumulates counts by row ID. A prepared update writes each nonzero count once, leaving documents with no tokens at zero.

Key design rules:
- **Scoped catalog identity:** Global `~/.agents` and project `.agents` skills with the same `skill_id` coexist safely without colliding on `UNIQUE(skill_id)`. Every skill row is keyed by `(scope_root_id, skill_id)`.
- **Ordinary stored-content FTS5 table + transactional sync triggers:** `skills_fts` stores indexed text directly (NOT external/contentless) and stays synchronized inside the exact same transaction as `skills` inserts/updates/deletes via triggers.
- **Harness-namespaced session identity:** `sessions` uses an opaque internal `session_pk` computed as `sha256(harness_id || 0x00 || typed_host_identity)` backed by `UNIQUE(harness_id, host_session_id)` — bare host session IDs are never used as primary keys.
- **Zero durable prompt retention:** `sessions.last_admitted_batch_key` stores only the irreversible versioned batch key digest, and `sessions.semantic_anchor_json` stores only versioned per-scope hashed topic token digests (never raw prompt text, literal tokens, or candidate bodies). Post-migration `VACUUM` and verified `PRAGMA wal_checkpoint(TRUNCATE)` track completion via `catalog_meta.pending_cleanup`.
- **Atomic UI event cursor:** `state_events` assigns a strictly monotonic integer `event_seq` committed in the same transaction as every state change.

```sql
CREATE TABLE skill_roots (
    scope_root_id       TEXT PRIMARY KEY,
    scope_kind          TEXT NOT NULL CHECK (scope_kind IN ('global', 'project', 'extra')),
    project_key         TEXT,
    root_path           TEXT NOT NULL UNIQUE,
    priority            INTEGER NOT NULL,
    created_at_ms       INTEGER NOT NULL,
    portable_namespace  TEXT,
    CHECK ((scope_kind = 'global' AND project_key IS NULL AND priority = 10)
        OR (scope_kind = 'extra' AND priority = 50)
        OR (scope_kind = 'project' AND project_key IS NOT NULL AND priority = 100))
);
CREATE UNIQUE INDEX idx_only_global_root ON skill_roots(scope_kind)
    WHERE scope_kind = 'global';

CREATE TABLE catalog_meta (
    singleton           INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision            INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    pending_cleanup     INTEGER NOT NULL DEFAULT 0 CHECK (pending_cleanup IN (0, 1)),
    alias_set_digest    TEXT NOT NULL DEFAULT '',
    overlay_json        TEXT,
    analyzer_version    TEXT NOT NULL DEFAULT '',
    glossary_version    TEXT NOT NULL DEFAULT ''
);
INSERT INTO catalog_meta(singleton) VALUES (1);

CREATE TABLE skills (
    rowid_id            INTEGER PRIMARY KEY AUTOINCREMENT,
    scope_root_id       TEXT NOT NULL REFERENCES skill_roots(scope_root_id) ON DELETE CASCADE,
    skill_id            TEXT NOT NULL,
    rel_path            TEXT NOT NULL,
    canonical_dir       TEXT NOT NULL,
    name                TEXT NOT NULL,
    description         TEXT NOT NULL,
    keywords_json       TEXT NOT NULL DEFAULT '[]',
    tags_json           TEXT NOT NULL DEFAULT '[]',
    requires_json       TEXT NOT NULL DEFAULT '[]',
    conflicts_json      TEXT NOT NULL DEFAULT '[]',
    version             TEXT NOT NULL DEFAULT '0.0.0',
    is_workflow_skill   INTEGER NOT NULL DEFAULT 0,
    is_active           INTEGER NOT NULL DEFAULT 1,
    content_fingerprint TEXT NOT NULL,
    file_sha256         TEXT NOT NULL,
    body_bytes          INTEGER NOT NULL,
    search_keywords     TEXT NOT NULL DEFAULT '',
    search_headings     TEXT NOT NULL DEFAULT '',
    search_body         TEXT NOT NULL DEFAULT '',
    token_estimate      INTEGER NOT NULL,
    heading_index_json  TEXT NOT NULL DEFAULT '[]',
    resources_json      TEXT NOT NULL DEFAULT '[]',
    is_pinned           INTEGER NOT NULL DEFAULT 0,
    is_muted            INTEGER NOT NULL DEFAULT 0,
    mtime_ns            INTEGER NOT NULL,
    indexed_at_ms       INTEGER NOT NULL,
    indexed_token_count INTEGER NOT NULL DEFAULT 0,
    is_recommendable    INTEGER NOT NULL DEFAULT 1,
    text_digest         TEXT NOT NULL DEFAULT '',
    roles_json          TEXT NOT NULL DEFAULT '[]',
    domain              TEXT,
    aliases_json        TEXT NOT NULL DEFAULT '[]',
    overlay_status      TEXT NOT NULL DEFAULT 'none' CHECK (overlay_status IN ('none', 'active', 'quarantined')),
    evidence_status     TEXT,
    search_analysis     TEXT NOT NULL DEFAULT '',
    UNIQUE (scope_root_id, skill_id),
    UNIQUE (scope_root_id, canonical_dir)
);

CREATE INDEX idx_skills_active_lookup ON skills(skill_id, is_active, scope_root_id);

CREATE VIRTUAL TABLE skills_fts USING fts5(
    scope_root_id UNINDEXED,
    skill_id UNINDEXED,
    name,
    description,
    keywords,
    headings,
    body_text,
    analysis,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE VIRTUAL TABLE skills_fts_vocab USING fts5vocab(skills_fts, instance);

CREATE TRIGGER trg_skills_fts_insert AFTER INSERT ON skills BEGIN
    INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text, analysis)
    VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
            new.search_keywords, new.search_headings, new.search_body, new.search_analysis);
END;
CREATE TRIGGER trg_skills_fts_update AFTER UPDATE OF scope_root_id, skill_id, name, description, search_keywords, search_headings, search_body, search_analysis ON skills BEGIN
    DELETE FROM skills_fts WHERE rowid = old.rowid_id;
    INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text, analysis)
    VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
            new.search_keywords, new.search_headings, new.search_body, new.search_analysis);
END;
CREATE TRIGGER trg_skills_fts_delete AFTER DELETE ON skills BEGIN
    DELETE FROM skills_fts WHERE rowid = old.rowid_id;
END;

CREATE TABLE skill_issues (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    scope_root_id       TEXT NOT NULL REFERENCES skill_roots(scope_root_id) ON DELETE CASCADE,
    path                TEXT NOT NULL,
    skill_id            TEXT,
    severity            TEXT NOT NULL CHECK (severity IN ('error', 'warning')),
    code                TEXT NOT NULL,
    message             TEXT NOT NULL,
    pre_image_sha256    TEXT,
    suggested_fix_json  TEXT,
    detected_at_ms      INTEGER NOT NULL
);

CREATE TABLE sessions (
    session_pk          TEXT PRIMARY KEY,
    harness_id          TEXT NOT NULL,
    host_session_id     TEXT NOT NULL,
    project_key         TEXT NOT NULL,
    worktree_path       TEXT NOT NULL,
    context_generation  INTEGER NOT NULL DEFAULT 1,
    active_phase        TEXT NOT NULL DEFAULT 'idle',
    semantic_anchor_json TEXT,
    last_topic_sig_json TEXT,
    project_ctx_hash    TEXT,
    parent_session_pk   TEXT REFERENCES sessions(session_pk) ON DELETE SET NULL,
    is_pinned           INTEGER NOT NULL DEFAULT 0,
    muted_skills_json   TEXT NOT NULL DEFAULT '[]',
    pinned_skills_json  TEXT NOT NULL DEFAULT '[]',
    next_turn_seq       INTEGER NOT NULL DEFAULT 1 CHECK (next_turn_seq >= 1),
    posts_sent          INTEGER NOT NULL DEFAULT 0 CHECK (posts_sent >= 0),
    last_prompt_event_ts_ms INTEGER NOT NULL DEFAULT -1,
    last_applied_turn_seq INTEGER NOT NULL DEFAULT 0,
    last_admitted_batch_key TEXT,
    last_admitted_ms    INTEGER NOT NULL DEFAULT -1,
    topic_reset_pending INTEGER NOT NULL DEFAULT 1 CHECK (topic_reset_pending IN (0, 1)),
    touch_strong_mask   INTEGER NOT NULL DEFAULT 0,
    touch_weak_mask     INTEGER NOT NULL DEFAULT 0,
    touch_covered_mask  INTEGER NOT NULL DEFAULT 0,
    touch_revision      INTEGER NOT NULL DEFAULT 0 CHECK (touch_revision >= 0),
    touch_expires_ms    INTEGER NOT NULL DEFAULT 0,
    watermark_ms        INTEGER NOT NULL DEFAULT -1,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL,
    UNIQUE (harness_id, host_session_id)
);

CREATE INDEX idx_sessions_project ON sessions(project_key, updated_at_ms DESC);

CREATE TABLE session_skill_states (
    session_pk           TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    scope_root_id        TEXT NOT NULL,
    skill_id             TEXT NOT NULL,
    content_fingerprint  TEXT NOT NULL,
    context_generation   INTEGER NOT NULL,
    delivery_state       TEXT NOT NULL CHECK (delivery_state IN (
                             'discovered', 'eligible', 'recommended',
                             'load_requested', 'delivered', 'unknown', 'stale'
                         )),
    last_invocation_id   TEXT,
    pending_channel      TEXT CHECK (pending_channel IN ('mcp', 'cli', 'native_read')),
    pending_file_sha256  TEXT,
    pending_total_bytes  INTEGER,
    pending_is_full      INTEGER CHECK (pending_is_full IN (0, 1)),
    pending_deadline_ms  INTEGER,
    re_entry_armed       INTEGER NOT NULL DEFAULT 0 CHECK (re_entry_armed IN (0, 1)),
    last_recommended_turn_seq INTEGER,
    last_applied_turn_seq INTEGER NOT NULL DEFAULT 0,
    last_probability_bps INTEGER,
    ema_probability_bps  INTEGER,
    last_tier            TEXT CHECK (last_tier IN ('required', 'optional', 'none')),
    last_verdict_status  TEXT,
    last_reason          TEXT,
    delivered_via        TEXT CHECK (delivered_via IN ('mcp', 'cli', 'native_read')),
    delivered_at_ms      INTEGER,
    recommended_at_ms    INTEGER,
    recommended_count    INTEGER NOT NULL DEFAULT 0,
    pending_tool_id      TEXT,
    score_eligible       INTEGER,
    updated_at_ms        INTEGER NOT NULL,
    PRIMARY KEY (session_pk, scope_root_id, skill_id)
);

CREATE TABLE verdict_ledger (
    session_pk          TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    turn_key            TEXT NOT NULL CHECK (turn_key GLOB 'host:?*' OR turn_key GLOB 'syn:?*'),
    context_generation  INTEGER NOT NULL,
    turn_seq            INTEGER NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('scored', 'no_skill_needed', 'unavailable')),
    method              TEXT NOT NULL,
    reason              TEXT NOT NULL DEFAULT '',
    required_json       TEXT NOT NULL DEFAULT '[]',
    optional_json       TEXT NOT NULL DEFAULT '[]',
    latency_ms          REAL,
    created_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (session_pk, context_generation, turn_key),
    UNIQUE (session_pk, context_generation, turn_seq)
);

CREATE TABLE turn_reservations (
    session_pk          TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    context_generation  INTEGER NOT NULL,
    turn_key            TEXT NOT NULL CHECK (turn_key GLOB 'host:?*' OR turn_key GLOB 'syn:?*'),
    turn_seq            INTEGER NOT NULL,
    prompt_event_id     TEXT NOT NULL,
    event_ts_ms         INTEGER NOT NULL CHECK (event_ts_ms >= 0),
    request_sha256      TEXT NOT NULL,
    scorer_owner        TEXT,
    catalog_revision    INTEGER NOT NULL,
    finalized           INTEGER NOT NULL DEFAULT 0,
    turn_posts_sent     INTEGER NOT NULL DEFAULT 0 CHECK (turn_posts_sent >= 0),
    owner_expires_ms    INTEGER,
    substantive         INTEGER NOT NULL DEFAULT 1 CHECK (substantive IN (0, 1)),
    reset_pending       INTEGER NOT NULL DEFAULT 0 CHECK (reset_pending IN (0, 1)),
    PRIMARY KEY (session_pk, context_generation, turn_key),
    UNIQUE (session_pk, context_generation, turn_seq),
    UNIQUE (session_pk, prompt_event_id)
);

CREATE TABLE endpoint_debits (
    endpoint_key        TEXT NOT NULL,
    charged_ms          INTEGER NOT NULL CHECK (charged_ms >= 0),
    operation_id        TEXT NOT NULL,
    ordinal             INTEGER NOT NULL CHECK (ordinal >= 0),
    permit_id           INTEGER NOT NULL UNIQUE,
    scope_json          TEXT NOT NULL,
    fence_json          TEXT NOT NULL,
    completed           INTEGER NOT NULL DEFAULT 0,
    embargo_json        TEXT,
    PRIMARY KEY (endpoint_key, operation_id, ordinal)
);

CREATE INDEX idx_endpoint_debits_window ON endpoint_debits(endpoint_key, charged_ms);

CREATE TABLE operation_usage (
    operation_id        TEXT PRIMARY KEY,
    operation_kind      TEXT NOT NULL CHECK (operation_kind IN ('doctor_probe', 'unbound_search', 'bound_search', 'online_eval')),
    endpoint_key        TEXT NOT NULL,
    posts_sent          INTEGER NOT NULL DEFAULT 0 CHECK (posts_sent >= 0),
    created_at_ms       INTEGER NOT NULL CHECK (created_at_ms >= 0),
    updated_at_ms       INTEGER NOT NULL CHECK (updated_at_ms >= 0),
    aggregate_id        TEXT
);

CREATE TABLE processed_events (
    session_pk          TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    event_id            TEXT NOT NULL,
    event_kind          TEXT NOT NULL,
    event_ts_ms         INTEGER NOT NULL CHECK (event_ts_ms >= 0),
    PRIMARY KEY (session_pk, event_id)
);

CREATE INDEX idx_processed_events_cutoff ON processed_events(session_pk, event_ts_ms);

CREATE TABLE retired_sessions (
    harness_id          TEXT NOT NULL,
    host_session_id     TEXT NOT NULL,
    PRIMARY KEY (harness_id, host_session_id)
);

CREATE TABLE circuit_breaker (
    endpoint_key         TEXT PRIMARY KEY,
    state                TEXT NOT NULL CHECK (state IN ('closed', 'open', 'half_open')),
    consecutive_fails    INTEGER NOT NULL DEFAULT 0,
    open_until_ms        INTEGER NOT NULL DEFAULT 0,
    retry_until_ms       INTEGER NOT NULL DEFAULT 0,
    probe_owner          TEXT,
    probe_lease_until_ms INTEGER NOT NULL DEFAULT 0,
    probe_epoch          INTEGER NOT NULL DEFAULT 0,
    trip_origin          TEXT CHECK (trip_origin IN ('auth', 'transport')),
    opened_at_ms        INTEGER,
    last_error_kind      TEXT,
    last_error_at_ms     INTEGER,
    last_success_at_ms   INTEGER,
    updated_at_ms        INTEGER NOT NULL
);

CREATE TABLE state_events (
    event_seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_pk          TEXT,
    event_type          TEXT NOT NULL,
    payload_json        TEXT NOT NULL,
    created_at_ms       INTEGER NOT NULL
);

CREATE INDEX idx_state_events_session ON state_events(session_pk, event_seq);

CREATE TABLE state_event_bounds (
    singleton           INTEGER PRIMARY KEY CHECK (singleton = 1),
    pruned_through      INTEGER NOT NULL DEFAULT 0,
    CHECK (pruned_through >= 0)
);
INSERT INTO state_event_bounds(singleton) VALUES (1);

CREATE TABLE idempotency_receipts (
    principal_id        TEXT NOT NULL,
    operation           TEXT NOT NULL,
    idempotency_key     TEXT NOT NULL,
    request_sha256      TEXT NOT NULL,
    http_status         INTEGER NOT NULL,
    response_json       TEXT NOT NULL,
    created_at_ms       INTEGER NOT NULL,
    expires_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (principal_id, operation, idempotency_key),
    CHECK (expires_at_ms > created_at_ms)
);
CREATE INDEX idx_idempotency_expiry ON idempotency_receipts(expires_at_ms);

CREATE TABLE control_operations (
    operation_id     TEXT PRIMARY KEY,
    principal_id     TEXT NOT NULL,
    operation        TEXT NOT NULL,
    request_json     TEXT NOT NULL,
    status           TEXT NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'needs_confirmation')),
    backup_id        TEXT,
    result_json      TEXT,
    created_at_ms    INTEGER NOT NULL,
    updated_at_ms    INTEGER NOT NULL
);

CREATE TABLE telemetry_events (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    session_pk          TEXT,
    event_kind          TEXT NOT NULL,
    skill_id            TEXT,
    status              TEXT NOT NULL,
    latency_ms          REAL,
    tokens_saved_est    INTEGER NOT NULL DEFAULT 0,
    tokens_spent_est    INTEGER NOT NULL DEFAULT 0,
    detail_json         TEXT NOT NULL DEFAULT '{}',
    created_at_ms       INTEGER NOT NULL
);

CREATE INDEX idx_telemetry_time ON telemetry_events(created_at_ms DESC);

CREATE UNIQUE INDEX idx_one_prompt_owner ON turn_reservations(session_pk, context_generation)
WHERE scorer_owner IS NOT NULL;

CREATE TABLE lifecycle_receipts (
    event_key TEXT PRIMARY KEY,
    occurrence TEXT NOT NULL
);

CREATE TABLE native_origins (
    session_pk TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    tool_id TEXT NOT NULL,
    invocation_id INTEGER NOT NULL,
    terminal TEXT,
    PRIMARY KEY(session_pk, generation, tool_id)
);

CREATE TABLE permit_clock (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    next_id INTEGER NOT NULL
);
INSERT INTO permit_clock VALUES (1, 1);

CREATE TABLE endpoint_clocks (
    endpoint_key TEXT PRIMARY KEY,
    last_clock_ms INTEGER NOT NULL CHECK (last_clock_ms >= 0)
);

CREATE TABLE local_replay_attestations (
    singleton       INTEGER PRIMARY KEY CHECK (singleton = 1),
    corpus_digest   TEXT NOT NULL,
    rules_digest    TEXT NOT NULL,
    alias_digest    TEXT NOT NULL,
    test_set_digest TEXT NOT NULL,
    attested_at_ms  INTEGER NOT NULL CHECK (attested_at_ms >= 0)
);

CREATE TABLE session_delivery_tokens (
    token               TEXT PRIMARY KEY,
    session_pk          TEXT NOT NULL,
    context_generation  INTEGER NOT NULL CHECK (context_generation >= 1),
    created_at_ms       INTEGER NOT NULL,
    UNIQUE (session_pk, context_generation),
    FOREIGN KEY (session_pk) REFERENCES sessions(session_pk) ON DELETE CASCADE
);

CREATE INDEX idx_session_delivery_tokens_session
    ON session_delivery_tokens(session_pk, context_generation);
```

### Deterministic Per-Project Shadowing Resolution

When resolving active skills for a session bound to `project_key`:

```sql
WITH ranked AS (
    SELECT s.*,
           ROW_NUMBER() OVER (
               PARTITION BY s.skill_id
               ORDER BY r.priority DESC, r.scope_root_id ASC, s.rel_path ASC
           ) AS rn
    FROM skills s
    JOIN skill_roots r ON r.scope_root_id = s.scope_root_id
    WHERE s.is_active = 1
      AND (r.scope_kind = 'global'
           OR (r.scope_kind = 'extra' AND (r.project_key IS NULL OR r.project_key = :project_key))
           OR (r.scope_kind = 'project' AND r.project_key = :project_key))
)
SELECT * FROM ranked WHERE rn = 1;
```

At registration and resolution, open the configured global directory and the actual user-home `~/.agents` (Windows `%USERPROFILE%\.agents`) through the trusted bootstrap. Require equality of their canonical component paths and stable handle identities. Refuse an alias or replacement that fails either check. Global priority is fixed. A user-global extra (declared at top-level `[[roots]]` in central `config.toml`) has no `project_key`. An extra declared under `[projects."<canonical_repo_path>"]` in central `config.toml` is stamped with the verified canonical project key derived from that table header and cannot declare itself user-global or select another owner.

Higher `skill_roots.priority` wins (`project = 100 > extra = 50 > global = 10`); ties break deterministically by `(scope_root_id ASC, rel_path ASC)`. Session delivery state (`session_skill_states`) and scorer cache keys include `scope_root_id` so overriding a global skill with a project skill never cross-contaminates delivery or cached scores.

## Cross-Process Concurrency & Idempotency

| Scenario | Protection Mechanism |
|---|---|
| Hook receipt, turn state, verdict and output | Use the [session replay transaction](../specs/core/session-state-machine.md#replay-horizon--single-transaction-idempotency). Commit receipt, turn counters, observations, FSM, verdict and any SSE delta before emitting stdout. Retire session identities with tombstones. |
| Concurrent scorer requests | Follow the [epoch and lease predicates](systemone-protocol.md#atomic-half-open-probe-leasing-sqlite). |
| UI SSE resync and control retries | Use the durable feed boundary below and the [companion control receipt protocol](../specs/interfaces/companion-ui-protocol.md#control-endpoints-authenticated-idempotent-generation-guarded). |

`turn_key = "host:" + base64url_no_pad(UTF8(host_turn_id))` when a verified host turn ID exists. Otherwise use `"syn:" + decimal(turn_seq) + ":" + request_sha256`. Reserve the generation-local sequence in a short write transaction before scoring. Look up the typed immutable prompt identity and host key before allocating. A repeat uses its reservation and stored verdict, if any. Do not allocate for a different digest claiming the same event or turn. With no prior reservation, require its authenticated timestamp to be at least the session's latest reserved prompt timestamp (equal stamps use SQLite reservation order). Then allocate `next_turn_seq`, persist the new timestamp and reservation, and release the transaction before scoring. Genuinely new identical prompts can obtain distinct sequences. Only the winning completion writes the verdict and attempts push, using the original sequence and exact generation. Prune reservations only when their authenticated timestamp is at or below the durable inclusive replay cutoff, or when generation invalidation makes every event for them stale. While a generation is current, a host source must never reuse a host turn ID for a different turn or restamp that turn with a fresh event timestamp. The [FSM](../specs/core/session-state-machine.md) defines the reset and late-result rules.

### UI feed snapshot and retention

In one SQLite read transaction, read all requested snapshot state, `pruned_through`, and `snapshot_event_seq = COALESCE(MAX(state_events.event_seq), 0)`. Client resumption uses only `snapshot_event_seq` after replacing local state. In a write transaction, prune only the contiguous oldest prefix with `created_at_ms < now_ms - 86_400_000` **and** outside the latest `10_000` rows. Advance `pruned_through` to the largest deleted `event_seq` (initially `0`). A cursor is replayable iff `pruned_through <= cursor <= COALESCE(MAX(state_events.event_seq), 0)`. Replay rows with `event_seq > cursor` in ascending order. Missing cursor requests a resync. Pruning preserves the newest row once the feed is nonempty, so an empty table has watermark `0`.

## Disposable Cache (`~/.cache/skill-issue`) vs Durable Backups (`~/.local/share/skill-issue/backups`)

### Cache Tree

```text
~/.cache/skill-issue/
  project-ctx/
    <sha256-prefix-2>/<sha256>.json    # budgeted AGENTS.md / README.md digest
  scorer/
    scores.sqlite3                     # single disposable SQLite cache (validated numeric observations only)
  parsed-skills/
    <sha256-prefix-2>/<sha256>.json    # parsed frontmatter, headings, resource manifest
  mutants/
    <toolchain-hash>/<crate-hash>.json # incremental cargo-mutants cache (dev/verify workflows)
  update/
    state.json                         # 24h/1h self-update throttle state & one-time notice
    update.lock                        # serializes manual and background updater commands
  update-lifecycle.lock                # guards access to and removal of update/
  ui-session.json                      # ephemeral 0600 runtime IPC credential (deleted on UI exit)
```

#### Updater State and Removal

Every `update`, `update --check`, and `update --background` takes a shared OS file lock on
`update-lifecycle.lock` before opening, creating, or modifying anything in `update/`. It
holds that lock through release of its exclusive `update/update.lock` and until it has
finished accessing the directory. Session-start notice readers acquire the locks in the
same order and defer notice processing if either lock is busy.

For manual reset or uninstall, take the lifecycle lock exclusively and hold it until
`update/` removal is complete. If any updater or notice reader holds shared access, fail
safely with a busy diagnostic and leave `update/` intact. While the exclusive lock is held,
new updaters cannot reach or recreate `update/` or `update.lock`. Keep
`update-lifecycle.lock` and its containing cache root in place through ordinary cache clears
and updater removal so every process locks the same file.

#### `scorer/scores.sqlite3` Disposable Cache Policy

`~/.cache/skill-issue/scorer/scores.sqlite3` replaces the earlier planned per-key JSON shards with
**one disposable SQLite cache file**. Durable admission state (`turn_reservations`,
`sessions.posts_sent`, `endpoint_debits`, and `circuit_breaker.retry_until_ms`) stays strictly in
`state.db`, so no two-database atomic commit is required:

- A missing cache write costs only a future miss; cache corruption is treated as a cache miss.
- An unreadable authoritative `state.db` forbids spending (fail-closed against unbounded sends).
- Cache writes occur only after an accepted, fenced completion.
- **Exact SHA-256 identity tuple** (length-prefixed fields and counted lists, hashed in the
  adapter with no extra case folding, token sorting, or whitespace normalization):

  ```text
  key = (schema_version, endpoint_key, model_pin, effective_policy_revision,
         scope_digest, scoped_catalog_fingerprint, mode, template_revision,
         H(exact_rendered_state_bytes),
         H(ordered[(handle, scope_root_id, skill_id, fp, approved_prompt_bytes)]),
         H(exact_authorized_request_bodies_with_group_boundaries))
  ```

- **Exact `scope_digest` partitioning:** `scope_digest` partitions by
  `(project_key, worktree_path, verified_session_id, context_generation)`, with a distinct isolated
  `"unbound"` namespace for unbound searches. Required tests verify cache misses across session,
  generation, and bound/unbound boundaries.
- **Stored value:** creation timestamp and complete validated numeric observations keyed by ordered
  handle (including every `choice` sentinel). Never stores verdicts, tiers, EMA, missing entries,
  partial batches, errors, credentials, or raw context.
- **Freshness & reuse:** valid iff `0 <= now_ms - created_ms < cache_ttl_s * 1000`, exact identity
  match, and valid numeric shape. On hit, rerun sentinel gating, ranking, suppression, and packing.
  Reusing a cache entry never debits budget, never probes or resets the breaker, and never confirms
  delivery.

#### `mutants/` Cache Policy

- **Purpose:** Accelerates repeated mutation-testing runs across unchanged source/test slices during repository verification (never required by runtime hooks/MCP).
- **Key:** SHA-256 of the length-prefixed tuple `("mutants-v2", rustc_version, cargo_mutants_version, crate_name, cargo_lock_sha256, sorted_source_and_test_sha256s, mutants_config)`. For the effective `.cargo/mutants.toml`, use `mutants_config = "present:" + sha256(exact_config_bytes)`. When absent, use the distinct literal `"absent:tool-defaults"`. An unreadable effective config invalidates the lookup.
- **Invalidation:** Any change to toolchain version, lockfile, source/test file SHA-256, or `.cargo/mutants.toml` produces a new key.
- **Cleanup:** Entries unused for `14 days` are removed by `skill-issue cache clear --mutants` or opportunistic pruning; deleting `~/.cache/skill-issue/mutants` is always safe.

### Durable Rollback Backups

Rollback backups **never** live inside `~/.cache/skill-issue`:

```text
~/.local/share/skill-issue/backups/
  setup/<harness>/<utc-ts>-<pre-image-sha256-12>.bak       # + companion .meta.json manifest
  repair/<scope_root_id>/<skill_id>/<utc-ts>-<sha256-12>.bak # + companion .meta.json manifest
```

- **Retention:** Setup backups are kept until `uninstall` completes cleanly and at least 30 days thereafter; repair backups retain the latest 10 revisions per `(scope_root_id, skill_id)` (oldest pruned only via explicit `backups prune` command).
- **Selection rule:** Setup and repair manifests store canonical target path, pre-image and post-image SHA-256, and creation time. Repair also stores `(scope_root_id, skill_id)`. An explicit backup ID must match that exact target and scope. Without an ID, select the latest matching manifest whose post-image SHA-256 matches the live bytes (ties by backup ID). The [guarded replacement](../specs/core/activation-and-formal-invariants.md#5-atomic-idempotent-config-patching--rollback-thm-patch-) controls apply and restore.

## Outbound Data, Privacy, and Credential Policy

The [typed scorer preflight](systemone-protocol.md#outbound-privacy-preflight-gate) governs all state, catalog fields, generated IDs, headers, authentication and endpoint identity used by either scorer mode, all retries and doctor probes. Store its per-endpoint policy in the user configuration. Project config can tighten it. Cache only validated numeric results under the exact endpoint, policy revision, scoring mode, scoped catalog fingerprint and preflighted-input digest. When preflight returns `privacy_policy_blocked`, bypass the cache and the network and preserve that outcome.

### Persisted Credentials vs Ephemeral Local IPC Token

| Credential | Persistence Rule | Storage |
|---|---|---|
| `SYSTEMONE_API_KEY` (upstream secret) | **Strictly forbidden on disk.** Never stored in SQLite, cache, backups, logs, or telemetry. | Process env var (or OS keychain outside `skill-issue`) only. |
| UI ephemeral IPC capability token (`skill-issue ui`) | **Ephemeral local runtime IPC only.** Random 256-bit token scoped strictly to `127.0.0.1:<port>` for the lifetime of that single UI process. Never reused across restarts. | `~/.cache/skill-issue/ui-session.json` created with mode `0600` (atomic temp-write + rename, or user-only Windows ACL) and **deleted on graceful exit** (stale dead-PID files rejected and cleaned up on next launch). |

### Retention Summary

| Data Class | Stored? | Default Retention / TTL |
|---|---|---|
| Raw user prompts / full transcripts | **Never** | `0` (in-memory only during turn) |
| `SYSTEMONE_API_KEY` | **Never** | `0` |
| `verdict_ledger` | Yes (scores, keys, method, latency) | `14 days` |
| `processed_events` | Yes (opaque event IDs) | `7 days` (backed by durable `sessions.watermark_ms` horizon) |
| `state_events` | Yes (redacted UI deltas) | Contiguous expired prefix outside the latest `10,000` and older than `24 hours` |
| `idempotency_receipts` | Yes (authenticated operation results) | `24 hours` from commit |
| `retired_sessions` | Yes (identity tombstones only) | Lifetime of the store |
| `sessions` & `session_skill_states` | Yes (FSM metadata) | `30 days` idle (pinned sessions exempt) |
| `telemetry_events` | Yes (counts, latency, token estimates) | `30 days` / max `50,000` rows |
| `project-ctx/` / `parsed-skills/` | Yes (disposable summaries) | `7 days` unused |
| `scorer/` cache | Yes (probabilities only, no raw state) | `300 s` TTL |
| `mutants/` cache | Yes (incremental verify artifacts) | `14 days` unused |
| `backups/` (durable state dir) | Yes (setup & repair originals) | Setup: uninstall + `30 days`; Repair: latest `10` per skill |
