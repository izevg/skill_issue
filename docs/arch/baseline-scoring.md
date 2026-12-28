# Baseline Scoring Contract (`E1` Anchor)

This document specifies the generic, clean-room `/v1/systemone` baseline scoring contract used as
experimental anchor `E1` in `skill-issue` evaluations. It defines no product-specific backend,
default host URL, floating model alias, or external database schema.

All runtime configuration (`SYSTEMONE_MODEL_URL`, `SYSTEMONE_MODEL_PIN`, and optional
`SYSTEMONE_API_KEY`) must be provided explicitly by the operator. See
[`systemone-protocol.md`](systemone-protocol.md) for the production wire protocol, privacy
preflight gate, and upgraded circuit breaker (`E5`).

## Purpose in `skill-issue`

`E1` serves as a reproducible, stateless behavioral anchor against which every incremental runtime
improvement (`E2`–`E5`, `E1+A`–`E1+D`) is measured on frozen replay fixtures
([`../benchmarks/replay-scenarios.md`](../benchmarks/replay-scenarios.md)). The baseline separates:

- **Push evaluation (hook turn):** evaluates unloaded skills against the current user request,
  optional project role text, and recent dialogue.
- **Pull search fallback:** provides a simple substring keyword ranker when semantic scoring is
  disabled, returns no usable hits, or fails.

## Wire Request Shape

The baseline calls a single endpoint:

```text
POST {SYSTEMONE_MODEL_URL}/v1/systemone
```

- **State assembly:** budgets `max(state_max_chars, 1000)` Unicode characters (default `6000`):
  - `CURRENT REQUEST:` up to `50%` of the budget.
  - `AGENT ROLE:` up to `35%` plus any unused share from `CURRENT REQUEST:`.
  - `RECENT DIALOGUE:` remaining budget, packed newest-first (each turn clipped to `600` chars)
    and rendered oldest-to-newest.
  - Oversized sections use head + `" … "` + tail clipping; absent sections are omitted.
- **Primary mode (`noul`):** sends binary `noul` questions in ordered chunks of up to `64`
  candidates per request, using English instructions and opaque handles `s<index>` with
  descriptions clipped to `600` characters. Multiple chunks are evaluated in parallel; chunk maps
  are merged in order, and an empty merged map fails with `bad_response`.
- **Fallback mode (`choice` + `"__none__"`):** triggered **only** when `noul` returns an
  unsupported HTTP status (`400`, `404`, `405`, `415`, or `422`). Candidates are partitioned into
  slices of up to `15` skills, plus one `"__none__"` sentinel per slice (at most `16` options
  total). In the `E1` baseline anchor, `__none__` is discarded and raw candidate probabilities are
  partitioned directly. (The upgraded runtime applies strict typed sentinel gating and margin
  ranking; see [`systemone-protocol.md`](systemone-protocol.md).)

## Pre-Filtering and Default Thresholds

- **Already-loaded pre-filter:** excludes skills already confirmed loaded in the active session
  *before* sending any HTTP request. When eligible catalog skills exist and all of them are
  already loaded, `E1` returns `NO_SKILL_NEEDED` with **zero** `/v1/systemone` calls.
- **Empty catalog / missing context:** an empty judgeable catalog (or missing user request text)
  returns `unavailable` without making a network request.
- **Default baseline thresholds:**
  - `required_threshold = 0.65`
  - `optional_threshold = 0.35`
  - `max_required = 3`
  - `max_optional = 3`
  - `state_max_chars = 6000` (minimum `1000`)
  - recent dialogue window: `6` turns
- **Sorting and required-to-optional overflow:** candidates are sorted by `(-p, skill_id)`.
  Skills with `p >= required_threshold` fill `required` up to `max_required`; excess candidates
  above `required_threshold` overflow into `optional` up to `max_optional`, followed by candidates
  with `p >= optional_threshold`. Empty `required` and `optional` lists yield `NO_SKILL_NEEDED`;
  otherwise `SCORED`.
- **Non-default threshold overrides:** `E1` honors configured overrides (tested by `R05b`) using
  the same overflow rule.

## Baseline Circuit Breaker (`E1`) vs Upgraded Breaker (`E5`)

- **Baseline `E1` (`transport`-only cooldown):** opens for a cooldown of `60` seconds **only**
  on transport-level failures (connection errors, DNS errors, timeouts). HTTP `500`/`502`/`503` and
  malformed JSON responses map to `reason = "bad_response"` and leave the `E1` breaker closed
  (verified by `R14a` vs `R14b`).
- **Upgraded runtime (`E5`):** classifies `408`/`429`/`500`/`502`/`503`/`504` as `transient_http`
  (transport-origin breaker trip), `401`/`403` as `auth` (immediate auth-origin trip), tracks a
  monotone `retry_until_ms` embargo for HTTP `429` `Retry-After`, and uses atomic SQLite half-open
  probe leasing with epoch fencing (see [`systemone-protocol.md`](systemone-protocol.md)).

## Baseline Search Fallback (Substring Keyword Ranker)

When pull search runs without usable semantic scores (offline mode, too few distinct options,
request failure, or zero positive semantic hits), the `E1` baseline uses a deterministic
substring keyword ranker over the trimmed lowercase query:

| Match Type | Weight |
| --- | ---: |
| Skill `name` contains query | `+8` |
| Skill `skill_id` contains query | `+8` |
| Exact keyword match | `+10` |
| Partial keyword match | `+5` |
| Description contains query | `+3` |

Only positive-score hits are kept, sorted by descending score and then lowercase `name` (stable
for ties), clamped to `limit` (default `10`, max `25`).

## Known Gaps Addressed by `skill-issue`

1. **No cross-turn state or hysteresis:** `E1` scores every turn independently, allowing flicker
   near thresholds and repeated unacted recommendations.
2. **Metadata-only input:** ignores `SKILL.md` headings, body rules, and code tokens.
3. **No invocation budget or caching governor:** `E1` has no per-turn/minute/session POST caps,
   debounce window, or disposable score cache (addressed by `InvocationGovernor` and
   `~/.cache/skill-issue/scorer/scores.sqlite3`).
4. **No HTTP 5xx / 429 breaker protection:** transient server outages and rate-limit responses do
   not trip the `E1` cooldown breaker or record a monotone `Retry-After` embargo.
5. **No scope isolation or path containment:** `E1` assumes a flat catalog with no project
   shadowing, worktree isolation, symlink guards, or frontmatter validation/repair.
6. **Raw `choice` probability partitioning:** `E1` discards `"__none__"` rather than enforcing
   strict sentinel gating and margin ranking.

## Related Documents

- Architecture overview: [`overview.md`](overview.md)
- System One wire protocol: [`systemone-protocol.md`](systemone-protocol.md)
- Storage, cache, and config policy: [`storage-and-cache.md`](storage-and-cache.md)
- Algorithmic deltas (`E2`–`E5`): [`../research/algorithmic-deltas.md`](../research/algorithmic-deltas.md)
- Replay scenarios (`R01`–`R19b`): [`../benchmarks/replay-scenarios.md`](../benchmarks/replay-scenarios.md)
