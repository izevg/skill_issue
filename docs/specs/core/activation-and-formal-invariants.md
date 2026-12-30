# Activation Policy and Formal Invariants Specification

This specification formalizes the activation/hysteresis policy, deterministic integer basis-point ranking and tie-breaking, atomic-lease circuit breaker semantics, handle-bound path/symlink containment, and atomic idempotent harness config patching/rollback. Every invariant carries a unique ID ready for Wave 2 Lean 4 (zero `sorry`) and Z3 verification.

## 1. Activation Policy, Hysteresis, and Budgets

All probabilities and thresholds are represented in **canonical integer basis points** `bps ∈ [0..10000]` (where `10000` represents `1.0000`), eliminating signed-zero (`-0.0` vs `+0.0`), subnormal, and IEEE-754 rounding mismatches between Rust, Lean 4 (`Nat`/`Int`), and Z3 (`Int`).

### Parameters

- `0 <= required_exit_bps <= required_enter_bps <= 10000` (defaults: `5000`, `6500`)
- `0 <= optional_exit_bps <= optional_enter_bps <= 10000` (defaults: `2500`, `3500`)
- `optional_enter_bps <= required_enter_bps` and `optional_exit_bps <= required_exit_bps`
- `alpha_bps ∈ [1..10000]` (default: `7000`)
- `drift_reset_bps ∈ [0..10000]` (default: `7000`)
- `max_required : Nat` (default: `3`)
- `max_optional : Nat` (default: `3`)
- `max_recommendation_tokens : Nat` (default: `220`)

### Unified Reset, Eligibility, Sentinel, Conflict, Pin & Mute Semantics

For each candidate `s = (scope_root_id, skill_id)`:

1. **Observation and reset.** Use the [single topic and EMA algorithm](retrieval-and-coherence.md#stage-3-coherence-topic-drift-and-hysteresis) with integer drift and half-up rounding. Compute observations before push suppression. Read the state-machine rules for recording or resetting observations across turns.
2. **Eligibility.** Apply `eligible_base(use_case, s)` at candidate selection and recheck before final selection. It requires the current active scoped binding, a valid skill, no mute and no workflow-only flag. It also requires `!delivered_at_cur_binding(s)` when `use_case = Push` or `Pull(false)`. `Pull(true)` can include delivered items. Semantic candidates require a nonblank description. Lexical pull can include indexed blank-description skills. For scored choice candidates in either tier, additionally require `g.none_bps == Some(n) && s.raw_bps > n` as defined in [the wire contract](../../arch/systemone-protocol.md#typed-__none__-sentinel-retention--cross-group-selection-semantics). A push requires a valid online semantic observation.
3. **Effective thresholds.** `eff_req = required_exit_bps` only for prior Required without reset, else `required_enter_bps`. `eff_opt = optional_exit_bps` only for prior Required or Optional without reset, else `optional_enter_bps`. Push uses this session history. Pull is read-only and ranks against entry thresholds without writing or applying session EMA/hysteresis. Pin can meet the Required threshold after all hard gates. Push only then removes pending or suppressed recommendations using the [FSM's re-entry rule](session-state-machine.md#registry-transitions). Pin does not override suppression.
4. **Pre-budget partition.** Sort by the [stage-specific integer key](#2-deterministic-ranking-and-tie-breaking-thm-rank-). First scan that order for Required, taking up to `max_required` where the Required threshold or pin holds and there is no symmetric conflict with an accepted Required. Conflict is symmetric if either item names the other. Then form the Optional pool from remaining items meeting `eff_opt`, in the same rank order.
5. **Prerequisite order.** Traverse Required winners in rank order. For each winner, resolve its direct `requires` entries by the active scoped catalog, deduplicate and visit matching Optional-pool entries in canonical rank order. Promote each once to the front of the Optional pool in visit order if it does not conflict with any Required winner. Append the unpromoted Optional pool in rank order, then take the first `max_optional`. A missing, hard-excluded, below-threshold, already Required or conflicting prerequisite never receives promotion. A conflicting item can still appear as an ordinary Optional. No recursive expansion. This is the same algorithm used by retrieval.
6. **Packing.** Render each candidate frame deterministically with UTF-8 LF. A nonempty full frame starts with `Relevant skills:\n`, then one line per item in Required followed by Optional order, `- {Required|Optional}: {skill_id} — {name}\n`, then `Load with load_skill(skill_id).\n`. Escape line breaks and control characters in names as visible escapes. A compact frame contains only `Load with load_skill("{skill_id}").\n` for the final single Required item. Empty rendering is zero bytes. Measure each rendered variant once by `ceil(len(frame_bytes) / 4)` over the whole frame including separators, headers and footer. Cache that variant's bytes and use the same bytes if selected for host injection. Transport JSON escaping is outside this decoded model-visible frame.
7. **Overflow.** Try the full frame. On overflow pop Optional tails and retry, then pop Required tails while more than one remains. If one Required remains and its full frame is still too large, try the compact frame. If no nonempty frame fits, clear both final lists and emit zero bytes with reason `budget_exceeded`. If partition started empty, render zero bytes with ordinary relevance abstention. Push reports `SCORED` iff its final lists are nonempty and `NO_SKILL_NEEDED` otherwise, when activation received a valid score set. Upstream unavailability retains its own status. Pull uses the ordered tiers and result limit without packing a push frame.

### Activation Invariants (`THM-ACT-*`)

| Theorem ID | Formal Statement | Target Prover |
|---|---|---|
| `THM-ACT-01` | **Required & Optional Caps:** For all inputs and parameters, `\|required\| <= max_required` and `\|optional\| <= max_optional`. | Lean 4 + Z3 |
| `THM-ACT-02` | **Post-Hysteresis Abstention Equivalence:** `status = NO_SKILL_NEEDED` **iff** `required = [] && optional = []` after per-candidate hysteresis, sentinel, conflict, and budget steps (a previously `Optional` skill held in `[optional_exit_bps, optional_enter_bps)` is NOT prematurely killed by a global `optional_enter` pre-check). | Lean 4 + Z3 |
| `THM-ACT-03` | **Hysteresis Deadband Stability:** In the pre-budget partition, for a push candidate passing hard eligibility and emission gates, without reset and with capacity and no accepted Required conflict at its visit, when `required_exit_bps < required_enter_bps`: if `s.prev_tier = Required` and `required_exit_bps <= ema_bps(s) < required_enter_bps`, `s` stays `Required`. If `s.prev_tier = None` and `required_exit_bps <= ema_bps(s) < required_enter_bps` and `!pinned(s)`, `s` does NOT enter `Required`. | Z3 |
| `THM-ACT-04` | **Integer EMA Boundedness:** For all integers `p, prev ∈ [0..10000]` and `alpha ∈ [0..10000]`, `0 <= ((alpha * p + (10000 - alpha) * prev) + 5000) / 10000 <= 10000`. | Z3 |
| `THM-ACT-05` | **Mutual Exclusion of Symmetric Conflicts:** For any two skills `a, b` with `conflicts_sym(a, b) = true`, it is never true that both `a ∈ required` and `b ∈ required`. | Lean 4 + Z3 |
| `THM-ACT-06` | **Exact Rendered Token Budget Bound:** Every non-empty emitted push recommendation satisfies `ceil(len(emitted_frame_bytes) / 4) <= max_recommendation_tokens` (including headers, separators, and framing). | Lean 4 + Z3 |

## 2. Deterministic Ranking and Tie-Breaking (`THM-RANK-*`)

Define `quantize_bps(x) = floor(10000 × clamp(x, 0, 1) + 1/2)` in exact arithmetic (half-up). Validate finite numeric input before clamping. For JSON scores, interpret the validated JSON number lexeme as its exact decimal rational from sign, digits and exponent. Reject non-numbers and malformed lexemes. Compute the quotient with checked integer decimal arithmetic (or bounded digit comparison and rounding), with no intermediate binary float. For local finite IEEE-754 lexical components use the exact binary rational of the final normalized `f64` score at ingress (signed zero maps to zero). Rust checks the `0..=10000` conversion to `u16`. Lean/Z3 receive that integer, or use the same rational input as integers `num` and `den` with `den > 0` and verify `(2 * 10000 * clamp(num, 0, den) + den) div (2 * den)`. Encode scoped identities for the arithmetic model as unique ordinal pairs from bytewise UTF-8 order, with the same order as Rust `str::cmp`.

Use `(-order_bps, scope_root_id, skill_id)` at each stage, with distinct scoped keys after canonical selection. Stage 1 sorts lexical bps. Stage 2 uses quantized `noul` bps or the passing choice group's margin bps for its observation order. Stage 3/4 push sorts EMA bps before the Required/Optional partition and prerequisite ordering. Pull sorts current observation bps (lexical or semantic) before the same partition. Response order is Required, then Optional, then the remaining eligible lexical hits by lexical bps for lexical pull only, limited by `limit`. The response `score_bps` is the score used for ordering in that tier. Pin does not change that score. Baseline replay preserves its source float order separately.

Correspondence fixtures include exact decimal `0.35005 -> 3501`, `0.350049999 -> 3500`, `0.35015 -> 3502`, `0.00005 -> 1`, both signed zeroes `-> 0`, and values beyond the interval clamped to its endpoints. Check the exact binary tie `1/32 -> 313` and the adjacent representable values on both sides. Include equal-score distinct scoped keys, including the same skill ID at two different scopes.

| Theorem ID | Formal Statement | Target Prover |
|---|---|---|
| `THM-RANK-01` | **Strict Determinism (Permutation Invariance):** For any permutation `π` of candidate input list `xs` with unique `(scope_root_id, skill_id)` keys, `rank(π(xs)) = rank(xs)`. | Lean 4 |
| `THM-RANK-02` | **Integer Basis-Point Order (No Signed-Zero Anomaly):** For input with unique `(scope_root_id, skill_id)` identities, every adjacent pair `(a, b)` in `rank(xs)` satisfies `a.score_bps > b.score_bps` OR (`a.score_bps == b.score_bps` AND `(a.scope_root_id, a.skill_id) < (b.scope_root_id, b.skill_id)`). Quantizing `-0.0` and `+0.0` yields identical `0`. | Lean 4 + Z3 |
| `THM-RANK-03` | **Mode-Aware Shortlist Bound & Small-Catalog Pass-Through (`THM_RANK_03_MODES`):** For online semantic judging, `\|C\| <= 64` passes ALL eligible candidates through in canonical order regardless of configured `shortlist_max` (including `K = 1`), `hasTerms`, or zero lexical hits; for `\|C\| > 64`, returns `EmptyLexical` on empty terms or zero positive hits and otherwise returns the exact ordered positive-hit prefix of length `min(\|pos\|, clamp(K, 1, 128))`. For lexical pull, returns `EmptyLexical` on empty terms or zero positive hits and otherwise returns the exact ordered positive-hit prefix of length `min(\|pos\|, limit)`. | Lean 4 |
| `THM-RANK-04` | **Quantization Clamping & Finite Guarantee:** For any validated finite numeric input `x`, `quantize_bps(x) ∈ [0..10000]`, monotonic non-decreasing in `x`, with `quantize_bps(-0.0) == quantize_bps(+0.0) == 0`. | Z3 |

## 3. Circuit Breaker Semantics (`THM-CB-*`)

State tuple: `(mode ∈ {Closed, Open, HalfOpen}, consecutive_fails : Nat, open_until_ms : Nat, probe_owner : Option OwnerId, probe_lease_until_ms : Nat, probe_epoch : Nat)`.
Parameters: `failure_threshold >= 1`, `cooldown_ms > 0`, `probe_lease_ms > 0`.

| Theorem ID | Formal Statement | Target Prover |
|---|---|---|
| `THM-CB-01` | **No Network Call While Open:** If `mode = Open` and `now_ms < open_until_ms`, then `allow_request(state, now_ms) = false`. | Lean 4 |
| `THM-CB-02` | **Bounded Failure Transition:** From `Closed`, recording a tripping failure (`transport`, `transient_http` `408/429/500/502/503/504`, or `auth` `401/403`) increments `consecutive_fails`. When the kind is `auth` or the updated count reaches `failure_threshold`, `mode' = Open` and `open_until_ms' = now_ms + cooldown_ms`. | Lean 4 + Z3 |
| `THM-CB-03` | Each half-open lease has one owner and an epoch. Claim from Open at `now >= open_until` or take over at `now > lease_end`. Completion requires matching owner and epoch and `now <= lease_end`. Success and reachable non-tripping exhaustion (`unsupported`, `http_shape`, `parse`) close and clear failure count. Tripping failures reopen with origin and cooldown. Local transport/privacy policy rejection releases the live lease to Open with the prior origin. Older Closed completions cannot update a newer epoch. | Lean 4 + Z3 |

## 4. Path & Symlink Containment (`THM-PATH-*`)

Use one component walk parameterized by an opened trusted directory handle and expected final type. Discovery starts at the selected registered catalog root and returns the opened skill directory. Indexing reads `SKILL.md` through that handle. Resource and load reads start at that same verified skill directory, returning the opened regular file. Reopening a cached display path is never authorization. Resolve afresh from the pinned root when the process does not already hold the verified skill handle.

### TOCTOU-Safe Handle Binding & Portable Cycle Identity

1. Pin and verify the configured root as a directory with a stable identity by a trusted bootstrap. Hold a stack of opened directory handles from that root. Parse relative components before I/O. Reject an absolute path, drive/UNC/device prefix, NUL, Windows alternate stream or an attempt to pop the root. `.` consumes a step. `..` pops an already verified stack entry. Absolute link targets fail closed.
2. Open one component at a time, relative to the current parent handle, with no-follow semantics. On Unix use `openat` plus `fstat` and a stable no-follow link read mechanism. If a platform only supplies `readlinkat(parent, name)`, require rename exclusion for its identity binding. On Windows pin the root with `CreateFileW` and directory flags, use true handle-relative no-follow opens for descendants (a safe platform adapter over the NT root-directory handle operation) and get identity via `GetFileInformationByHandle`. Use reparse-point-open semantics before inspection and query the reparse buffer from that opened handle. Only a verified relative symbolic link is followed. Reject junctions, mount points, absolute links, unknown tags and non-local device traversal.
3. For a permitted symbolic link, read its relative target from the verified link, prepend those components to the remaining walk, and continue from the link's parent. Track active expansion identities `(dev, ino)` on Unix or `(volume, file_index)` on Windows until that expansion completes. Repeating one on the active expansion stack is a cycle. A later independent traversal of the same link is allowed. Reject cross-mount/reparse traversal, including same-device mounts when the adapter cannot rule them out.
4. Before accepting the result, prove rooted ancestry and stable identity through the final open. Use platform-enforced rooted resolution with an ancestry check at that open, or hold OS-enforced rename/reparent exclusion (including the relevant ancestor entries), or walk a verified immutable filesystem snapshot. A bare sequence of relative opens does not prove live ancestry when an opened ancestor can be moved outside the root mid-walk. If the selected platform/filesystem cannot prove membership or identity under the active writer model, return `EscapeDenied` without reading. Never fall back to path canonicalization, string prefix checks or a second pathname open after validation. Read bytes from the exact returned handle. A subsequent rename of the opened file does not authorize reading any replacement.
5. Charge one step for each component consumed (including components from link expansions), one for each link expansion, and use a bounded stack. Abort before step `257` or expansion `17`. Each platform callback must return a result or a bounded I/O failure under the adapter deadline. Record charged steps and expansions in containment tests. Include long paths with no symlinks and cycles below the cap.

### Complete Outcome Enumeration

| Outcome | Meaning |
|---|---|
| `Ok(OpenedHandle, CanonicalDisplayPath)` | Root membership, stable object identity and expected type verified. The display path is diagnostic. |
| `SymlinkLoop` | An active link expansion identity repeats. |
| `BrokenTarget` | A required entry or link target is missing. |
| `DepthExceeded` | Next step or expansion exceeds its finite bound. |
| `EscapeDenied` | Invalid or escaping path, prohibited reparse/mount, or membership/identity cannot be proven. |
| `PermissionDenied` | OS denies opening or inspecting a required object. |
| `InvalidFileType` | A required directory or final file has the wrong type. |
| `IoError` | Other OS/read errors or I/O deadline expiration. |

| Theorem ID | Formal Statement | Target Prover |
|---|---|---|
| `THM-PATH-01` | `Ok` implies a verified rooted component walk from the selected pinned handle to the returned handle. Discovery uses a registered root. A resource uses the verified skill directory. Reads use that exact result handle. | Lean 4 + Z3 |
| `THM-PATH-02` | /a/bc/x is outside /a/b by component identity. | Lean 4 |
| `THM-PATH-03` | Assuming bounded platform callbacks, a budget of 256 charged steps and 16 link expansions terminates in exactly one of the enumerated outcomes. | Lean 4 |
| `THM-PATH-04` | Invalid external input with NUL, absolute prefix or lexically escaping `..` returns `EscapeDenied` before filesystem access. Each expanded target is subject to the same syntax and anchored stack checks. | Z3 |

## 5. Atomic Idempotent Config Patching & Rollback (`THM-PATCH-*`)

### Guarded replacement

Use this primitive for setup/config patching, uninstall, library isolate/restore config changes, skill repair, and every rollback. Lock by canonical target and parent identity using a stable exclusive sidecar lock spanning verification, backup, replacement and post-image verification. Every cooperating writer must take that same lock before modifying the target or substituting its ancestors. Check lock ownership and retained parent identity before replacement. Under that contract, intervening cooperating writes are excluded. A native conditional replacement primitive may satisfy the contract if it verifies the exact pre-image and directory entry at replacement.

1. Plan against exact bytes and target identity. Parse and compute the replacement without writes. Stop on parse failure. Record both SHA-256 images, using a separate `absent` image variant for file creation/removal. For setup retain `harness_id`, target path, owned entries and precisely which parent containers were created by setup. Remove an owned container only when empty after unpatch.
2. Under the guard, verify the live pre-image hash and target identity. Preserve its exact bytes in durable backup storage with canonical target, operation/scope, expected pre/post-image hashes, and an operation ID. Sync the backup and manifest files and directory before target replacement. Prepare the sibling temporary file with appropriate ownership and permissions, sync it, check the live pre-image and identity again, then atomically replace and sync the target directory using the platform durability equivalent. For removal use the guarded atomic directory-entry removal and sync the parent. Report a storage error if the required durability primitive is unavailable.
3. Read and hash the resulting entry from a handle under the guard and compare to the intended post-image, including absence where applicable. Revalidate schema where applicable. Success requires that verification. On mismatch before replacement, stop with `PRE_IMAGE_MISMATCH`. On post-image/validation mismatch, stop with `POST_IMAGE_MISMATCH`. Retain the planned images, durable backup of the last securely read pre-image, and durably archive safely readable conflicting bytes and observed hash. Require explicit operator confirmation of a fresh plan and expected current SHA-256 before retry or recovery. A rollback is a new guarded write whose expected pre-image is the verified prior post-image and whose proposed post-image is the stored prior pre-image. Recovery from an observed mismatch uses the operator-approved fresh baseline and a new durable backup.
4. For a target with possible non-cooperating OS writers and no native conditional replacement, automated apply refuses. An operator may confirm a maintenance window and the exact pre/post-image plan. Even then, use the same lock, durable backup, immediate pre-image verification and post-image verification. A foreign edit inside the read-check-rename interval can evade detection or be overwritten despite those checks. Ordinary rename supplies atomic visibility only. The no-clobber guarantee applies only with cooperative exclusion or a verified conditional primitive. A mismatch aborts any further changes, including automatic restore. The operator must reconfirm after a mismatch. A force switch cannot bypass the checks.

| Theorem ID | Formal Statement | Target Prover |
|---|---|---|
| `THM-PATCH-01` | Applying the same patch twice produces the same parsed structure as applying it once. | Lean 4 + Z3 |
| `THM-PATCH-02` | Unpatching twice with the same ownership record produces the same structure as unpatching once. | Lean 4 |
| `THM-PATCH-03` | Patch and unpatch preserve all foreign entries, payloads and relative order under the guarded write contract. | Lean 4 |
| `THM-PATCH-04` | With no initially owned entries and complete created-container provenance, unpatch after patch restores the original document structure. | Lean 4 |
| `THM-PATCH-05` | A parse or guarded pre-image failure performs no target replacement. Under the writer-exclusion or true conditional replacement hypothesis, the operation has the expected pre-image at replacement. Reported success requires verifying the post-image. | Lean 4 |

## 6. ReadGuard, TouchSet & InvocationGovernor (`THM-RG-*`, `THM-GOV-*`)

| Theorem ID | Formal Statement | Target Prover |
|---|---|---|
| `THM-RG-01` | For every binding and read, any range, filter, pipe, redirection, truncation, transformation, or unverifiable success implies no full-success event and no new presence (`!present(b) && present(b')`). Existing delivery is preserved under a read-only observation. | Lean 4 + Z3 |
| `THM-RG-02` | New native presence implies `FullReadCandidate` and exactly one authorized branch: matching live pending success or verified unsolicited success with no pending slot. Conversely, a fresh accepted full witness for an absent eligible binding establishes presence and the same suppression as MCP/CLI. | Lean 4 + Z3 |
| `THM-RG-03` | A workspace touch leaves binding, prompt sequence, EMA, output, and POST count unchanged; repeating the same event is idempotent. For an unchanged focus, consuming snapshot `P` from `P ∪ N` retains every bit of `N` outside `P`. Invalidation and fork transfer zero touch evidence to the new generation or child. | Lean 4 + Z3 |
| `THM-GOV-01` | At a fixed sampled instant, a grant adds exactly `1` to every applicable counter within its finite limit and denial adds `0`. Each physical send consumes a distinct committed permit. For fixed limits and nondecreasing admission time, every rolling minute has at most `M` admissions. No grant occurs during `retry_until_ms` backoff, forbidden breaker state, or after deadline. Turn and session counters never decrease; only expiry decreases the minute count. | Lean 4 + Z3 + Specular TLC |
| `THM-GOV-02` | Serving cache implies current authorization, freshness (`0 <= now - created < TTL`), complete validated observations, and equality of all typed key fields (ordered mapping, group boundaries, policy, scope, and mode). Skips and cache hits grant zero permits and never directly establish delivery. | Lean 4 + Z3 |

## Wave 2 Verification Strategy

- **`formal/lean/`**: Pure Lean 4 models with zero `sorry`, proving structural/inductive theorems (`THM-SM-01`..`12`, `THM-RANK-01`..`03`, `THM-CB-01`..`03`, `THM-PATH-01`..`03`, `THM-PATCH-01`..`05`, `THM-ACT-01`, `02`, `05`, `06` active on this branch; `THM-RG-01`..`03`, `THM-GOV-01`..`02` landing in parallel Wave 2.5B/C/D).
- **`formal/z3/`**: SMT proofs over integer basis points and bounded interleavings (`THM-ACT-01`..`06`, `THM-RANK-02`, `THM-RANK-04`, `THM-PATH-04`, `THM-SM-07`, `THM-SM-11`, `THM-CB-02`, `THM-CB-03`, `THM-PATCH-01` active on this branch; `THM-RG-01`..`03`, `THM-GOV-01`..`02` landing in parallel Wave 2.5B/C/D).
- **`formal/specular/`**: TLA+/TLC concurrency checks (3 baseline models active on this branch; planned Wave 2.5 governor model landing before Wave 3 product code merges).
- **Rust correspondence tests:** `proptest` suites in `skill-issue-domain` and `skill-issue-setup` exercising the exact Rust functions against every theorem above.
