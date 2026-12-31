# Session Delivery State Machine Specification

A skill is present in model context only after verified full delivery for the current scoped binding, fingerprint and generation. The total transition is `step : Registry × Event -> Registry × Effect`. The registry contains live sessions, their scoped binding maps, the active catalog mapping per project, event/turn receipts, and retired-session tombstones.

## Dimensions of State

- Session identity is the verified pair `(harness_id, host_session_id)`, with any child ID encoded as a distinct, typed host identity. It includes the project/worktree association, generation (initially `1`), phase and explicit pin/mute controls. The active scoped key is the current shadowing winner `(scope_root_id, skill_id)` for that project.
- Each binding stores the catalog fingerprint `fp`, generation, state, scores, prior tier, recommendation count, re-entry flag and last recommendation/applied turn sequences. A pending invocation records its scoped key, session, channel, ID, fingerprint, generation, deadline and staged byte evidence. Pending fields are empty outside `load_requested`.
- `discovered` means indexed with no active recommendation, `eligible` means scored and available, `recommended` means a push was recorded, and `load_requested` means a correlated read is pending. `delivered` requires the evidence below. `unknown` marks inconclusive correlated delivery, and `stale` marks invalidated binding metadata.
- `is_present_in_context(b)` means `b.state == delivered` and the binding is the current active scoped key with matching `fp` and `gen`. Recommending and loading use the same scoped identity as catalog resolution.
- The session records the latest reserved prompt event time (initially `-1`) and the generation-scoped turn reservation before scoring. The session and each binding store `last_applied_turn_seq` (initially `0`). The session allocates `next_turn_seq` (initially `1`) as specified in [storage](../../arch/storage-and-cache.md#cross-process-concurrency--idempotency). Cooldown uses `turn_seq - last_recommended_turn_seq >= cooldown_turns`, default `2`. The absent value for `last_recommended_turn_seq` is SQL `NULL`.

## Strict Verified-Delivery Rule

An authenticated result enters the terminal dispatch only if this single predicate succeeds:

```text
terminal_ok(r, s, b) :=
    authorized_host(r.provenance, s.host_identity, s.project, r.channel)
    && r.session == s.key && r.scoped_key == b.key == active_key(s, b.skill_id)
    && b.state == load_requested && b.pending exists
    && (r.invocation, r.channel, r.fp, r.gen) ==
       (b.pending.id, b.pending.channel, b.pending.fp, b.pending.gen)
    && r.fp == b.fp == active_catalog_fp(s, b.key) && r.gen == b.gen == s.gen
    && valid_terminal_evidence(r, b.pending)
```

`valid_terminal_evidence` accepts a success only before or at the pending deadline, when the pending invocation was marked whole-file, with a verified host model-visible receipt for the entire canonical UTF-8 file, matching both the staged file digest and byte count and the active catalog fingerprint. The receipt must attest successful display in full with no range, omissions, transformations or truncation. For a correlated failure or partial result it requires a trusted terminal report that identifies the same invocation and reason. For a timeout it requires the local trusted scheduler's correlation record for that exact pending tuple and a sampled time strictly after the deadline. In this case the scheduler acts for the initiating host and channel. Failed or partial reports do not claim receipt of full bytes. Stale, mismatched or unverifiable terminal input is a `NoOp` before dispatch. See the [host acknowledgment contract](../interfaces/mcp-and-cli.md#session-binding-rules-harness-namespaced--tamper-resistant).

### Verified vs Unverified Native Reads (`ReadGuard`)

`NativeReadObserved` is a distinct unsolicited event. It requires authorized native-read evidence of the exact active scoped file, full model-visible bytes with matching file digest and byte count from the active catalog snapshot, current generation and an authenticated host tool-use identity. Its deduplication key is the typed native-read event identity derived from the host session, generation and immutable tool-use identity. It is eligible only when there is no pending invocation. A matched native pending invocation instead uses the same terminal predicate as MCP and CLI. Partial, unverified, mismatched and unsolicited native observations made over pending invocations leave the registry unchanged.

To separate read syntax from model-visible evidence, a pure non-recursive Rust classifier (`ReadGuard`) evaluates completed tool inputs before any delivery consideration:

```rust
enum ReadClass<P> {
    FullReadCandidate(P),
    PartialOrFilteredRead(P),
    UnverifiableRead,
}
enum Visibility { Unknown, Truncated, Transformed, Complete }
struct ReadFacts<'a> {
    source: ReadSource<'a>,  // normalized native args or shell text plus dialect
    success: Option<bool>,
    visible: Visibility,
}
fn classify<'a>(facts: ReadFacts<'a>) -> ReadClass<&'a str>;
fn observe(read: ReadClass<BoundFile>, receipt: Option<HostReceipt>,
           binding: &Binding) -> Option<DeliveryEvent>;
```

- **Scan bounds:** scan the entire command with no recursion, bounded at **16 KiB** and **128 tokens**; overflow rejects the whole command as `UnverifiableRead`.
- **`FullReadCandidate(P)`:** permitted only for (a) a known `ReadFile` schema with one literal path, verified success, whole-file default, no range/offset/limit, and no reported truncation or transformation, or (b) a single successful supported POSIX simple command `cat [--] literal` with exactly one file, no rendering flags, no stdin `-`, and no option-like operands without `--`.
- **`PartialOrFilteredRead(P)`:** any offset, byte/line window, limit, truncation, `head`, `tail`, `sed -n`, `less`, `bat`, `nl`, `awk`, `grep`, `rg`, `cat -n`, `cat file | head`, or redirected `cat`. Never promotes to `delivered`, even if output equals the full file or multiple windows cover it.
- **`UnverifiableRead`:** unknown exit, failure, malformed quote, unsupported shell, dynamic path, glob, command list, subshell, heredoc, wrapper, `python -c`, unknown flag, or ambiguous operands.
- **Strict promotion rule & immutable invocation origin:** native delivery (`LoadTerminal` or `NativeReadObserved`) requires **both** `FullReadCandidate` **and** a private authenticated host model-visible receipt after context insertion matching the exact scoped binding, catalog fingerprint, canonical UTF-8 byte count, file digest, whole file, and untransformed/untruncated visibility. Exit `0`, stdout preview, local bytes, or `truncated=false` alone never suffice. Bind the classified read syntax and its terminal receipt to **one immutable invocation ID and origin (`pending_load` vs `unsolicited`)**. Retain the `pending_load` terminal identity in durable receipts through the replay horizon even after timeout or failure clears the active pending slot, and recheck origin and freshness inside the receipt transaction so a late full receipt from a timed-out or failed pending invocation can **never** be reinterpreted as an unsolicited `NativeReadObserved` success. Required test coverage includes a full model-visible receipt arriving after a pending load times out.

### Centralized MCP Gateway `PostToolUse` Correlation

Plain `skill-issue hook <harness>` stdin is observational for `PostToolUse`. It cannot start a session, change pending state, confirm delivery or suppress a recommendation. The following transitions require a trusted launcher to identify an existing host session and child, project, worktree, generation, immutable invocation and source timestamp. The [receipt interface](../interfaces/mcp-and-cli.md#centralized-mcp-gateway-correlation) requires independent evidence of context insertion.

1. Require a nonblank `tool_use_id` or `tool_id` matching the verified invocation. Both must agree when present. Use the same argument validation as `load_skill`. Missing, empty, conflicting, unknown or invalid selectors cannot select a binding. The reported root, skill and fingerprint must identify the current scoped winner. An undecodable or ambiguous response cannot establish binding mode and leaves state unchanged.
2. For an unbound gateway request, derive a stable invocation ID from the session key, scope and tool ID. The registry checks the source generation and timestamp against session creation, generation changes, live cutoff and inclusive watermark. It checks retained `RequestLoad` receipts by session and invocation across generations for every load channel. Pruning removes receipts at or below the cutoff and advances the watermark, which continues to reject those timestamps after clock rollback. An old first arrival cannot enter a new generation.
3. A verified unbound request without visibility evidence may stage `load_requested` for 30 seconds from the source time. A later confirmation can complete the exact open slot without replacing it or extending its deadline. Completed duplicates, expired attempts and conflicting slots cannot stage again. A bound response never stages a request. Every bound terminal, including failure or partial, requires the original active bound slot with matching invocation, generation, channel, scoped key, fingerprint, digest and size. Missing evidence or a mismatched tuple leaves that slot unchanged.
4. For full success, `ReadGuard` requires matching schema version 1, no range, no failure, truncation or partial flag at any boundary, matching fingerprint pin when supplied, zero offset and explicit null `next_offset`. Require nonempty canonical UTF-8 text whose byte length equals `returned_bytes`, `total_bytes` and the catalog size. Its SHA-256 must match `file_sha256`, the catalog and the live artifact. A correlated failed or partial result can only transition to `unknown`.
5. `McpVisibilityReceipt` binds the authenticated source tuple, MCP channel, scoped key including fingerprint, inserted byte count and SHA-256. Require `whole_untransformed` and a positive receipt timestamp at or after session creation and the original event, no later than trusted current time or the deadline. Recheck the retained request, active generation, winner and pending slot at commit. Only this successful terminal sets `delivered` via MCP.

## Registry Transitions

### Pre-dispatch validation order

The first failed check returns unchanged registry and `NoOp`, including for stale catalog and invalidation notifications. Use this order for every input:

1. **Scope.** Verify provenance, event kind authorization, session namespace and project, then existence of the target and relevant scoped keys. Verified `Start` can target an absent session. Catalog batches and the prune job require the local registry writer. Catalog updates use the exact catalog revision as their monotone application guard. UI controls use the authenticated control receipt for replay admission. Terminal evidence and all content reads must target the active shadowing winner. Catalog mutation events explicitly name the prior binding and new active mapping.
2. **Typed event identity.** Check kind and immutable source identity, reject empty or reserved IDs, and check receipts before dispatch. Host identities and locally allocated identities occupy disjoint typed variants. Session receipts include the event kind and the originating generation or a distinct initial-start variant. Raw host IDs cannot select local variants. Terminal classes use distinct identity variants, so an attempt and its terminal result cannot alias, and `pending_load` vs `unsolicited` origins stay immutably tagged and retained across the replay horizon even after clearing the active pending slot. Unknown variants are reserved and return `NoOp`.
3. **Time.** Validate the authenticated immutable `event_ts_ms`, the cutoff and tombstone rules below.
4. **Generation and order.** Require exact current generation for every live session event, including an invalidation's expected generation. Fork additionally requires a valid distinct child identity for the same verified project. Completed turn scoring requires the original reserved sequence and `turn_seq > session.last_applied_turn_seq`. Each observation must also be newer than its binding counter. Terminal and invalidation events do not allocate or advance turn counters.
5. **Fingerprint.** Require the exact current scoped fingerprint on binding events, except that catalog updates name the expected pre-image and proposed new fingerprint. A catalog batch compares its expected old catalog records and active mapping against the registry before applying the new snapshot. A reindex result for a newer scan cannot make an older scan current by arriving late: commit batches only against their expected catalog revision and reject superseded scans.
6. **Eligibility and evidence.** Apply the applicable state, eligibility, cooldown, and full terminal or native evidence predicate below. This includes verifying the final push list against current eligibility inside the committing transaction. A pinned item passes through the same hard gates. For `RequestLoad`, require a current readable binding, an authorized channel and a staged receipt expectation.

### Dispatch of accepted events

Each row covers a distinct event, or disjoint cases of one event. A case omitted here has no effect. Persist a receipt for accepted events in the same transaction as their effects.

| Event | Transition and effect |
|---|---|
| `Start` | Create an absent, non-retired session with generation `1`, idle phase, no bindings or controls, no topic signature, reset pending, and initial counters/watermark. A start for a live key leaves it unchanged. |
| `Fork(child)` | Create the child only if its key is absent from live and retired registries. Initialize it exactly as `Start` (for every parent state), with the verified child identity, project/worktree and parent reference. The parent row and all its binding rows stay unchanged. Copy the validated parent reference using the registry, and record the fork receipt separately under the source session. Duplicate receipt or any child collision has no effect. |
| `ContextInvalidated(expected_gen)` | Increment the session generation by one and set every binding of that session to the new generation in the same transaction. `discovered` stays `discovered`. All others become `stale`. Clear pending and delivered evidence, scores, tier, re-entry and recommendation accounting. Reset turn counters, latest reserved prompt time, phase and topic signature, set reset pending, retain explicit controls. Notify UI. |
| `CatalogChanged(expected_revision, new_snapshot)` | Advance the persisted catalog revision and update catalog and FTS together. Affected bindings across all sessions are those whose scoped winner, fingerprint or availability changed. Remove active presence, mark prior tracked bindings `stale` (an untouched `discovered` binding remains `discovered`), clear pending/delivery evidence, scores, tier, recommendation counters and re-entry. Update fp from the new row when the key remains active. Initialize new tracked keys as `discovered`. Preserve the session turn sequence and the affected bindings' applied sequence floor. Identical reindexes leave binding metadata unchanged. Notify UI. |
| `TurnSkipped` | For a fresh prompt skipped by `InvocationGovernor` (`StableAck`, `Debounced`, `Budget`, `RetryAfter`, `InFlight`, `Empty`, `Unavailable`), atomically persist the receipt, reservation, `last_applied_turn_seq` floor advance (fencing out older in-flight completions), and a no-output verdict (`unavailable / none` with typed local skip reason, distinct from ordinary no-match). Supplies **no** EMA input, synthetic zero, re-entry, recommendation, or delivery. Duplicates remain observational while an owner is in flight. Substantive unscored drift follows expiry rules and retains `topic_reset_pending` until accepted scoring. |
| `TurnScored` | Persist the latest topic signature, accepted score/EMA observations, tier, verdict and sequence counters atomically. With valid drift reset, expire prior `recommended` bindings to `stale` and clear re-entry/cooldown before applying current observations. A scored eligible `discovered`, `eligible`, `stale` or `unknown` binding becomes `eligible`. A scored below-threshold `eligible` binding becomes `discovered`. A remaining `recommended` binding stays recommended and arms re-entry below `required_exit_bps`. Other observations keep its existing flag. Pending or delivered bindings keep their delivery state and evidence. A valid explicit re-ask applies only to this turn. |
| `EmitRecommendation` | Internal subevent of the winning `TurnScored` transaction, after observations and final packing. Accept only an active, current, final-list item in `eligible`, or in `recommended` with an explicit re-ask or armed re-entry after cooldown. Set `recommended`, clear re-entry, increment count, and record the sequence. Emit one `PushRec` for the combined frame after commit. |
| `RequestLoad` | For any current state except `load_requested` and `delivered`, record the new pending tuple and set `load_requested`. An existing pending request is reused only for the same invocation and staged evidence. A different load may be served read-only without replacing it. A previously delivered binding keeps its verified evidence on subsequent reads. |
| `LoadTerminal(outcome)` | With `terminal_ok`: full success sets `delivered` with channel and receipt time. Correlated partial, failure or timeout sets `unknown`. Clear pending fields and notify UI. |
| `NativeReadObserved` | With the separate native rule: set `delivered` via `native_read` and notify UI if not already delivered. Repeated verified observations leave delivery evidence unchanged. |
| `SetControl` | Apply verified scoped pin/mute or session-pin changes with exact expected generation. Append a UI delta for a change. |
| `Retire` | For an unpinned expired session, atomically store the namespaced tombstone and delete session rows and receipts. Emit the retirement delta. |

A late scoring job must pass the current generation, reserved turn sequence, catalog snapshot and live eligibility checks before it can commit. If operational work occurs before dispatch, such as scoring or staging canonical bytes, it produces evidence only. It does not mutate the session or emit a push.

### Replay Horizon & Single-Transaction Idempotency

Use the immutable `event_ts_ms` from an authenticated, replay-stable source envelope as the sole replay axis. The trusted adapter accepts an authenticated host timestamp only when the transport guarantees that the typed event identity and timestamp are bound together immutably, or uses an issuer-created stamped envelope preserved unchanged by the source for every delivery attempt. Use local trusted timestamps for locally created events with stable envelope identity. Reject absent timestamps, modified envelopes, negative values and stamps later than `now_ms + 60_000` before dispatch. Raw host JSON replayed with a fresh local arrival timestamp is insufficient. A host with no replay-stable provenance/identity/timestamp channel uses the unbound/no-op path.

Prune in a write transaction using one cutoff `cut = now_ms - 604_800_000`. Per live session, set `watermark_ms = max(watermark_ms, cut)` (initially `-1`) and delete receipts and expired turn reservations with `event_ts_ms <= watermark_ms`. Admission requires `event_ts_ms > watermark_ms` and `event_ts_ms > cut`. Equality is rejected even after the receipt is gone. Session retirement records a permanent tombstone for its verified identity in the same commit. No event may revive it, including `Start` or `Fork`. A new session needs a fresh host identity.

After a turn reservation or for a non-scoring event, use one `BEGIN IMMEDIATE` transaction to deduplicate the typed receipt, revalidate guards and persist the receipt, counters, state changes, verdict and any SSE deltas. A crash before commit rolls everything back. Commit in WAL with `synchronous = FULL` before emitting any stdout push bytes. A crash after commit, including during or before output, can omit or truncate the recommendation. Retry returns `NoOp`. The contract guarantees at-most-once emission attempt, with no guarantee of host receipt. Durability across OS crashes assumes the filesystem and hardware honor SQLite sync. Verify pre-commit retry, post-commit omission and retry, equality at the cutoff after deletion, and retirement followed by a formerly valid event.

## Formal Theorem Inventory (Wave 2: Lean 4 + Z3)

| Theorem ID | Formal Statement | Target Prover |
|---|---|---|
| `THM-SM-01` | For any non-delivered binding, `EmitRecommendation` cannot set `delivered`. | Lean 4 |
| `THM-SM-02` | For any non-delivered binding, `RequestLoad` cannot set `delivered`. | Lean 4 |
| `THM-SM-03` | Current verified delivery suppresses all push attempts for the same binding. | Lean 4 |
| `THM-SM-04` | An active delivered binding at fixed fingerprint and generation remains delivered while its catalog winner and session exist. | Lean 4 |
| `THM-SM-05` | An accepted fingerprint change invalidates delivered evidence and presence for the prior binding. | Lean 4 |
| `THM-SM-06` | Accepted invalidation advances exactly the target session generation by one and advances every binding, preserving `discovered` and marking all other bindings `stale`. | Lean 4 |
| `THM-SM-07` | Replaying the same authenticated immutable event through the receipt, inclusive prune boundary or retired-session tombstone applies it and attempts push output at most once. A pre-commit crash permits retry and a post-commit crash may omit output. | Lean 4 + Z3 |
| `THM-SM-08` | For every accepted fresh `Fork(a,b)`, parent session and bindings are unchanged, child starts at generation `1` with empty bindings and reset defaults, and unrelated sessions are unchanged. A replay or colliding child has no effect. | Lean 4 |
| `THM-SM-09` | Verified MCP, CLI, matched native and unsolicited native full delivery establish the same presence and push-suppression predicates. | Lean 4 |
| `THM-SM-10` | A partial, failed, timed-out or unverified read never establishes presence. A stale or mismatched result leaves live state unchanged. | Lean 4 |
| `THM-SM-11` | For a current recommended binding, absence of both a same-turn explicit re-ask and armed re-entry after cooldown implies no push. | Lean 4 + Z3 |
| `THM-SM-12` | Generation never decreases for an existing session. | Lean 4 |

## Practical Caveat (No Physical Unload)

A stale binding stops counting as present and can be reconsidered on later turns. Earlier transcript messages are retained by the host.
