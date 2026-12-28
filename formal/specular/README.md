# Specular TLA+ / TLC Verification Suite

Exhaustive bounded model checking for concurrent and multi-process interleavings of `skill-issue` across short-lived hook processes, long-lived stdio MCP servers, companion UI controls, SQLite WAL half-open circuit breaker leases, and guarded config/skill replacement.

These models complement the pure Lean 4 proofs (`formal/lean/`) and Z3 SMT checks (`formal/z3/`).

## Layout

| Path | Purpose |
|---|---|
| `run_tlc.sh` | Runs SANY parse, exhaustive positive TLC checks, and exact-invariant negative-control fault checks in a temporary `-metadir` |
| `session/SessionDelivery.tla` | Two hook workers reuse durable generation-scoped prompt reservations across crashes and recheck the binding before output. Independent MCP/CLI reports carry scoped metadata and attestations. Native and fork envelopes retain their source generation across retries. |
| `breaker/CircuitBreakerLease.tla` | Half-open claims allow two serial sends. Each send records the live row and both deadlines. A paused process can resume after takeover. A fenced Closed policy denial checks equality of the full modeled row. |
| `patch/GuardedPatch.tla` | Writers check lock ownership, exact bytes, and independent target and parent identities. Operation manifests retain verified images or archived conflicts. Ordinary rollback uses a verified source. Conflict recovery uses an explicitly approved fresh baseline and a new guarded write. |
| `governor/InvocationGovernor.tla` | Two workers race across two sessions with split reservation, debit, send, and completion. The model covers fallback sends, lease expiry, crash without refund, independent debit accounting, breaker epoch rollover, HTTP 429 retry horizons, strictly fresh cache reuse with send-time authorization, deferred workspace evidence, stale envelopes, generation-scoped host receipts, and duplicate prompt replay. |

Each model has a positive config and a fault config. The session version config removes the main exploration budget for generation and catalog changes. The breaker stale-send config independently drops the owner and epoch fence at send time. The governor model adds a second fault config that allows filtered/partial read delivery promotion.

## Invariant Traceability Matrix

| Model | Invariant | Spec Source | Negative Control (exact exit 12) |
|---|---|---|---|
| `SessionDelivery` | `TypeOK`, `StaleNeverDelivers`, `TerminalRequiresMatchingPending`, `TerminalRequiresVerifiedReceipt`, `NoPushAfterDelivered`, `SamePromptReusesReservation`, `EnvelopeRequiresCurrentGeneration`, `GenerationMonotonic`, `ForkPreservesParent`, `TombstonePermanent`, `AtMostOnceReceipt` | `docs/specs/core/session-state-machine.md` | `SessionDeliveryFault.cfg` violates `StaleNeverDelivers` |
| `SessionDelivery` versions | `StaleInvalidationPreservesGeneration`, `StaleCatalogUpdatePreservesCatalog` | `docs/specs/core/session-state-machine.md` | Dropping either expected-version comparison permits the stale update to change the live projection. |
| `CircuitBreakerLease` | `TypeOK`, `NoCallWhileOpen`, `SingleActiveLeaseOwner`, `ExpiredOwnerNeverCommits`, `StaleEpochNeverMutatesState`, `ProbeSendHasCurrentOwner`, `ProbeSendWithinOperationDeadline`, `ProbeSendWithinLeaseDeadline`, `AuthTripsImmediately`, `PolicyDeniedPreservesRow` | `docs/arch/systemone-protocol.md` | `CircuitBreakerLeaseFault.cfg` violates `ExpiredOwnerNeverCommits`. `CircuitBreakerLeaseStaleSend.cfg` violates `ProbeSendHasCurrentOwner` after takeover. |
| `GuardedPatch` | `TypeOK`, `MutualExclusionUnderLock`, `ForeignEntriesPreserved`, `GuardedActionsRequireLockAndPreImage`, `NoWriteOnPreImageMismatch`, `BackupExistsBeforeReplace`, `RollbackRequiresVerifiedPostImage`, `NoRollbackAfterPostMismatch`, `RollbackRestoresPreImage` | `docs/specs/core/activation-and-formal-invariants.md` §5 | `GuardedPatchFault.cfg` violates `MutualExclusionUnderLock`. |
| `InvocationGovernor` | `TypeOK`, `AtMostOnePushPerTurn`, `NoDebitForCommittedPrompt`, `SendWithinLease`, `NoStaleBreakerEpoch`, `NoStalePublication`, `NoStaleDelivery`, `FilteredReadNeverDelivers`, `NoLostDistinctTouch`, `BudgetNeverOvershoots`, `ChargesNeverDecrease`, `NoGrantDuringRetryAfter`, `NoEmbargoShortening`, `CacheAuthMatchesSend`, `CacheHitFreshAndZeroDebit` | `docs/arch/systemone-protocol.md`, `docs/specs/core/session-state-machine.md`, `docs/specs/core/retrieval-and-coherence.md` | `InvocationGovernorStaleDebitFault.cfg` violates `BudgetNeverOvershoots`. `InvocationGovernorFilteredReadFault.cfg` violates `FilteredReadNeverDelivers`. |

## Running

Run the full suite with SANY, five exhaustive positive configurations, and six negative-control configurations.

```sh
bash formal/specular/run_tlc.sh
```

`run_tlc.sh` resolves Temurin JDK 21 via `mise where java@temurin-21` (or `PATH`), converts any relative `TLA2TOOLS_JAR` or `COMMUNITY_MODULES_JAR` path to an absolute path before changing directories, requires TLC's exact `"Model checking completed. No error has been found."` completion line with `>0` distinct states and `0 states left on queue` on positive checks, and requires exit code `12` with the exact expected invariant violation message on fault checks. All TLC `states/` directories and logs are stored in a temporary directory and removed on exit.

### Direct TLC / Specular Lite commands

```sh
JAVA21="$(mise where java@temurin-21)"
export PATH="$JAVA21/bin:/opt/homebrew/bin:$PATH"
TLA_JAR="$HOME/.cache/specular-lite/tla2tools-1.8.0.jar"
COMM_JAR="$HOME/.cache/specular-lite/CommunityModules-202505152026.jar"

# Direct java invocation
(cd formal/specular/session && java -cp "$TLA_JAR:$COMM_JAR" tlc2.TLC -workers auto -noGenerateSpecTE -metadir /tmp/tlc-session -config SessionDelivery.cfg SessionDelivery.tla)

# Specular Lite helper (use /opt/homebrew/bin/python3.13 on macOS)
/opt/homebrew/bin/python3.13 "$HOME/.agents/skills/specular-lite/scripts/tlc.py" parse formal/specular/session/SessionDelivery.tla --log /tmp/session-parse.log
/opt/homebrew/bin/python3.13 "$HOME/.agents/skills/specular-lite/scripts/tlc.py" check formal/specular/session/SessionDelivery.tla --config formal/specular/session/SessionDelivery.cfg --log /tmp/session-check.log
```

## Bounded Interleavings

- The main session config explores hook and native-read races, concurrent MCP/CLI completions, and fork, tombstone, and parent-evidence races. Each family explores one generation or catalog advance. The version config independently explores both counters through version 3 so a stale apply can still have an in-bounds successor.
- Terminal evidence uses symbolic digest and byte-count values. Reports vary scope, digest, byte count, whole-file status, and model-visible verification individually with all invocation metadata held fixed. Source envelopes use one raw ID per kind to exercise replay of the old envelope and reuse of that ID in the current generation.
- The breaker config uses two processes, two serial sends per claim, and operation budgets on both sides of the lease duration. The patch config uses two writers and three operation IDs. A cooperating writer can substitute either target or parent identity before the first backup while leaving document bytes unchanged.
- The governor config partitions orthogonal interleaving families (`quota`, `backoff`, `cache`, `touch_read`) over two workers, two sessions, two generations, two domain bits, `PromptIds = {1, 2}`, `KeyVals = {1, 2}`, `MinuteCaps = {1, 2}`, `TurnCap = 2`, `SessionCap = 2`, `MinuteWindow = 2`, `CacheTTL = 1`, `Cooldown = 1`, `LongRetryAfter = 2`, `LeaseDuration = 1`, and `MaxClock = 2`. In `backoff`, the breaker epoch advances from 0 to 1 with a reservation, debited permit, 429 response, or validated completion outstanding. The positive run checks 406,819 distinct states (2,907,410 generated, 0 queued) on Temurin 21 (`-workers auto`).
- The suite checks protocol models over finite state spaces. Lean 4 and Z3 are separate verification gates. Runtime execution-trace validation is outside this suite.

## Independent Mutation Checks

Apply each mutation separately in a model copy and run TLC with the corresponding positive config. The expected result is exit `12` with the named violation.

| Mutation | Expected violation |
|---|---|
| Allow a success report with an unverified, partial, wrong-digest, or wrong-byte-count receipt, or relax the staged whole-file requirement | `TerminalRequiresVerifiedReceipt` |
| Permit an output attempt after delivery or allocate a new sequence for an existing prompt reservation | `NoPushAfterDelivered` or `SamePromptReusesReservation`, respectively |
| Drop either expected-version comparison in the version config | `StaleInvalidationPreservesGeneration` or `StaleCatalogUpdatePreservesCatalog`, respectively |
| Drop either send deadline comparison | `ProbeSendWithinOperationDeadline` or `ProbeSendWithinLeaseDeadline`, respectively |
| Write `lastErrorKind` or `updatedAt` during a fenced Closed policy denial | `PolicyDeniedPreservesRow` |
| Remove the target or parent comparison from the pre-image check | `GuardedActionsRequireLockAndPreImage` |
| Permit an ordinary rollback from a conflicted manifest, or discard its conflict status on release | `NoRollbackAfterPostMismatch` |
| Remove the lease deadline check from `SendWithPermit` | `SendWithinLease` |
| Drop the breaker epoch fence during a debit, send, or 429 update | `NoStaleBreakerEpoch` |
| Drop the breaker epoch fence when publishing a live or retained completion | `NoStalePublication` |
| Write an empty pending touch set directly when publishing a completion or serving a cache hit | `NoLostDistinctTouch` |
| Cache a response after revocation by bypassing the send revision check, with or without stamping the live revision | `CacheAuthMatchesSend` |
| Write a filtered receipt or a stale generation directly to `deliveredGen'` | `FilteredReadNeverDelivers` or `NoStaleDelivery`, respectively |
| Increment the admission bucket during a cache hit | `CacheHitFreshAndZeroDebit` |
| Set the 429 embargo to `now + Cooldown` in place of the maximum | `NoEmbargoShortening` |
| Remove the duplicate check from `ReservePrompt` | `NoDebitForCommittedPrompt` |
| Refund the sole pre-send debit during a crash in the bucket counts, ledger, turn counts, and session counts | `ChargesNeverDecrease` |

To check fault-verdict handling, make `TypeOK` fail only in `GuardedPatchFault.cfg` and run the suite in that copy. TLC exits `12` for the type error. The runner exits `1` because the fault config requires a `MutualExclusionUnderLock` violation.
