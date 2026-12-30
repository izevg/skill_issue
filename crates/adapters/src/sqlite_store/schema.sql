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
