# Algorithmic Deltas Over the Baseline Anchor (v0.1.0 Design)

**Date:** 2026-12-28
**Baseline reference:** Clean-room baseline scoring contract ([`../arch/baseline-scoring.md`](../arch/baseline-scoring.md)).
**Discipline:** First implement the baseline anchor (`E1`) with behavioral-equivalence tests. Every upgrade below is an **isolated, independently toggleable hypothesis** mapped to one stage of the single pipeline:

```text
context -> retrieval -> scoring -> activation policy -> delivery -> observation -> evaluation
```

No delta ships enabled by default unless it passes its pre-frozen holdout acceptance gate without latency or end-to-end token regression.

---

## 1. Baseline Anchor Characteristics (`E1` Equivalence Spec)

Defined in [`../arch/baseline-scoring.md`](../arch/baseline-scoring.md):

- **Endpoint & protocol:** `POST /v1/systemone`. In `skill-issue` runtime configuration, `SYSTEMONE_MODEL_URL` and `SYSTEMONE_MODEL_PIN` are mandatory explicit settings (no floating/unspecified alias defaults).
- **Pre-filtering already-loaded skills:** Excludes already-loaded skills from `asked` *before* calling `/v1/systemone`. When `asked` is empty (every judgeable skill is already loaded), returns `NO_SKILL_NEEDED` with **zero provider calls**. `E1` must reproduce both the mixed loaded/unloaded exclusion (`asked` contains only unloaded keys) and the zero-call short-circuit (`R08`).
- **Scoring strategy:** Calls `noul` in chunks of `64`; falls back to `choice` with the `"__none__"` sentinel in slices of `15` only on unsupported HTTP statuses (`400`, `404`, `405`, `415`, `422`).
- **Input signal:** `name` + `description` only (skill body is ignored; skills with empty description or workflow keys are dropped from judging).
- **Configurable thresholds:** Default `required = 0.65`, `optional = 0.35`, `max_required = 3`, `max_optional = 3`, and `state_max_chars = 6000` (min `1000`). Candidates with `probability >= required` exceeding `max_required` overflow into `optional` (tested explicitly in `R05b`). Both configurability and defaults are part of `E1` equivalence.
- **Circuit breaker:** Cooldown `60.0 s` records failure **only when `verdict.reason == "transport"`** (`kind == "transport"`). HTTP 5xx and parse failures map to `reason="bad_response"` and do **not** trip the breaker in `E1` (`R14a` vs `R14b`).
- **Stateless policy gaps:** No cross-turn hysteresis/dwell, no conflict/exclusion suppression, no `version_hash` invalidation after compaction, and no token-budget optimization beyond `max_required` / `max_optional`.

---

## 2. Delta A — Context Stage: Pollution-Resistant Multi-Turn State & Compaction Anchors

- **Problem in baseline:** Prior flawed assistant turns can contaminate intent extraction in multi-turn conversations (*AC3*, `arXiv:2611.00518`, §5.1, where **AC3 Gated Reset** closed 55–84% of the gap from the full-context baseline to the assistant-omission comparison oracle on 3 of 4 difficulty-selected *Lost in Conversation* replay tasks and exceeded that oracle on the 4th; transferring this finding to skill routing is a hypothesis). Short follow-ups ("continue", "fix that") lose intent without continuity anchors, and compaction disrupts delivery state.
- **Design upgrade (self-contained, baseline-compatible inputs):**
  1. Split `JudgeContext` into two explicit channels:
     - **Stable project scope** (cached in SQLite by content hash): `AGENTS.md`, `README.md`, nested scoped instructions, repo/worktree root. Signals *relevance priors*, never auto-activates skills.
     - **Volatile turn channel:** Prioritize the current user message, recent user-only constraints/corrections, and compact structural tool/file facts (edited extensions, failing command name). Down-weight or omit verbose assistant prose unless resolving explicit anaphora ("that file", "option 2").
  2. Persist a compact **active task anchor** (active skill IDs, `version_hash`, normalized topic tokens, `last_active_turn_seq`, `last_score`, `delivery_state`) in embedded SQLite (`~/.cache/skill-issue`, WAL mode). On compaction/resume/fork, transition prior `delivered` rows to `unknown` (not blindly `delivered`, not wiped to blank).
- **Standalone operation (`E1+A`):** Operates directly on `E1`'s full unloaded catalog and unmodified `0.65 / 0.35 / 3 / 3` thresholds—zero dependency on Deltas B, C, or D.
- **Hypothesis `H-CTX-1`:** User-weighted context + persistent task anchor improves follow-up Recall@3 and eliminates drift-induced false drops on short acknowledgements vs `E1`.

---

## 3. Delta B — Retrieval Stage: Body-Aware Hybrid FTS5/BM25 Pre-Filter & RU/EN Cross-Lingual Support

- **Problem in baseline:** Sending every skill's `name` + `description` to `/v1/systemone` scales poorly at 100+ skills and ignores discriminative body content (*SkillRouter* v5, `arXiv:2603.22455v5`: 37–44 pp Easy/Hard-average Hit@1 drop when hiding body). Pure English lexical matching fails on Russian user prompts against an English skill catalog.
- **Design upgrade (zero mandatory ML runtime; embedded SQLite WAL + FTS5):**
  1. **Structured FTS5 index** over canonical read-only `~/.agents` with field-weighted BM25 (`bm25(table, w_name, w_desc, w_headings, w_code_tokens, w_body, w_aliases)`):
     - `name` & YAML `metadata` tags
     - `description` (frontmatter)
     - `headings` (Markdown H1–H3 procedural steps)
     - `code_tokens` (pre-tokenized identifiers preserving `snake_case`, `camelCase`, `kebab-case`, CLI commands, file extensions, env vars, error types alongside split sub-tokens)
     - `body` (procedural rules, verification commands, exclusion clauses; bounded per skill to avoid boilerplate length bias)
     - `aliases` (index-time bilingual RU↔EN technical glossary expansion + optional virtual contrastive cues modeled on *Skill++* `arXiv:2611.00544v1`—never mutating `SKILL.md` on disk)
  2. **Unified Anchor Eligibility & Total Order (Single Rule for BOTH Reservation and Overflow):**
     - **Standalone input source:** When running standalone (`E1+B`), anchors come from `E1`'s previous-turn recommended/loaded skill ledger (`session_last_verdict`). When combined with Delta A (`E3`), anchors come from Delta A's persistent `active_task_anchors`. Zero cross-delta hard dependency.
     - **Eligibility:** An anchor is *eligible* iff: (i) it belongs to the same `(session_id, project_scope)`, (ii) the skill exists and passes validation, (iii) `delivery_state` is **not** `delivered` at the matching `version_hash` (confirmed-delivered skills are already excluded from `asked`), and (iv) `version_hash` matches current disk state (if `version_hash` differs, mark `stale` and evict from reserved anchors—it can still re-enter via RRF fill for one refresh check).
     - **Single strict total order** for *both* slot reservation and overflow eviction:
       `(last_active_turn_seq DESC, last_score DESC, skill_id ASC)`
       with **integer slot cap** `A_max = floor(min(6, M / 4))` (so for `M = 64`, `A_max = 6`; for `M = 16`, `A_max = 4`).
     - **Allocation steps:**
       1. Sort all eligible anchors by the total order above.
       2. Reserve the first `min(count(eligible_anchors), A_max)` anchors into the shortlist **before** RRF fill.
       3. Any remaining eligible anchors beyond `A_max` are recorded as `anchor_overflow_evicted` (exact IDs logged to telemetry; **not** silently dropped).
       4. Fill remaining `M - count(reserved_anchors)` slots from non-reserved unloaded candidates ranked by `(rrf_score DESC, skill_id ASC)`.
  3. **Pass-through mode:** When `count(unloaded_judgeable_catalog) <= 64`, skip truncation so zero recall is lost; attach compact extracted body-trigger cues to option text.
- **Hypothesis `H-RET-1`:** Body-aware FTS5 + code-token + RU/EN glossary RRF cuts scorer input tokens ≥50% on catalogs ≥150 skills while preserving `Recall@M >= 0.98` vs full-catalog judging, prevents eligible anchor eviction (`R19`), and cuts the RU/EN Recall@5 gap ≥50% vs `E1`.

---

## 4. Delta C — Scoring Stage: Calibrated Abstention & `choice` Grouping Hypotheses

- **Problem in baseline:**
  1. `noul` yields independent marginals $p_i \in [0, 1]$ (multi-label), whereas `choice + __none__` yields simplex probabilities $\sum_{j \in G} p_j + p_{\text{none}} = 1$ inside groups of 15. Identical `0.65 / 0.35` cutoffs cause mass splitting across complementary skills and chunk-membership sensitivity.
  2. *Sys1Cal-v1* (`arXiv:2609.35342`) shows binary `Choice` suppresses latent uncertainty $P(U)$.
- **Design upgrade (self-contained, baseline-compatible inputs):**
  1. Use [parity protocol §5](../benchmarks/parity-protocol.md#5-score-validation-partition-and-promotion-metrics) for score validity, the exact none-relative transform, sentinel veto, caps, ranks and turn decisions. This is the procedure for both standalone and combined Delta C. The scores used for probability metrics precede veto and caps. Partition, decision and ranks follow them.
  2. **Deterministic `choice` grouping rule (zero cross-delta dependency):**
     - **Standalone (`E1+C`):** Sort candidates lexicographically by `skill_id ASC` (baseline-compatible, no Delta B required) before slicing into contiguous groups of 15.
     - **Combined (`E4`):** Sort candidates by `(lexical_rrf_rank_ASC, skill_id ASC)` before slicing.
     - **Honest scope:** Deterministic sorting guarantees *reproducibility for a fixed candidate list*; it does **not** guarantee invariance to chunk membership or competing options across groups. Stability is measured empirically as *keyed decision flip rate* under regrouping and option-order permutations in `R18` and `parity-smoke-v1.jsonl` (`P06`/`P07`/`P08`).
  3. **Fallback transparency:** Record `scoring_method` (`noul` | `choice`) and `degraded_reason` (`transport` | `timeout` | `http_5xx` | `bad_response` | `breaker_open` | `error`) explicitly; never emit synthetic probabilities.
- **Hypothesis `H-SCR-1`:** Primitive-calibrated profiles (fitted strictly on `val` via Platt/temperature scaling or isotonic calibration when probability calibration fails) + exact $r_i$ + per-group sentinel veto reduce Brier/log loss/ECE and FAR (`R02`), recover complementary pairs under `choice` (`R05`), and keep the holdout keyed flip rate ≤5%. R18 exercises the known sensitivity to group membership, with two of four keys changing in the regrouped variant.

---

## 5. Delta D — Activation Policy: Hysteresis, Dwell/Cooldown, Conflict Suppression, and Token Budget

- **Problem in baseline:** Stateless per-turn cutoffs cause flickering near `0.65`, repeat unacted recommendations every turn, and can suggest conflicting near-duplicate skills together.
- **Design upgrade (self-contained, baseline-compatible inputs):**
  1. **Schmitt-trigger hysteresis per `(session_id, skill_id)`:** enter at `s_t >= tau_enter`, retain while `s_t >= tau_exit` (`tau_exit < tau_enter`).
     - **Topic-drift override (zero cross-delta dependency):** In standalone `E1+D`, measure topic overlap against the previous turn's recommended skill set / user-prompt token Jaccard (no Delta A anchor required); in `E5`, use Delta A's persistent task anchor. Override retention immediately when overlap `< 0.25` and a new winner satisfies `s_t >= tau_enter + delta_switch` (default `delta_switch = 0.05`).
  2. **Dwell & cooldown counters:** `min_dwell_turns = 1` (prevents immediate flip-flop on clarifications); `re_recommend_cooldown_turns = 3` (suppresses repeating an ignored recommendation unless explicitly requested, score jumps `>= 0.20`, or cooldown expires). Confirmed `delivered` at matching `version_hash` and valid context generation is hard-suppressed; `stale` / post-compaction `unknown` permits one refresh notice.
  3. **Conflict suppression vs complementarity:** Near-duplicate skills (explicit `conflicts`/`supersedes` metadata or normalized heading/code-token Jaccard `>= 0.60`) emit only the winner unless the top-two score gap is `< 0.08` (emitting one disambiguation pair). Declared dependencies and complementary pairs stay intact.
  4. **Token-budget-aware selection:** Cap push recommendations (`max_required=3`, `max_optional=3`, motivated by *SkillsBench* v1 focused-bundle finding) and optional utility penalty `score(s) - lambda_tok * norm_tokens(s)` (default `lambda_tok = 0` until holdout justifies `> 0`).
- **Hypothesis `H-POL-1`:** Hysteresis + cooldown + conflict suppression + delivery-state dedup cuts unacted repeat recommendations ≥50% vs comparator without increasing topic-switch drift latency past 1 substantive user turn.

---

## 6. Experiment Matrix: Explicit Arm Pairs, Uncertainty & Promotion Gates

Freeze the metrics, thresholds, margins and split before `holdout`. Require at least five paired clean-worktree trials per task and arm, using the same task, trace and trial seed for both members of each pair. The bootstrap unit is the preregistered **task family**, including all its paired trials, all ordered turns and the RU/EN variants if paired. Draw the same number of families with replacement within each preregistered stratum (primitive, catalog-size band and language-pair status), retaining both arms and every observation within each sampled family. Use 10,000 resamples with a fixed seed of `20261228`. Recompute each statistic on each sample. Use sorted nearest-rank percentiles at 0.025 and 0.975 for the interval. An undefined point estimate or required interval fails its gate. Keep exact sample and comparator membership in the report.

For every promoted comparison require three non-regression gates in addition to its primary gate. Use the **lower** 95% bound of the accepted-task-rate difference (arm minus comparator) `>= -0.01`. Use the **upper** bound of the relative difference in reconciled billed tokens per accepted task `(arm / comparator) - 1 <= +0.02`. The tokens numerator includes all trials and the denominator counts accepted trials. Use the **upper** bound of the foreground latency p95 difference `<= +25 ms` and of the arm's absolute warm p95 `<= 2000 ms`. Compute each p95 from the pooled warm hook times using nearest-rank `ceil(0.95 × N)`, then subtract the comparator p95 within the resample. A zero comparator token denominator or zero acceptances makes the relative token gate undefined.

**Scored units.** For follow-up continuity, each preregistered eligible short follow-up turn with a nonempty adjudicated ongoing skill set scores 1 if all its gold skills still have active anchors at the end of the turn, and 0 otherwise. For E1 derive the same active view from its current recommendation/load ledger, with no historical carry-over. Use the mean over eligible turns and compare arm minus comparator. An unaffected confirmed load counts toward continuity. For Choice complementary-pair recall, each adjudicated unordered pair of distinct required skills on a Choice turn is one unit. Count it as recovered iff both members are final required after veto and caps (E1 uses its raw Choice partition). Divide recovered pairs by all labeled pairs, including pairs on error turns as misses. Report arm minus comparator, keeping multiple pairs on one turn and all turns of a task together in the bootstrap.

For B, Recall@M is the fraction of full-catalog judge-positive keys retained, summed over turns with at least one positive key. Judge-positive means final required or optional for the full-catalog comparator. RU/EN Recall@5 is macro recall over the same labeled paired tasks in each language, using retrieved exemplar order in the arm and full-catalog score order in the comparator. The gap is `abs(RU − EN)`. Scorer input token ratios use the same paired calls on catalogs of 150+ skills, with all chunks summed. For C, compare binary Brier and ECE on common valid keyed scores and Abstention F1 on common valid turns, with each primitive reported separately and all promoted primitives required to pass. Use the units and formula in parity protocol §5. The keyed flip rate pools changed final classes over requested keys for preregistered control/permutation variant pairs. Each valid pair contributes every candidate key once per comparison. Any missing or invalid variant fails the replay/calculation for that pair. R18 reports a regrouping stress example independently of the locked-holdout stability threshold. For D, sum unacted repeat recommendations over eligible follow-up turns, sum confirmed-delivered and retry duplicates over their eligible events, and gate the maximum drift delay across all labeled topic switches, measured in substantive user turns. A switch with no correct recommendation before the end of its observation window fails the drift gate.

| Arm | Baseline-compatible inputs | Comparator | Primary locked-holdout gate |
|---|---|---|---|
| `E0` | Native harness with all leaf skills | — | Measure tokens and task acceptance as reference results. |
| `E1` | Full unloaded catalog and baseline thresholds and breaker | `E0` | Exact equivalence on R01, R05b, R08, R14a and R14b. |
| `E1+A` (`E2`) | `E1` plus context and persistent anchors | `E1` | Follow-up continuity delta point estimate `>= +0.10` and lower 95% bound `> 0`. Post-compaction duplicate count `= 0` and context-build p95 `<= 5 ms` by point estimate. |
| `E1+B` | Standalone retrieval, using the E1 ledger | `E1` | Point estimates for all gates. Recall@M `>= 0.98`, scorer input tokens `<= 0.50 × comparator`, RU/EN Recall@5 gap `<= 0.50 × comparator`, EN Recall@5 delta `>= -0.01`. |
| `E3` | `E2` plus retrieval, using Delta A anchors | `E2` | Same point-estimate B gates against `E2` and exact reservation and eviction in R19/R19b. |
| `E1+C` | Standalone scoring, Choice sorted by skill ID | `E1` | Point estimates for all gates. Brier delta `<= -0.005`, ECE delta `<= -0.01`, Abstention F1 delta `>= +0.05`, Choice complementary-pair recall delta `>= +0.15` and keyed flip rate `<= 0.05`. Apply the comparator exceptions below. |
| `E4` | `E3` plus scoring with RRF grouping | `E3` | Same point-estimate C gates and exceptions against `E3`. |
| `E1+D` | Standalone activation policy with prompt Jaccard | `E1` | Point estimates for all gates. Unacted repeats `<= 0.50 × comparator`, confirmed-delivered and retry duplicate counts `= 0`, and maximum drift `<= 1` turn. |
| `E5` | `E4` plus activation policy with persistent anchors | `E4` | Same point-estimate D gates against `E4`. |

Exceptions for C use the paired **comparator** point estimate on the same locked holdout and primitive. If comparator Brier is `<= 0.05`, require Brier delta `<= 0.000`. If comparator Abstention F1 is `>= 0.95`, require F1 delta `>= 0.000`. The confidence intervals are reported for primary statistics that use point-estimate gates. Fixture equality and zero-count checks are exact. For a comparator gap or repeat count of zero, apply the multiplicative bound as written and require zero in the new arm.

Negative results are recorded openly in `docs/benchmarks/`. After any tuning informed by a holdout failure, re-evaluation requires a **fresh preregistered holdout** (`docs/benchmarks/methodology.md` §4).
