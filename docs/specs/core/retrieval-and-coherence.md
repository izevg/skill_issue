# Retrieval, Coherence, and Ranking Specification (`v0.1.0`)

This specification defines the unified ingestion, candidate retrieval, System One semantic judging, coherence/drift tracking, and token-budget-aware ranking pipeline shared by push hooks and pull tools (`stdio MCP`, `CLI`).

Every upgrade beyond the clean-room baseline ([`../../arch/baseline-scoring.md`](../../arch/baseline-scoring.md)) addresses a measured defect and feeds into **one** activation policy — never competing heuristics.

## Pipeline Overview

```mermaid
flowchart LR
    LIB["~/.agents + scoped project roots"] --> ING["Continuous Indexer (SQLite WAL + FTS5)"]
    CTX["Privacy-Filtered Context Builder"] --> PRE["Stage 1: Scoped Hybrid FTS5 Shortlist"]
    ING --> PRE
    PRE --> JUDGE["Stage 2: /v1/systemone Judge (noul / choice)"]
    JUDGE --> COH["Stage 3: Coherence, Drift & Hysteresis"]
    COH --> POL["Stage 4: Budgeted Activation Policy"]
    POL --> OUT["Hook Recommendation / MCP Search Hits"]
```

### Shared Push/Pull Invariant

Push and pull use the same catalog resolution and scorer. Pass `Push` or `Pull(include_delivered)` through initial candidate selection and final eligibility. Push excludes current delivered bindings. Pull defaults to including them and can explicitly exclude them. An unbound pull has no delivery state to filter. Push still scores eligible prior recommendations and observes their EMA before applying the final cooldown/re-entry gate. Pull leaves session topic and EMA state alone.

## Stage 0: Continuous Body-Aware Ingestion

The indexer scans `~/.agents` (sole global root) plus any additive scoped roots configured in the centralized user config (`~/.config/skill-issue/config.toml`), resolves deterministic per-project shadowing (`project = 100 > extra = 50 > global = 10`, ties by `(scope_root_id ASC, rel_path ASC)`), and writes `skills` with FTS synchronization triggers inside one `BEGIN IMMEDIATE` transaction per batch:

- **Keyed by `(scope_root_id, skill_id)`** so project overrides safely shadow global skills without primary-key collision.
- **Change detection:** use `(mtime_ns, size)` and resource metadata as scan hints. Compute the [catalog fingerprint](../interfaces/mcp-and-cli.md#session-binding-rules-harness-namespaced--tamper-resistant) from the canonical bytes and sorted resource manifest. Verify the fingerprint against the actual bytes when serving a load.
- **Indexed fields:** `name`, `description`, `keywords` (frontmatter `keywords` + `tags` + optional approved RU/EN enrichment), `headings` (`H1`..`H6` outline), `body_text` (first up to `256 KiB` ending at a UTF-8 boundary for FTS indexing only. Original `SKILL.md` untouched).
- **Token estimate:** `token_estimate = ceil(utf8_bytes / 4)`.

## Stage 1: Hybrid FTS5/BM25 Ranking & Shortlisting (All Catalog Sizes)

Stage 1 defines a deterministic **lexical ranking path at ALL catalog sizes** (`|C| >= 0`):

- **For offline pull (`scorer.enabled = false` / `--offline`) or configured transient runtime outage (`transport` or a transport-origin `breaker_open`):** Stage 1 **always** runs across the entire eligible scoped catalog regardless of `|C|` (never skipped for small catalogs!).
  - Missing/invalid `SYSTEMONE_MODEL_URL` or `SYSTEMONE_MODEL_PIN` is **not** routed to Stage 1 — CLI/MCP refuse startup with exit `3` (see [`../../arch/systemone-protocol.md`](../../arch/systemone-protocol.md)).
- **For online semantic judging (`Stage 2`):**
  - When `|C| <= 64`, Stage 1 skips lexical scoring and passes all `|C|` eligible candidates directly to Stage 2 in canonical order (preserving 100% baseline recall on small catalogs with zero lexical-evidence overhead). **The lexical-floor kill-switch stays disabled on `<= 64` eligible candidates** — zero English matches on a non-English prompt do not imply irrelevance.
  - When `|C| > 64`, Stage 1 selects a shortlist of `<= shortlist_max` candidates. **Single canonical cap:** default `shortlist_max = 64` (1 `noul` chunk); configurable up to hard cap `128` (2 `noul` chunks of 64) in the centralized user config (`~/.config/skill-issue/config.toml`).

### Tokenization & RU/EN Cross-Lingual Bridge

1. SQLite FTS5 `unicode61 remove_diacritics 2` provides uniform case-folding across Cyrillic and Latin scripts.
2. Query decomposition splits on whitespace/punctuation, retains tokens of length `>= 2`, removes minimal EN/RU stopwords, and preserves hyphenated slugs both split and literal (`docx-ooxml` -> `docx`, `ooxml`, `"docx-ooxml"`).
3. Cross-lingual recall matches Russian queries against English `SKILL.md` files via bilingual `keywords` in frontmatter/enrichment plus prefix matching (`token*` for tokens of length `>= 4`).

### Weighted BM25 + Structural Score & Bounded Normalization

Stage 1 lexical scoring executes inside a **single `catalog_revision`-fenced read snapshot**.
Document frequency `df_V(t)`, average indexed token length `avgdl_V`, and corpus size `N_V` are
computed strictly over the project's **visible winning population `V`** (after deterministic root
precedence `project > extra > global`, using a narrow projection before hydrating selected rows) via
the FTS5 instance vocabulary. Rows belonging to hidden projects or shadowed lower-priority roots
never influence visible scores or rankings (`THM-RANK-05`).

SQLite tokenizes the original query spelling with `unicode61 remove_diacritics 2`. When a
prefix splits into several tokens, the tokens must be adjacent within one column and only
the final token accepts a prefix match. A heading contributes to both headings and body text.

The application applies eligibility and the mode-specific cutoff to winner keys and lexical
evidence. A single ordered batch then loads the selected records, including resource metadata.
Each read checks the same catalog revision. A publication between reads invalidates the request.
The [snapshot fence model](../../../formal/specular/retrieval/CatalogSnapshotFence.tla) covers
eligibility, optional lexical scoring and hydration. Small online catalogs proceed directly
from eligibility to hydration. Separate fault runs disable each subsequent revision check.

Population `C` is derived from `V` by use case:
- **Online semantic judging (push / online pull):** excludes blank-description skills (`recommendable = false`) plus use-case delivery/mute/workflow exclusions.
- **Lexical pull (offline / fallback):** retains valid active skills including blank-description entries per [`activation-and-formal-invariants.md`](activation-and-formal-invariants.md#unified-reset-eligibility-sentinel-conflict-pin--mute-semantics).

Frozen production field weights (`name=8.0, description=3.0, keywords=5.0, headings=4.0, body_text=1.0`, `k1=1.2, b=0.75`):

```text
idf_V(t)      = ln(1 + (N_V - df_V(t) + 0.5) / (df_V(t) + 0.5))
tf_w(d, t)    = 8*tf_name + 3*tf_desc + 5*tf_keywords + 4*tf_headings + 1*tf_body
raw_bm25_V(d) = sum_{t in Q} idf_V(t) * (tf_w(d,t) * (k1 + 1)) / (tf_w(d,t) + k1 * (1 - b + b * max(|d|, 1) / max(avgdl_V, 1)))
struct_bonus(d) = exact_id_hit (1.0) + project_scope_match (0.5) + active_continuity (0.25) + active_prereq (0.25)
raw_lex(d)    = raw_bm25_V(d) + struct_bonus(d)
```

Bounded normalization into integer basis points `[0..10000]`:
- **Scope of empty-lexical return:** strictly for **lexical pull** (both explicit offline lexical pull and implicit transient-outage lexical fallback) and the **`|C| > 64` Stage 1 shortlist**, if `query` yields zero usable tokens OR no skill satisfies `raw_lex(s) > 0`, return **empty list** (`count: 0`, `results: []`, explicit no-match).
- **Small online pass-through (`|C| <= 64`):** ALL eligible candidates pass through directly to Stage 2 semantic scoring regardless of configured `shortlist_max`, zero lexical tokens, or zero lexical matches (`THM-RANK-03` / `THM_RANK_03_MODES`).
- **Zero default lexical displacement (`|C| > 64`):** retain the exact ordered lexical prefix `L = take(clamp(shortlist_max, 1, 128), ranked_positive)`. Leave spare slots empty by default so unused slots cannot shift fallback `choice` groups or add upstream POSTs. Any displacement, Aho-Corasick multi-pattern concept trigger boost (Phase 2), or optional dense retriever (Phase 3) must pass the locked promotion gates.
- Otherwise, normalize against `norm_base = max(raw_lex_max, 1.0)` using `raw_lex(s) / norm_base` (or saturating `raw_lex / (raw_lex + 4.0)` when `absolute_lex_scoring = true`), then apply [basis-point quantization](activation-and-formal-invariants.md#2-deterministic-ranking-and-tie-breaking-thm-rank-).
- Sort strictly by `(-score_bps, scope_root_id, skill_id)` (`THM-RANK-01`, `THM-RANK-02`).

## Stage 2: Semantic Scoring (`/v1/systemone`)

Apply the [typed outbound preflight](../../arch/systemone-protocol.md#outbound-privacy-preflight-gate) to the complete logical request, including all catalog fields. Candidate selection and final activation use the same [use-case-sensitive eligibility contract](activation-and-formal-invariants.md#unified-reset-eligibility-sentinel-conflict-pin--mute-semantics). An initially empty eligible set returns no match without a network request. Required catalog fields removed by the outbound policy can instead produce `unavailable("privacy_policy_blocked")`.

Send up to 64 `noul` questions per chunk. Unsupported operation retries the entire set with `choice` groups of up to 15 skills plus `__none__`. For runtime choice results apply `g.none_bps == Some(n) && s.raw_bps > n` to both tiers. The passing margin `s.raw_bps - n` is the score observation. Invalid sentinel groups are rejected for both tiers with `choice_sentinel_invalid`. HTTP classification and fallback follow the [wire contract](../../arch/systemone-protocol.md).

## Stage 3: Coherence, Topic Drift, and Hysteresis

### 1. Deterministic Topic Signature & Drift (`topic_drift`)

For an accepted push turn, use the current turn and permitted dialogue focus. Unicode lowercase the text, split into maximal alphanumeric runs, remove tokens under two Unicode scalars and the versioned EN/RU stopword set. Count occurrences **before** selecting distinct tokens. Sort distinct tokens by decreasing count and ascending UTF-8 bytes, keep 32, hash each with SHA-256 and store the sorted unique first eight bytes as lowercase hex. SQL `NULL` means never observed or invalidated. JSON `[]` is a valid observed empty signature.

For current signature `A` and previous `B`, set `drift_bps = 10000` when `B` is absent or exactly one set is empty. Two observed empty sets yield `0`. Otherwise set `n = |A ∪ B| - |A ∩ B|`, `d = |A ∪ B|`, and compute `drift_bps = (2 * 10000 * n + d) div (2 * d)`. The entire drift comparison uses integer basis points `0..10000`. Reject an old or repeated turn sequence before modifying signature, scores or state.

### 2. Unified Reset Predicate & EMA Smoothing (Basis Points `[0..10000]`)

```text
should_reset(turn, s) :=
    last_topic_sig == None || topic_reset_pending || explicit_goal_change_cue
    || drift_bps >= drift_reset_bps || s.ema_prev_bps == None

ema_bps(s) :=
    if should_reset(turn, s) then score_bps(s)
    else (alpha_bps * score_bps(s) + (10000 - alpha_bps) * ema_prev_bps(s) + 5000) div 10000
```

`div` floors the nonnegative integer quotient (half-up). Defaults are `alpha_bps = 7000` and `drift_reset_bps = 7000`. Explicit goal or planning change is detected via versioned goal-change and planning-request recognition rules. An accepted push stores `Some(A)` and clears the session reset-pending flag. An unscored upstream failure can update the observed topic and expire recommendations on drift, but supplies no semantic probability or push.

### 3. Non-Shortlisted Prior Recommendations (Decay Observation)

Each eligible previously recommended binding omitted by the shortlist gets a synthetic `score_bps = 0` on a successful semantic turn. Apply the same EMA/reset and re-entry accounting, without treating that synthetic value as an admitted current candidate. A failed response chunk or a rejected sentinel does not create a valid scored candidate. A recommended binding that is scored but suppressed can arm re-entry below `required_exit_bps`. Ordinary push emission still requires the final cooldown or same-turn re-ask check. The session and binding updates follow the [FSM transaction](session-state-machine.md#registry-transitions).

## Stage 4: Precedence, Conflicts, Prerequisites, and Token Budgets

Use the [activation algorithm](activation-and-formal-invariants.md#unified-reset-eligibility-sentinel-conflict-pin--mute-semantics) directly for thresholds, eligibility, ranking, conflict, prerequisite ordering and push packing. Prerequisites are ordered only from the qualifying Optional pool: visit Required winners in rank order, then their direct Optional-pool prerequisites in canonical rank order. Deduplicate, skip promotion for conflicts with any Required winner, append the unpromoted pool in rank order and apply the Optional cap. Use the final rendered frame and cleared lists on budget abstention. Push hysteresis and cooldown calculations can continue on subsequent turns using accepted score observations regardless of push suppression.

## Invocation Governor (`InvocationGovernor`)

All push and explicit pull scorer evaluations pass through one pure domain governor before any cache read or HTTP send. Per-attempt physical POST debits are committed in `state.db` before sending (see [`../../arch/storage-and-cache.md`](../../arch/storage-and-cache.md) and [`../../arch/systemone-protocol.md`](../../arch/systemone-protocol.md)).

```rust
enum Profile { Adaptive, EveryTurn, PullOnly }
enum Limit { AtMost(std::num::NonZeroU32), Unlimited }
enum Decision {
    SkipLocal(SkipReason),
    ServeCache(ValidatedBatch),
    CallScorer(BatchPlan),
}
enum SkipReason {
    ObservationOnly, Duplicate, Empty, StableAck, Debounced,
    Budget, RetryAfter, InFlight, Unavailable(ScorerError),
}
struct Usage { turn: u64, session: u64, minute: u64 }
struct Admission { used: Usage, now_ms: u64, retry_until_ms: u64 }
fn decide(input: &JudgeInput, state: &Admission) -> Decision;
fn debit_one(state: &Admission, limits: &Limits) -> Result<Usage, SkipReason>;
```

### Exact First-Matching Guard Order

1. Invalid configuration, disabled route, invalid scope, stale generation, or immutable replay rejection → existing typed failure or no-op (zero spend).
2. Tool event, lifecycle event, duplicate prompt, or `pull-only` push → `SkipLocal(ObservationOnly | Duplicate)`.
3. `adaptive` push with a stable anchor, exact whole-message `StableAck` phrase, no material `TouchSet` delta, and no override → `SkipLocal(StableAck)` (before treating an empty ack query as a lexical miss).
4. Empty eligible semantic catalog or empty actual Stage 1 shortlist → `SkipLocal(Empty)`.
5. Complete typed preflight denied or active auth-origin denial → preserve privacy or auth error (zero cache reads, no weaker fallback).
6. Exact, valid, and fresh hit in `~/.cache/skill-issue/scorer/scores.sqlite3` → `ServeCache` (no debit, no breaker probe/reset; permitted during rate cooldown if still authorized).
7. `adaptive` push with the same authorized batch identity as the last admitted push in this generation, `elapsed < debounce_ms`, and no override → `SkipLocal(Debounced)`.
8. Busy owner, expired deadline, live transport breaker denial, active `retry_until_ms` backoff, insufficient budget, or unavailable durable state → `SkipLocal` with distinct reason (no queued retry).
9. Otherwise → `CallScorer` (claim owner, debit first send atomically, recheck per further physical POST).

### Skip Ledger Persistence & Pull Budget Error

- **Fresh skipped push prompt:** atomically persist its receipt, reservation, `last_applied_turn_seq` floor advance (fencing out older in-flight completions), and no-output verdict (`unavailable / none` with typed local skip reason, distinct from ordinary no-match). A skip supplies **no** EMA input, synthetic zero, re-entry, new recommendation, or delivery. Duplicates remain observational while an owner is in flight. For substantive unscored drift, follow expiry rules and retain `topic_reset_pending` until accepted scoring.
- **Explicit pull budget refusal:** return `SCORER_UNAVAILABLE` with reason `invocation_budget` under the standard error carrier.

### `StableAck` Rules

A **stable anchor** requires a prior committed complete semantic push observation in the same session, project, worktree, and generation with a nonempty topic, unchanged catalog/controls/endpoint/policy revision, no intervening unresolved substantive request or reset, and no material `TouchSet` delta. Match the **full** message (before clipping) against a versioned whole-message allowlist — English tokens (`ok`, `thanks`, `continue`, etc.) and Russian equivalents encoded in the table via Unicode escapes (`\u043e\u043a` = "ok", `\u0441\u043f\u0430\u0441\u0438\u0431\u043e` = "thanks", `\u043f\u0440\u043e\u0434\u043e\u043b\u0436\u0430\u0439` = "continue", etc.) — after Unicode lowercase, whitespace folding, and stripping only trailing `.` or `!`. Require zero attachments, paths, IDs, domain tokens, planning cues, goal changes, explicit re-asks, or questions. Never skip on length or low drift alone.

## Deferred Workspace Domain Evidence (`TouchSet` & `Focus`)

Completed workspace reads spend **zero** `/v1/systemone` calls and never store raw paths, directory names, command text, or stdout. Instead, each generation-scoped session maintains a bounded mask of at most 64 versioned domain bits:

```rust
struct TouchSet { strong: u64, weak: u64 }
struct Focus {
    pending: TouchSet,
    covered: u64,
    revision: u64,
    expires_ms: u64,
}
```

- **Eligibility:** accept only verified, replay-safe successful reads of literal workspace files (excluding skill roots, skill resources, any `SKILL.md`, out-of-scope paths, ambiguous operands, and failures). Strong bits map canonical manifests/extensions (e.g., `Dockerfile → docker`, `Cargo.toml → rust`, `.lean → lean`, `.tla → tla`, `.sql → sql`, `.rs → rust`); weak bits map allowlisted directory components (e.g., `migrations → sql`, `containers → docker`, `formal → verification`). Generic `.md`, `.txt`, and `.toml` are ignored.
- **Window & delta:** OR bits idempotently once per authenticated event. Pending age is bounded to **5 minutes** from the first touch (non-sliding). At the next accepted prompt, snapshot `P = pending` and compute `delta = P.strong & !covered`; material iff `delta != 0`. Weak bits only enrich Stage 1 local retrieval when it runs.
- **Local-only default:** `JudgeContext` wire state omits touch signals unless `[scorer.privacy."<endpoint_key>"]` sets `allow_read_signals = true`, which packs an allowlisted `READ DOMAINS` section last within the remaining state budget (never raw paths).
- **Atomic partial clear & window fencing:** on a committed complete semantic push, recheck `(scope, revision, expires_ms)` inside the commit transaction. Increment `revision` **only** when replacing a window (never on ordinary OR updates). If the window was replaced concurrently, leave the new replacement window's pending set intact. Within an unchanged focus, union `covered` with strong bits actually used in retrieval or allowed context, and clear only snapshot bits `P` so concurrent newer touches `N` outside `P` remain intact (`THM-RG-03`). On a substantive topic reset, replace `covered`. Explicit goal changes discard prior-task touches; fork and generation changes start empty; scope or vocabulary revisions clear both masks. Pull never consumes push evidence.

## Baseline Replay Oracles & Promotion Gates

These are offline oracles over recorded request inputs, thresholds, ordered catalog, per-chunk outcomes and host context matching [`../../arch/baseline-scoring.md`](../../arch/baseline-scoring.md). They use reference string order, coercions and stable sorting. Hybrid ranking, quantization, sentinel margin, EMA, budgeting and runtime privacy decisions are outside these offline replays.

### Push-hook baseline oracle

1. Replay baseline routing in source order: routing disabled yields `unavailable("disabled")`. No context yields `no_request`. Recorded open breaker yields `breaker_open`. Use the recorded ordered active catalog, excluding workflow keys and blank trimmed descriptions. An empty judgeable catalog yields `unavailable("no_catalog")`. Extract already-loaded keys from **all** messages and sort them. Judgeable catalog present but all loaded yields `NO_SKILL_NEEDED`, method `noul`, and no request.
2. Build context from the latest user message with list-content normalization, directive-block stripping and trimming. A string stays intact. A list joins nonempty string parts and nonempty `text` parts of type `text` with LF in list order. Other input is empty. If text is empty, try fallback user message content the same way. Dialogue is the last configured number of nonempty user/assistant turns before the latest user message (or all candidates prior to the fallback when none exists), user text cleaned as above. Combine the role text and first system message after removing known own closed blocks and bootstrap marker. If one role text contains the other keep the longer, else join with two LFs.
3. Render judge state in Unicode character lengths. Let `B = max(state_max_chars, 1000)`. Clip trimmed request to `floor(0.50B) - len("CURRENT REQUEST:\n")` and role to `floor(0.35B) + max(0, floor(0.50B) - len(request_section)) - len("AGENT ROLE:\n")`. Omit absent sections. Clip with head, `" … "`, tail, with the head taking the extra character. A limit at or below marker length takes the prefix. Remaining dialogue room is `B - sum(len(nonempty_fixed_sections)) - 2 * count(nonempty_fixed_sections) - len("RECENT DIALOGUE:\n")`. Pack newest first with `role: ` prefixes, 600 characters inclusive of prefix, accounting for one LF between turns. Stop at the first overrun and clip that line only if it is the first line and room exceeds 40. Emit selected turns oldest first. Join nonempty role, dialogue, request sections with two LFs.
4. Build ordered `noul` chunks of 64 in asked order with global keys `s<index>`, English instruction template, trimmed name/key fallback and trimmed first 600 description characters. Parse numeric `noul` values with baseline coercion rules (ignoring missing/uncoercible values and NaN, clamping others to `[0, 1]`). Evaluate all chunks, raise the first exception in chunk order, or merge successful maps in order and reject only an empty merged map. Only a typed unsupported first error retries all asked items.
5. For choice fallback, group in asked order by 15, use raw keys and option text plus `__none__`, gather all groups, then raise the first exception in group order. Parse only the `answers.skills.probabilities` map (skipping uncoercible values). Keep only asked keys per group and clamp to `[0, 1]`. Merge in group order and discard `__none__` entirely. An empty map is `bad_response`. Neither the sentinel requirement nor its margin participates. A final recorded transport exception maps to `transport`, other judge exceptions to `bad_response`.
6. Sort raw probabilities by `(-p, skill_id)`. Append when `p >= 0.65` and Required has room (3). Otherwise append when `p >= 0.35` and Optional has room (3). Use recorded thresholds when overrides differ. Empty lists yield `NO_SKILL_NEEDED`. Otherwise `SCORED`. When the verdict is unavailable, replay classic discovery separately using the recorded messages and the unavailable verdict. Classic discovery is required on a first user turn without a prior list, goal change, completed prior branch or new workflow request, unless pure continuation of an active workflow suppresses it. Preserve the reason and use the classic workflow snapshot for the output. Scored and no-skill verdicts remain router-active and use the workflow branches.

### Tool search baseline oracle

1. Replay baseline search with active metadata in recorded order and limit clamp (default 10 for absent or below one, max 25). If configuration yields no semantic client, run the keyword fallback.
2. Build baseline choice options with raw query. At or below 16 items, retain original order. Above 16, use up to 16 keyword-ranker hits in hit order, lookup by key, then pad to 2 with remaining real keys in case-insensitive lexical order. Preserve stable input order for equal sort keys. Use option formatting (`name or key`, description trimmed then clipped at 600 characters with `...` appended on clipping, no sentinel). Zero or one distinct option bypasses the request and runs keyword fallback.
3. Otherwise send the raw query as `state` and the recorded single choice question. The score client uses the same probability parser and returns no results upon a request failure or unusable response. Convert returned probabilities to hits in order `(-score, skill_id.lower())`, skipping unknown keys and scores `<= 0`. Take up to the clamped limit. If zero usable hits remain, run keyword fallback.
4. Use the baseline substring keyword ranker (`name=8, key=8, exact_kw=10, partial_kw=5, desc=3`; sort by descending score then lowercase name, stable for ties), using the whole trimmed lowercase query as a substring, adding each keyword contribution and keeping positive hits only. Return `query`, `count`, hit fields, and `ranker` only when exposed (`semantic` for usable semantic hits, `keyword` for the fallback).

Replay fixtures must distinguish no catalog, all loaded, blank descriptions, missing user context, classic fallback, dialogue clipping, empty and valid chunk merge, competing chunk errors, unsupported whole-set fallback, and scores with absent or high sentinels. For tool search include one option, an above-16 shortlist padded from zero and one hit, positive probabilities for unknown keys, zero positive matches, and tie ordering.

### Golden Fixtures & Promotion Gates

Every upgrade (Stage 1 FTS5 shortlist, Stage 3 EMA/hysteresis, RU/EN enrichment, token-budget ranking) is gated against a **frozen golden set + held-out eval split** (minimum representative baseline scenarios plus holdout multi-turn drift/RU-EN/compaction cases; see [`../../benchmarks/methodology.md`](../../benchmarks/methodology.md) §4 for locked holdout sizing):
- **Parity gate (before switching default from baseline):** `baseline_push` reproduces baseline decisions on golden fixtures with `0` unattributed divergences.
- **Upgrade promotion gate (holdout split):**
  - Required recall MUST NOT drop below baseline (target `>= baseline`, regression tolerance `0` on P0 fixtures).
  - False-activation rate / no-skill accuracy MUST improve or stay equal.
  - End-to-end total token cost (static + recommendations + loads + scorer tokens) MUST improve or justify any delta with documented task-success gain.
  - Negative results are published and rejected rather than merged.

## Related Documents

- Formal activation, ranking, hysteresis, and budget theorems: [`activation-and-formal-invariants.md`](activation-and-formal-invariants.md)
- Session delivery state machine: [`session-state-machine.md`](session-state-machine.md)
- Library format & governance: [`skill-library-governance.md`](skill-library-governance.md)
