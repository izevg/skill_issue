# Skill Library Governance Specification

`skill-issue` enforces **`~/.agents` as the sole unified global skill library** across all supported harnesses, eliminating duplicated skill directories, divergent per-client roots, stale symlinks, and conflicting metadata copies.

## Canonical Root Policy

- **Sole global root:** `~/.agents` (Windows: `%USERPROFILE%\.agents`), typically `~/.agents/skills/<skill-id>/SKILL.md` (direct `~/.agents/<skill-id>/SKILL.md` also supported if present).
- **No silent global root replacement:** `SKILL_ISSUE_LIBRARY_ROOT` is **not** honored to replace `~/.agents`. Additional directories are strictly **additive scoped roots** registered in the centralized user config (`~/.config/skill-issue/config.toml` / `$XDG_CONFIG_HOME/skill-issue/config.toml`, or `%APPDATA%\skill-issue\config.toml` on Windows) under `[[roots]]` or `[projects."<canonical_repo_path>"].roots` with `scope_kind = "project"` or `"extra"`. `skill-issue` never creates or reads config files inside user project repositories.
- **Root ownership:** user-configured extras may be user-global. Project-configured extras belong to their verified project. Global root registration and resolution require the handle identity of the actual home `~/.agents`. See [storage and shadowing](../../arch/storage-and-cache.md#deterministic-per-project-shadowing-resolution).
- **Scoped catalog identity & deterministic shadowing:** skills are keyed in SQLite by `(scope_root_id, skill_id)`. When a project root (`.agents/skills`) defines the same `skill_id` as global `~/.agents`, **both rows coexist** without colliding, and resolution selects the higher-priority root (`project = 100 > extra = 50 > global = 10`, ties by `(scope_root_id ASC, rel_path ASC)`).
- **Divergent harness discovery root detection & remediation:**
  - `skill-issue doctor` and `skill-issue setup <harness>` inspect known client-specific skill directories (e.g., `~/.codex/skills`, `~/.gemini/skills`, `~/.claude/skills`, project overrides).
  - Any directory containing non-symlinked copies duplicating skills in `~/.agents` or diverging from the canonical library is flagged with `DIVERGENT_SKILL_ROOT`.
  - Remediation (`skill-issue library isolate` / `restore`) is strictly explicit and reversible: writes a durable manifest to `~/.local/share/skill-issue/backups/setup/`, adjusts native discovery excludes or records reversible moves without deleting originals, and restores cleanly on `library restore`.

## Agent Skills Format

```text
<root>/<skill-id>/
  SKILL.md                 # Required: YAML frontmatter + Markdown instructions
  references/              # Optional: on-demand reference markdown/text files
  scripts/                 # Optional: helper scripts (metadata only; never executed)
  assets/                  # Optional: templates, schemas, images, binary assets
```

### Frontmatter Schema (`SKILL.md`)

```yaml
---
name: docx-ooxml                       # Required: human/canonical name
description: "Use when creating ..."   # Required: trigger scope (non-empty, recommended <= 600 chars)
id: docx-ooxml                         # Optional: stable skill_id (defaults to directory slug)
version: "1.2.0"                       # Optional: informational semantic version
keywords:                              # Optional: RU/EN search & cross-lingual triggers
  - docx
  - word
tags:                                  # Optional: grouping labels
  - office
requires: []                           # Optional: prerequisite skill_ids
conflicts_with: []                     # Optional: mutually exclusive skill_ids (symmetric at activation)
---
```

### Stable `skill_id` Resolution

1. Explicit frontmatter `id` matching `[a-z0-9][a-z0-9._-]{0,127}`.
2. Otherwise normalized directory basename.
3. Conflicts:
   - Across **different scopes** (`project` vs `global`): project shadows global deterministically (logged as `scope_override`).
   - Within the **same scope** (`scope_root_id`): raises `DUPLICATE_SKILL_ID`; lexicographically smallest `rel_path` wins deterministically, and the duplicate is flagged in `doctor` and `skills validate`.

## First-Scan Ingestion & Validation

Read-only validation records findings in `skill_issues` (keyed with `scope_root_id` and `pre_image_sha256`):

| Issue Code | Severity | Condition | Runtime Behavior |
|---|---|---|---|
| `MISSING_SKILL_MD` | `warning` | Subdirectory contains `references/` or `scripts/` without `SKILL.md` | Ignored by indexer; flagged |
| `INVALID_FRONTMATTER` | `error` | Missing `---` delimiters or YAML syntax error | Excluded from recommendations; file untouched |
| `MISSING_DESCRIPTION` | `warning` | Empty/whitespace `description` | Indexed for pull search only; excluded from `/v1/systemone` judging |
| `MISSING_NAME` | `warning` | Missing `name` field | Falls back to directory slug; flagged |
| `DESCRIPTION_TOO_LONG` | `warning` | `description > 600` chars | Indexed; flagged with clip preview |
| `INVALID_SKILL_ID` | `error` | Slug contains invalid chars, spaces, or separators | Quarantined from recommendations |
| `DUPLICATE_SKILL_ID` | `error` | Two directories inside the same `scope_root_id` share `skill_id` | Deterministic winner active; duplicate flagged |
| `DIVERGENT_SKILL_ROOT` | `warning` | Native harness dir duplicates or diverges from `~/.agents` | Reported by `doctor` / `setup` with reversible remediation hint |
| `BROKEN_SYMLINK` | `error` | Symlink target does not exist (`BrokenTarget`) | Ignored safely; flagged |
| `SYMLINK_LOOP` | `error` | Cycle detected via portable `(dev, ino)` / file-ID (`SymlinkLoop`) | Aborted safely (`THM-PATH-03`); flagged |
| `DEPTH_EXCEEDED` | `error` | Walk exceeds 256 charged steps or 16 link expansions (`DepthExceeded`) | Aborted safely. Flagged |
| `SYMLINK_ESCAPE` | `error` | Path escapes its anchor or handle membership cannot be proven (`EscapeDenied`) | Rejected (`THM-PATH-01`). Flagged |
| `PERMISSION_DENIED` | `error` | OS denies access to a required object | Stop the affected read and report the issue |
| `INVALID_FILE_TYPE` | `error` | Expected directory or file has the wrong type | Stop the affected read and report the issue |
| `IO_ERROR` | `error` | Other I/O or adapter deadline failure | Stop the affected read and report the issue |
| `MISSING_KEYWORDS` | `warning` | No `keywords` defined (weakens RU/EN Stage 1 recall) | Active; eligible for enrichment suggestion |
| `OVERSIZED_BODY` | `warning` | `SKILL.md` exceeds `256 KiB` | FTS5 indexes first `256 KiB`; load warns and offers chunked full-read |
| `RESOURCE_MISSING_REF` | `warning` | Relative link in `SKILL.md` points to missing resource file | Indexed; flagged |

## Guided Reversible Repair & Enrichment (Strict Frontmatter-Only Edits)

Indexing, hooks and MCP leave source files untouched. Repair is an explicit operator action.

1. Plan the exact scoped target `(scope_root_id, skill_id)` at its canonical target path and stable handle identity. Return a `plan_id`, pre-image SHA-256, proposed post-image SHA-256 and the frontmatter diff. Store the immutable plan with the target, both hashes, and replacement bytes. A proposed enrichment uses frontmatter/headings/body terms or explicit operator input.
2. Rewrite only the frontmatter span including its delimiter lines and the closing delimiter terminator, leaving all subsequent body bytes identical. Use the original frontmatter's uniform LF (`\n`) or CRLF (`\r\n`) for all replacement lines. Preserve absence of a final delimiter terminator when the delimiter is at EOF. For mixed line endings within frontmatter, return a validation issue for manual resolution. When prepending new frontmatter, use the original body's first line terminator or LF if none. No body newline conversion is permitted.
3. CLI uses `skills repair --root <root_id> --skill <skill_id> --plan` and the same selector with `--apply --plan-id <id> --expect-sha256 <hex>`. UI uses `scope_root_id`, `skill_id`, `plan_id`, and `expect_sha256` for the same fields. Re-resolve the live scoped target through its verified parent and require it to match the plan path, identity and pre-image SHA-256. Use the [guarded replacement](activation-and-formal-invariants.md#guarded-replacement), including mandatory durable backup, pre/post-image verification and fresh operator confirmation after a mismatch. When a non-cooperating writer cannot be excluded and conditional replacement is unavailable, require operator maintenance confirmation (`--confirm-maintenance` or `confirm_maintenance: true`). A confirmed plan can still encounter a foreign race as specified by that guard.
4. Back up exact original bytes in durable storage with a manifest containing backup ID, scoped target, canonical path, creation time, `pre_image_sha256` and `post_image_sha256`. CLI uses the same scoped selector with `--rollback [--backup-id <id>]`. UI accepts the same scope, skill and optional backup ID. Resolve the explicit backup only if it belongs to the exact scoped target and canonical path. Without an ID use the latest matching backup whose recorded post-image matches live bytes. Rollback verifies that post-image as its expected pre-image and restores the verified original bytes as its post-image using the same guard. For a maintenance-confirmed rollback, first report the selected backup ID and both image hashes with `GUARDED_WRITE_REQUIRED`. Require the operator to confirm that exact backup ID on retry. Recovery after any mismatch needs a fresh operator-confirmed plan and durable backup. Refresh the index after verified success. The explicit `backups prune` command applies [backup retention](../../arch/storage-and-cache.md#durable-rollback-backups).

## Symlink Safety & Canonical Paths

Discovery and per-skill reads use the [same anchored handle walk](activation-and-formal-invariants.md#4-path--symlink-containment-thm-path-) with different anchors. Canonical paths in reports are display metadata. Scripts and executables in skill directories are never executed by the registry.

## `v0.1.0` vs `v0.2.0` Boundary

| Capability | `v0.1.0` | `v0.2.0` |
|---|---|---|
| Sole global root `~/.agents` + additive scoped project roots | Included | — |
| Read-only scanning, validation, shadowing & divergent-root detection | Included | — |
| Opt-in frontmatter-only reversible repair & RU/EN keyword enrichment | Included | — |
| Handle-bound symlink containment & cycle protection | Included | — |
| Installing skills from npm packages, GitHub URLs, or tarballs | **Excluded** | Planned `v0.2.0` |
| Interactive full `SKILL.md` editor & marketplace browser | **Excluded** | Planned `v0.2.0` |
| Upstream version update checks / remote skill registries | **Excluded** | Planned `v0.2.0` |
| Automatic background rewriting of skill prose | **Excluded** | Excluded |
