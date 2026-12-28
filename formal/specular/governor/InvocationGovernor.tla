---- MODULE InvocationGovernor ----
EXTENDS Naturals, FiniteSets

(***************************************************************************)
(* Concurrent InvocationGovernor, ReadGuard, and TouchSet model for        *)
(* skill-issue (Shape B consensus: deferred workspace evidence, metered    *)
(* single-use POST permits, monotone 429 retryUntil backoff, fresh-only    *)
(* authorized cache reuse, honest host-receipt delivery, and non-refund    *)
(* debit accounting).                                                      *)
(*                                                                         *)
(* Orthogonal interleaving families (matching SessionDelivery.tla) keep    *)
(* exhaustive TLC checking fast while exercising:                          *)
(*   - "quota": two-worker, two-session split lifecycle (ReservePrompt ->  *)
(*     DebitPermit -> SendWithPermit -> ReceiveResponse ->                *)
(*     CompleteAndPublish), fallback send, ExpireLease takeover, crash     *)
(*     before send and after debit, ReplayDuplicate, rolling-minute        *)
(*     expiry equality, and both minuteCap = 1 and minuteCap = 2.          *)
(*   - "backoff": short and long HTTP 429 embargoes, plus breaker epoch    *)
(*     rollover during permit acquisition, send, or response completion.   *)
(*   - "cache": reqKey/authRev cache identity, strict TTL equality,        *)
(*     zero-debit/zero-delivery reuse, post-snapshot touches, and replay.   *)
(*   - "touch_read": deferred TouchSet snapshot clearing, compaction with  *)
(*     stale envelope re-reservation by the same owner, and ReadGuard      *)
(*     full vs filtered / accepted vs unaccepted / stale receipts.         *)
(*                                                                         *)
(* Source spec: docs/arch/systemone-protocol.md                            *)
(*              docs/specs/core/session-state-machine.md                   *)
(*              docs/specs/core/retrieval-and-coherence.md                 *)
(***************************************************************************)

CONSTANTS
    Workers,            \* e.g. {"w1", "w2"}
    Sessions,           \* e.g. {"s1", "s2"}
    Generations,        \* e.g. {1, 2}
    DomainBits,         \* e.g. {1, 2}
    PromptIds,          \* e.g. {1, 2}
    KeyVals,            \* e.g. {1, 2} (symbolic reqKey and authRev values)
    MinuteCaps,         \* e.g. {1, 2} (both caps explored in one config)
    TurnCap,            \* Finite POST permit cap per verified prompt
    SessionCap,         \* Finite POST permit cap per session lifetime
    MinuteWindow,       \* Rolling window duration (expires when e.t <= now - MinuteWindow)
    CacheTTL,           \* Fresh iff created <= now /\ now - created < CacheTTL
    Cooldown,           \* Short 429 retry-after delta
    LongRetryAfter,     \* Longer 429 retry-after delta (> Cooldown)
    LeaseDuration,      \* Worker reservation lease duration
    MaxClock,           \* Discrete clock horizon crossing TTL/retry/minute boundaries
    MaxEpoch,           \* Bounded monotonic endpoint epoch counter
    FaultStaleDebit,    \* FALSE in positive config; TRUE in StaleDebitFault
    FaultFilteredRead   \* FALSE in positive config; TRUE in FilteredReadFault

ASSUME Cardinality(Workers) >= 2
ASSUME Cardinality(Sessions) >= 2
ASSUME Generations # {}
ASSUME DomainBits # {}
ASSUME PromptIds # {}
ASSUME KeyVals # {}
ASSUME MinuteCaps # {}
ASSUME TurnCap >= 1
ASSUME SessionCap >= 1
ASSUME MinuteWindow >= 1
ASSUME CacheTTL >= 1
ASSUME Cooldown >= 1
ASSUME LongRetryAfter > Cooldown
ASSUME LeaseDuration >= 1
ASSUME MaxClock >= MinuteWindow
ASSUME MaxClock >= CacheTTL
ASSUME MaxClock >= LongRetryAfter
ASSUME MaxEpoch >= 1
ASSUME FaultStaleDebit \in BOOLEAN
ASSUME FaultFilteredRead \in BOOLEAN

NoOwner == "none"
NoSession == "none"
Phases == {"idle", "reserved", "debited", "sent", "validated", "unsupported", "http429"}
Scenarios == {"quota", "backoff", "cache", "touch_read"}
MinGen == CHOOSE g \in Generations : \A h \in Generations : g <= h
MaxGen == CHOOSE g \in Generations : \A h \in Generations : h <= g
MinKey == CHOOSE k \in KeyVals : \A j \in KeyVals : k <= j
MaxKey == CHOOSE k \in KeyVals : \A j \in KeyVals : j <= k
MinPrompt == CHOOSE p \in PromptIds : \A q \in PromptIds : p <= q
MaxRetryHorizon == MaxClock + LongRetryAfter
MaxSends == 2
MaxDebitLog == 6
MaxMinuteStore == 6
MaxTurnStore == TurnCap + 1
MaxSessionStore == SessionCap + 1

PrimarySession == CHOOSE s \in Sessions : TRUE
AllowedPrompts(s) == IF s = PrimarySession THEN PromptIds ELSE {MinPrompt}
RetryDeltas == {Cooldown, LongRetryAfter}

VARIABLES
    scenario,            \* Fixed interleaving family ("quota" | "backoff" | "cache" | "touch_read")
    minuteCap,           \* Chosen from MinuteCaps in Init
    now,                 \* Monotonic discrete clock in 0..MaxClock
    breakerEpoch,        \* Monotonic endpoint fence epoch in 0..MaxEpoch
    retryUntil,          \* Monotone 429 embargo horizon
    last429,             \* Prior, observed, and cooldown horizons at the last accepted 429
    last429FenceOk,      \* Whether the last 429 respected the epoch fence
    debitCounts,         \* [0..MaxClock -> 0..MaxMinuteStore] admission-side bucket counts
    debitLog,            \* Immutable count bag [(t, s, p) -> count] (order-free)
    debitLogSizePrev,    \* High-water mark of RefTotalCount(debitLog)
    gen,                 \* [Sessions -> Generations] active context generation
    owner,               \* [Sessions -> Workers \cup {NoOwner}] active scorer owner
    authRev,             \* [Sessions -> KeyVals] current authorization revision
    reservedPrompts,     \* [Sessions -> SUBSET PromptIds] reserved prompt IDs
    committedPrompts,    \* [Sessions -> SUBSET PromptIds] committed prompt IDs
    pushCount,           \* [Sessions -> [PromptIds -> 0..2]] emitted pushes per prompt
    turnDebits,          \* [Sessions -> [PromptIds -> 0..MaxTurnStore]]
    sessionDebits,       \* [Sessions -> 0..MaxSessionStore]
    pending,             \* [Sessions -> SUBSET DomainBits] deferred touch mask
    covered,             \* [Sessions -> SUBSET DomainBits] covered strong domain bits
    deliveredGen,        \* [Sessions -> {0} \cup Generations] 0 = not delivered
    cache,               \* Validated observation slot with reqKey & authRev
    workers,             \* [Workers -> worker state record]
    postSnapTouches,     \* Ghost [Workers -> SUBSET DomainBits] added after snapshot
    staleEnvelopes,      \* Retained stale validated completion envelopes across compaction
    lastDebit,           \* Actual record of most recent debit grant
    lastPublish,         \* Actual record of most recent publish/envelope decision
    lastDelivery,        \* Actual record of most recent ReadGuard delivery decision
    lastCacheHit,        \* Actual record of most recent cache hit decision
    lastReplay,          \* Actual record of most recent duplicate replay check
    lastTouchCommitOk    \* Actual check result of most recent snapshot commit

vars == <<
    scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
    debitCounts, debitLog, debitLogSizePrev,
    gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
    turnDebits, sessionDebits, pending, covered, deliveredGen,
    cache, workers, postSnapTouches, staleEnvelopes,
    lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
>>

RECURSIVE SumOver(_, _)
SumOver(S, f) ==
    IF S = {} THEN 0
    ELSE LET x == CHOOSE y \in S : TRUE
         IN f[x] + SumOver(S \ {x}, f)

DebitKey == (0..MaxClock) \X Sessions \X PromptIds
ZeroDebitLog == [k \in DebitKey |-> 0]

\* Admission-side rolling-minute count over bucketed counts (intentionally
\* separate from RefMinuteCount over debitLog used by BudgetNeverOvershoots).
AdmissionMinuteCount(dc, ts) ==
    LET Active == {t \in 0..MaxClock : t <= ts /\ ts - t < MinuteWindow}
    IN SumOver(Active, dc)

\* Independent reference counters directly over immutable debitLog bag.
RefMinuteCount(log, ts) ==
    LET Active == {k \in DebitKey : k[1] > ts - MinuteWindow /\ k[1] <= ts}
    IN SumOver(Active, log)

RefTurnCount(log, s, p) ==
    LET Keys == {k \in DebitKey : k[2] = s /\ k[3] = p}
    IN SumOver(Keys, log)

RefSessionCount(log, s) ==
    LET Keys == {k \in DebitKey : k[2] = s}
    IN SumOver(Keys, log)

RefTotalCount(log) ==
    SumOver(DebitKey, log)

Max(a, b) == IF a >= b THEN a ELSE b

IsDuplicatePrompt(s, p) == p \in reservedPrompts[s]

IdleWorker == [
    phase |-> "idle",
    session |-> NoSession,
    prompt |-> MinPrompt,
    gen |-> MinGen,
    reqKey |-> MinKey,
    epoch |-> 0,
    leaseUntil |-> 0,
    sendTime |-> 0,
    sentAtEpoch |-> 0,
    sentAuthRev |-> MinKey,
    snap |-> {},
    sends |-> 0,
    permit |-> FALSE,
    retryDelta |-> Cooldown,
    staleReadOk |-> FALSE
]

EmptyCache == [
    valid |-> FALSE,
    session |-> NoSession,
    gen |-> MinGen,
    reqKey |-> MinKey,
    authRev |-> MinKey,
    sentAuthRev |-> MinKey,
    authRevAtPublish |-> MinKey,
    created |-> 0
]

NoDebitObs == [
    active |-> FALSE,
    ts |-> 0,
    retryAt |-> 0,
    session |-> NoSession,
    gen |-> MinGen,
    prompt |-> MinPrompt,
    wasCommitted |-> FALSE,
    epochMatch |-> FALSE
]

DebitObservation(w, s, p) == [
    active |-> TRUE,
    ts |-> now,
    retryAt |-> retryUntil,
    session |-> s,
    gen |-> gen[s],
    prompt |-> p,
    wasCommitted |-> p \in committedPrompts[s],
    epochMatch |-> workers[w].epoch = breakerEpoch
]
NoPublishObs == [published |-> FALSE, ownerMatch |-> FALSE, genMatch |-> FALSE, epochMatch |-> FALSE]
NoDeliveryObs == [
    changed |-> FALSE,
    session |-> NoSession,
    beforeGen |-> 0,
    afterGen |-> 0,
    activeGen |-> MinGen,
    cause |-> "none",
    receiptGen |-> 0,
    hostAccepted |-> FALSE
]
NoCacheHitObs == [
    active |-> FALSE,
    session |-> NoSession,
    cacheValid |-> FALSE,
    cacheSession |-> NoSession,
    cacheGen |-> MinGen,
    activeGen |-> MinGen,
    cacheReqKey |-> MinKey,
    reqKey |-> MinKey,
    cacheAuthRev |-> MinKey,
    activeAuthRev |-> MinKey,
    sentAuthRev |-> MinKey,
    created |-> 0,
    servedAt |-> 0,
    debitLogDelta |-> 0,
    debitCountsUnchanged |-> TRUE,
    turnDebitDelta |-> 0,
    sessionDebitDelta |-> 0,
    deliveredChanged |-> FALSE
]
NoReplayObs == [active |-> FALSE, pushDelta |-> 0, debitDelta |-> 0]

WorkerRec == [
    phase : Phases,
    session : Sessions \cup {NoSession},
    prompt : PromptIds,
    gen : Generations,
    reqKey : KeyVals,
    epoch : 0..MaxEpoch,
    leaseUntil : 0..(MaxClock + LeaseDuration),
    sendTime : 0..MaxClock,
    sentAtEpoch : 0..MaxEpoch,
    sentAuthRev : KeyVals,
    snap : SUBSET DomainBits,
    sends : 0..MaxSends,
    permit : BOOLEAN,
    retryDelta : RetryDeltas,
    staleReadOk : BOOLEAN
]

CacheRec == [
    valid : BOOLEAN,
    session : Sessions \cup {NoSession},
    gen : Generations,
    reqKey : KeyVals,
    authRev : KeyVals,
    sentAuthRev : KeyVals,
    authRevAtPublish : KeyVals,
    created : 0..MaxClock
]

EnvelopeRec == [
    worker : Workers,
    session : Sessions,
    prompt : PromptIds,
    gen : Generations,
    epoch : 0..MaxEpoch,
    snap : SUBSET DomainBits
]

TypeOK ==
    /\ scenario \in Scenarios
    /\ minuteCap \in MinuteCaps
    /\ now \in 0..MaxClock
    /\ breakerEpoch \in 0..MaxEpoch
    /\ retryUntil \in 0..MaxRetryHorizon
    /\ last429 \in [
        prior : 0..MaxRetryHorizon,
        observed : 0..MaxRetryHorizon,
        cooldown : 0..MaxRetryHorizon
       ]
    /\ last429FenceOk \in BOOLEAN
    /\ debitCounts \in [0..MaxClock -> 0..MaxMinuteStore]
    /\ debitLog \in [DebitKey -> 0..MaxDebitLog]
    /\ debitLogSizePrev \in 0..MaxDebitLog
    /\ gen \in [Sessions -> Generations]
    /\ owner \in [Sessions -> Workers \cup {NoOwner}]
    /\ authRev \in [Sessions -> KeyVals]
    /\ reservedPrompts \in [Sessions -> SUBSET PromptIds]
    /\ committedPrompts \in [Sessions -> SUBSET PromptIds]
    /\ pushCount \in [Sessions -> [PromptIds -> 0..2]]
    /\ turnDebits \in [Sessions -> [PromptIds -> 0..MaxTurnStore]]
    /\ sessionDebits \in [Sessions -> 0..MaxSessionStore]
    /\ pending \in [Sessions -> SUBSET DomainBits]
    /\ covered \in [Sessions -> SUBSET DomainBits]
    /\ deliveredGen \in [Sessions -> {0} \cup Generations]
    /\ cache \in CacheRec
    /\ workers \in [Workers -> WorkerRec]
    /\ postSnapTouches \in [Workers -> SUBSET DomainBits]
    /\ staleEnvelopes \subseteq EnvelopeRec
    /\ Cardinality(staleEnvelopes) <= 1
    /\ lastDebit.active \in BOOLEAN
    /\ lastPublish.published \in BOOLEAN
    /\ lastDelivery.changed \in BOOLEAN
    /\ lastCacheHit.active \in BOOLEAN
    /\ lastReplay.active \in BOOLEAN
    /\ lastTouchCommitOk \in BOOLEAN

Init ==
    /\ scenario \in Scenarios
    /\ minuteCap \in IF scenario = "quota" THEN MinuteCaps ELSE {Max(1, CHOOSE m \in MinuteCaps : \A n \in MinuteCaps : n <= m)}
    /\ now = 0
    /\ breakerEpoch = 0
    /\ retryUntil = 0
    /\ last429 = [prior |-> 0, observed |-> 0, cooldown |-> 0]
    /\ last429FenceOk = TRUE
    /\ debitCounts = [t \in 0..MaxClock |-> 0]
    /\ debitLog = ZeroDebitLog
    /\ debitLogSizePrev = 0
    /\ gen = [s \in Sessions |-> MinGen]
    /\ owner = [s \in Sessions |-> NoOwner]
    /\ authRev = [s \in Sessions |-> MinKey]
    /\ reservedPrompts = [s \in Sessions |-> {}]
    /\ committedPrompts = [s \in Sessions |-> {}]
    /\ pushCount = [s \in Sessions |-> [p \in PromptIds |-> 0]]
    /\ turnDebits = [s \in Sessions |-> [p \in PromptIds |-> 0]]
    /\ sessionDebits = [s \in Sessions |-> 0]
    /\ pending = [s \in Sessions |-> {}]
    /\ covered = [s \in Sessions |-> {}]
    /\ deliveredGen = [s \in Sessions |-> 0]
    /\ cache = EmptyCache
    /\ workers = [w \in Workers |-> IdleWorker]
    /\ postSnapTouches = [w \in Workers |-> {}]
    /\ staleEnvelopes = {}
    /\ lastDebit = NoDebitObs
    /\ lastPublish = NoPublishObs
    /\ lastDelivery = NoDeliveryObs
    /\ lastCacheHit = NoCacheHitObs
    /\ lastReplay = NoReplayObs
    /\ lastTouchCommitOk = TRUE

(***************************************************************************)
(* 1. Reserve a verified prompt turn with bounded prompt ID p, lease       *)
(*    deadline, request key, and TouchSet snapshot P.                      *)
(***************************************************************************)
PrimaryWorker == CHOOSE w \in Workers : TRUE

ReservePrompt(w, s, p, rk) ==
    /\ workers[w].phase = "idle"
    /\ (w # PrimaryWorker => workers[PrimaryWorker].phase # "idle")
    /\ owner[s] = NoOwner
    /\ p \in AllowedPrompts(s)
    /\ ~IsDuplicatePrompt(s, p)
    /\ (p = MinPrompt \/ MinPrompt \in reservedPrompts[s])
    /\ (scenario \in {"cache", "touch_read"} => s = PrimarySession)
    /\ (scenario = "backoff" => p = MinPrompt)
    /\ (scenario \in {"quota", "backoff", "touch_read"} => rk = MinKey)
    /\ owner' = [owner EXCEPT ![s] = w]
    /\ reservedPrompts' = [reservedPrompts EXCEPT ![s] = @ \cup {p}]
    /\ workers' = [workers EXCEPT ![w] = [
         phase |-> "reserved",
         session |-> s,
         prompt |-> p,
         gen |-> gen[s],
         reqKey |-> rk,
         epoch |-> breakerEpoch,
         leaseUntil |-> now + LeaseDuration,
         sendTime |-> 0,
         sentAtEpoch |-> 0,
         sentAuthRev |-> MinKey,
         snap |-> pending[s],
         sends |-> 0,
         permit |-> FALSE,
         retryDelta |-> Cooldown,
         staleReadOk |-> FALSE
       ]]
    /\ postSnapTouches' = [postSnapTouches EXCEPT ![w] = {}]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, authRev, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen, cache,
        staleEnvelopes, lastDebit, lastPublish, lastDelivery,
        lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 2. Debit a single-use permit atomically (positive mode). Worker may     *)
(*    crash BEFORE SendWithPermit without refunding the permit.            *)
(***************************************************************************)
DebitPermit(w) ==
    /\ ~FaultStaleDebit
    /\ workers[w].phase \in {"reserved", "unsupported"}
    /\ workers[w].sends < MaxSends
    /\ ~workers[w].permit
    /\ RefTotalCount(debitLog) < MaxDebitLog
    /\ LET s == workers[w].session
           p == workers[w].prompt
       IN
       /\ owner[s] = w
       /\ workers[w].gen = gen[s]
       /\ workers[w].epoch = breakerEpoch
       /\ now <= workers[w].leaseUntil
       /\ now >= retryUntil
       /\ turnDebits[s][p] < TurnCap
       /\ sessionDebits[s] < SessionCap
       /\ AdmissionMinuteCount(debitCounts, now) < minuteCap
       /\ debitCounts[now] < MaxMinuteStore
       /\ debitCounts' = [debitCounts EXCEPT ![now] = @ + 1]
       /\ debitLog' = [debitLog EXCEPT ![<<now, s, p>>] = @ + 1]
       /\ debitLogSizePrev' = Max(debitLogSizePrev, RefTotalCount(debitLog'))
       /\ turnDebits' = [turnDebits EXCEPT ![s][p] = @ + 1]
       /\ sessionDebits' = [sessionDebits EXCEPT ![s] = @ + 1]
       /\ workers' = [workers EXCEPT ![w].phase = "debited", ![w].permit = TRUE]
       /\ lastDebit' = DebitObservation(w, s, p)
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        pending, covered, deliveredGen, cache, postSnapTouches, staleEnvelopes,
        lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 3. Negative-control split debit (FaultStaleDebit = TRUE):               *)
(*    ReadQuotaStale checks minuteCap without lock; StaleWriteDebit keeps  *)
(*    owner/gen/epoch/retryUntil fences and skips only the minuteCap check.*)
(***************************************************************************)
ReadQuotaStale(w) ==
    /\ scenario = "quota"
    /\ FaultStaleDebit
    /\ workers[w].phase \in {"reserved", "unsupported"}
    /\ workers[w].sends < MaxSends
    /\ ~workers[w].permit
    /\ ~workers[w].staleReadOk
    /\ LET s == workers[w].session
           p == workers[w].prompt
       IN
       /\ owner[s] = w
       /\ workers[w].gen = gen[s]
       /\ workers[w].epoch = breakerEpoch
       /\ now <= workers[w].leaseUntil
       /\ now >= retryUntil
       /\ turnDebits[s][p] < TurnCap
       /\ sessionDebits[s] < SessionCap
       /\ AdmissionMinuteCount(debitCounts, now) < minuteCap
       /\ workers' = [workers EXCEPT ![w].staleReadOk = TRUE]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen, cache,
        postSnapTouches, staleEnvelopes,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

StaleWriteDebit(w) ==
    /\ scenario = "quota"
    /\ FaultStaleDebit
    /\ workers[w].phase \in {"reserved", "unsupported"}
    /\ workers[w].sends < MaxSends
    /\ ~workers[w].permit
    /\ workers[w].staleReadOk
    /\ RefTotalCount(debitLog) < MaxDebitLog
    /\ debitCounts[now] < MaxMinuteStore
    /\ LET s == workers[w].session
           p == workers[w].prompt
       IN
       /\ owner[s] = w
       /\ workers[w].gen = gen[s]
       /\ workers[w].epoch = breakerEpoch
       /\ now >= retryUntil
       /\ turnDebits[s][p] < TurnCap
       /\ sessionDebits[s] < SessionCap
       /\ debitCounts' = [debitCounts EXCEPT ![now] = @ + 1]
       /\ debitLog' = [debitLog EXCEPT ![<<now, s, p>>] = @ + 1]
       /\ debitLogSizePrev' = Max(debitLogSizePrev, RefTotalCount(debitLog'))
       /\ turnDebits' = [turnDebits EXCEPT ![s][p] = @ + 1]
       /\ sessionDebits' = [sessionDebits EXCEPT ![s] = @ + 1]
       /\ workers' = [workers EXCEPT
            ![w].phase = "debited",
            ![w].permit = TRUE,
            ![w].staleReadOk = FALSE
          ]
       /\ lastDebit' = DebitObservation(w, s, p)
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        pending, covered, deliveredGen, cache, postSnapTouches, staleEnvelopes,
        lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 4. Consume the single-use committed permit and transition to sent.      *)
(***************************************************************************)
SendWithPermit(w) ==
    /\ workers[w].phase = "debited"
    /\ workers[w].permit
    /\ workers[w].sends < MaxSends
    /\ LET s == workers[w].session IN
       IF \/ owner[s] # w
          \/ workers[w].gen # gen[s]
          \/ workers[w].epoch # breakerEpoch
          \/ now > workers[w].leaseUntil
       THEN /\ owner' = IF owner[s] = w THEN [owner EXCEPT ![s] = NoOwner] ELSE owner
            /\ workers' = [workers EXCEPT ![w] = IdleWorker]
            /\ postSnapTouches' = [postSnapTouches EXCEPT ![w] = {}]
       ELSE /\ workers' = [workers EXCEPT
                 ![w].phase = "sent",
                 ![w].permit = FALSE,
                 ![w].sends = @ + 1,
                 ![w].sendTime = now,
                 ![w].sentAtEpoch = breakerEpoch,
                 ![w].sentAuthRev = authRev[s]
               ]
            /\ UNCHANGED <<owner, postSnapTouches>>
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen, cache,
        staleEnvelopes, lastDebit, lastPublish, lastDelivery,
        lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 5. Receive response from an in-flight send: validated, unsupported      *)
(*    (enabling one-shot fallback debit when sends = 1), or http429 with   *)
(*    short (Cooldown) or long (LongRetryAfter) candidate horizon.         *)
(***************************************************************************)
ReceiveResponse(w, outcome, delta) ==
    /\ workers[w].phase = "sent"
    /\ (outcome = "unsupported" => scenario = "quota" /\ workers[w].sends = 1 /\ delta = Cooldown)
    /\ (outcome = "validated" => delta = Cooldown)
    /\ (outcome = "http429" => scenario = "backoff" /\ delta \in RetryDeltas)
    /\ workers' = [workers EXCEPT ![w].phase = outcome, ![w].retryDelta = delta]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen, cache,
        postSnapTouches, staleEnvelopes,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 6. Observe HTTP 429: monotonically extend retryUntil under epoch fence  *)
(*    and end worker without refunding the committed debit.                *)
(***************************************************************************)
Observe429(w) ==
    /\ workers[w].phase = "http429"
    /\ LET s == workers[w].session
           candidate == now + workers[w].retryDelta
           fenceOk == (workers[w].epoch = breakerEpoch)
       IN
       /\ IF fenceOk
          THEN /\ last429' = [prior |-> retryUntil, observed |-> candidate, cooldown |-> now + Cooldown]
               /\ retryUntil' = Max(retryUntil, candidate)
          ELSE UNCHANGED <<last429, retryUntil>>
       /\ last429FenceOk' =
            (workers[w].epoch = breakerEpoch \/ UNCHANGED <<last429, retryUntil>>)
       /\ owner' = IF owner[s] = w THEN [owner EXCEPT ![s] = NoOwner] ELSE owner
       /\ workers' = [workers EXCEPT ![w] = IdleWorker]
       /\ postSnapTouches' = [postSnapTouches EXCEPT ![w] = {}]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch,
        debitCounts, debitLog, debitLogSizePrev,
        gen, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen, cache,
        staleEnvelopes, lastDebit, lastPublish, lastDelivery,
        lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 7. Complete and publish from validated state: recheck owner, generation,*)
(*    and epoch. Publishes at most once and clears only snapshot P bits.  *)
(*    Caches the observation only while its send authorization is current. *)
(***************************************************************************)
CompleteAndPublish(w) ==
    /\ workers[w].phase = "validated"
    /\ LET s == workers[w].session
           p == workers[w].prompt
           ownerOk == (owner[s] = w)
           genOk == (workers[w].gen = gen[s])
           epochOk == (workers[w].epoch = breakerEpoch)
           valid == (ownerOk /\ genOk /\ epochOk)
       IN
       /\ workers' = [workers EXCEPT ![w] = IdleWorker]
       /\ owner' = IF ownerOk THEN [owner EXCEPT ![s] = NoOwner] ELSE owner
       /\ postSnapTouches' = [postSnapTouches EXCEPT ![w] = {}]
       /\ IF ~valid
          THEN UNCHANGED <<committedPrompts, pushCount, pending, covered, cache, lastTouchCommitOk, lastPublish>>
          ELSE /\ lastPublish' = [
                    published |-> TRUE,
                    ownerMatch |-> ownerOk,
                    genMatch |-> genOk,
                    epochMatch |-> workers[w].epoch = breakerEpoch
                  ]
               /\ IF pushCount[s][p] = 0
                  THEN /\ pushCount' = [pushCount EXCEPT ![s][p] = 1]
                       /\ committedPrompts' = [committedPrompts EXCEPT ![s] = @ \cup {p}]
                  ELSE UNCHANGED <<pushCount, committedPrompts>>
               /\ LET newPending == pending[s] \ workers[w].snap IN
                  /\ pending' = [pending EXCEPT ![s] = newPending]
                  /\ covered' = [covered EXCEPT ![s] = @ \cup workers[w].snap]
                  /\ lastTouchCommitOk' = (postSnapTouches[w] \subseteq pending'[s])
               /\ IF workers[w].sentAuthRev = authRev[s]
                  THEN cache' = [
                         valid |-> TRUE,
                         session |-> s,
                         gen |-> gen[s],
                         reqKey |-> workers[w].reqKey,
                         authRev |-> workers[w].sentAuthRev,
                         sentAuthRev |-> workers[w].sentAuthRev,
                         authRevAtPublish |-> authRev[s],
                         created |-> now
                       ]
                  ELSE UNCHANGED cache
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, authRev, reservedPrompts,
        turnDebits, sessionDebits, deliveredGen, staleEnvelopes,
        lastDebit, lastDelivery, lastCacheHit, lastReplay
       >>

(***************************************************************************)
(* 8. Process a paused worker's retained envelope after compaction or      *)
(*    breaker rollover. The old owner may still match at completion.       *)
(***************************************************************************)
CompletionEnvelope(w) == [
    worker |-> w,
    session |-> workers[w].session,
    prompt |-> workers[w].prompt,
    gen |-> workers[w].gen,
    epoch |-> workers[w].epoch,
    snap |-> workers[w].snap
]

CompleteEnvelope(env) ==
    /\ env \in staleEnvelopes
    /\ LET ownerOk == (owner[env.session] = env.worker)
           genOk == (env.gen = gen[env.session])
           epochOk == (env.epoch = breakerEpoch)
           canPublish == (ownerOk /\ genOk /\ epochOk)
       IN
       /\ staleEnvelopes' = staleEnvelopes \ {env}
       /\ IF ~canPublish
          THEN UNCHANGED <<pushCount, committedPrompts, lastPublish>>
          ELSE /\ lastPublish' = [
                    published |-> TRUE,
                    ownerMatch |-> ownerOk,
                    genMatch |-> genOk,
                    epochMatch |-> env.epoch = breakerEpoch
                  ]
               /\ pushCount' = [pushCount EXCEPT ![env.session][env.prompt] = 1]
               /\ committedPrompts' = [committedPrompts EXCEPT ![env.session] = @ \cup {env.prompt}]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts,
        turnDebits, sessionDebits, pending, covered, deliveredGen,
        cache, workers, postSnapTouches,
        lastDebit, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 9. Serve a strictly fresh, authorized, key-matching cache hit with zero *)
(*    debits and zero delivery promotion.                                  *)
(***************************************************************************)
ServeCacheHit(w, s) ==
    /\ scenario = "cache"
    /\ workers[w].phase = "reserved"
    /\ workers[w].session = s
    /\ workers[w].sends = 0
    /\ ~workers[w].permit
    /\ owner[s] = w
    /\ workers[w].gen = gen[s]
    /\ cache.valid
    /\ cache.session = s
    /\ cache.gen = gen[s]
    /\ cache.reqKey = workers[w].reqKey
    /\ cache.authRev = authRev[s]
    /\ cache.created <= now
    /\ now - cache.created < CacheTTL
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, authRev, reservedPrompts,
        turnDebits, sessionDebits, deliveredGen, cache, staleEnvelopes,
        lastDebit, lastPublish, lastDelivery, lastReplay
       >>
    /\ LET p == workers[w].prompt
           newPending == pending[s] \ workers[w].snap
       IN
       /\ IF pushCount[s][p] = 0
          THEN /\ pushCount' = [pushCount EXCEPT ![s][p] = 1]
               /\ committedPrompts' = [committedPrompts EXCEPT ![s] = @ \cup {p}]
          ELSE UNCHANGED <<pushCount, committedPrompts>>
       /\ pending' = [pending EXCEPT ![s] = newPending]
       /\ covered' = [covered EXCEPT ![s] = @ \cup workers[w].snap]
       /\ lastTouchCommitOk' = (postSnapTouches[w] \subseteq pending'[s])
       /\ owner' = [owner EXCEPT ![s] = NoOwner]
       /\ workers' = [workers EXCEPT ![w] = IdleWorker]
       /\ postSnapTouches' = [postSnapTouches EXCEPT ![w] = {}]
       /\ lastCacheHit' = [
            active |-> TRUE,
            session |-> s,
            cacheValid |-> cache.valid,
            cacheSession |-> cache.session,
            cacheGen |-> cache.gen,
            activeGen |-> gen[s],
            cacheReqKey |-> cache.reqKey,
            reqKey |-> workers[w].reqKey,
            cacheAuthRev |-> cache.authRev,
            activeAuthRev |-> authRev[s],
            sentAuthRev |-> cache.sentAuthRev,
            created |-> cache.created,
            servedAt |-> now,
            debitLogDelta |-> RefTotalCount(debitLog') - RefTotalCount(debitLog),
            debitCountsUnchanged |-> (debitCounts' = debitCounts),
            turnDebitDelta |-> turnDebits'[s][p] - turnDebits[s][p],
            sessionDebitDelta |-> sessionDebits'[s] - sessionDebits[s],
            deliveredChanged |-> (deliveredGen' # deliveredGen)
          ]

(***************************************************************************)
(* 10. Rotate session auth revision (models consent/auth revocation).      *)
(***************************************************************************)
RevokeAuth(s) ==
    /\ scenario = "cache"
    /\ s = PrimarySession
    /\ authRev[s] < MaxKey
    /\ authRev' = [authRev EXCEPT ![s] = @ + 1]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen,
        cache, workers, postSnapTouches, staleEnvelopes,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 11. Workspace file read touch: OR-sets bit into pending[s] with zero    *)
(*     debits, zero push output, and zero delivery mutation. Idempotent.   *)
(***************************************************************************)
TouchWorkspace(s, bit) ==
    /\ s = PrimarySession
    /\ \/ scenario = "touch_read"
       \/ /\ scenario = "cache"
          /\ cache.valid
          /\ owner[s] # NoOwner
          /\ workers[owner[s]].phase = "reserved"
    /\ pending' = [pending EXCEPT ![s] = @ \cup {bit}]
    /\ postSnapTouches' = [w \in Workers |->
         IF workers[w].phase \in {"reserved", "debited", "sent", "validated"}
            /\ workers[w].session = s
            /\ workers[w].gen = gen[s]
            /\ bit \notin workers[w].snap
         THEN postSnapTouches[w] \cup {bit}
         ELSE postSnapTouches[w]]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, covered, deliveredGen, cache, workers,
        staleEnvelopes, lastDebit, lastPublish, lastDelivery,
        lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 12. ReadGuard staged receipt evaluation with independent kind,          *)
(*     hostAccepted, and generation facts. Records ACTUAL before->after    *)
(*     delivery transition without manual violation flags.                 *)
(***************************************************************************)
ReadGuardDeliver(s, kind, hostAccepted, g) ==
    /\ scenario = "touch_read"
    /\ s = PrimarySession
    /\ LET allowed ==
               /\ kind = "full"
               /\ hostAccepted
               /\ g = gen[s]
           faultPromotes ==
               /\ FaultFilteredRead
               /\ kind = "filtered"
               /\ hostAccepted
               /\ g = gen[s]
           promote == allowed \/ faultPromotes
           nextDel == IF promote THEN g ELSE deliveredGen[s]
       IN
       /\ deliveredGen' = [deliveredGen EXCEPT ![s] = nextDel]
       /\ lastDelivery' =
            IF deliveredGen'[s] # deliveredGen[s]
            THEN [
              changed |-> TRUE,
              session |-> s,
              beforeGen |-> deliveredGen[s],
              afterGen |-> deliveredGen'[s],
              activeGen |-> gen[s],
              cause |-> IF kind = "full" THEN "full_receipt" ELSE "filtered_receipt",
              receiptGen |-> g,
              hostAccepted |-> hostAccepted
            ]
            ELSE lastDelivery
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, cache, workers,
        postSnapTouches, staleEnvelopes,
        lastDebit, lastPublish, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 13. Compact generation: advances gen[s], resets pending/covered, clears *)
(*     owner, and retains up to one stale validated envelope so the same   *)
(*     worker can later re-reserve gen=2 and test the generation fence.    *)
(***************************************************************************)
CompactGeneration(s) ==
    /\ gen[s] < MaxGen
    /\ s = PrimarySession
    /\ gen' = [gen EXCEPT ![s] = @ + 1]
    /\ pending' = [pending EXCEPT ![s] = {}]
    /\ covered' = [covered EXCEPT ![s] = {}]
    /\ owner' = [owner EXCEPT ![s] = NoOwner]
    /\ postSnapTouches' = [w \in Workers |->
         IF workers[w].session = s THEN {} ELSE postSnapTouches[w]]
    /\ staleEnvelopes' =
         IF scenario = "touch_read" /\ Cardinality(staleEnvelopes) = 0
         THEN LET staleWs == {w \in Workers : workers[w].phase = "validated" /\ workers[w].session = s} IN
              IF staleWs = {} THEN staleEnvelopes
              ELSE {CompletionEnvelope(CHOOSE w \in staleWs : TRUE)}
         ELSE staleEnvelopes
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, deliveredGen, cache, workers,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 14. Lease expiry: clears expired owner so a competing worker can claim  *)
(*     and probe while the paused worker retains its stale state.          *)
(***************************************************************************)
ExpireLease(w) ==
    /\ scenario = "quota"
    /\ workers[w].phase \in {"reserved", "debited", "sent"}
    /\ now > workers[w].leaseUntil
    /\ LET s == workers[w].session IN
       /\ owner[s] = w
       /\ owner' = [owner EXCEPT ![s] = NoOwner]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen,
        cache, workers, postSnapTouches, staleEnvelopes,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 15. Worker abort/skip (reserved/unsupported) and crash (before send or  *)
(*     after send). Never refunds committed turn or session debits.        *)
(***************************************************************************)
AbortOrCrash(w) ==
    /\ workers[w].phase \in {"reserved", "debited", "sent", "unsupported"}
    /\ (scenario \in {"cache", "touch_read"} => workers[w].phase = "reserved")
    /\ (scenario = "backoff" => workers[w].phase = "reserved")
    /\ LET s == workers[w].session IN
       owner' = IF owner[s] = w THEN [owner EXCEPT ![s] = NoOwner] ELSE owner
    /\ workers' = [workers EXCEPT ![w] = IdleWorker]
    /\ postSnapTouches' = [postSnapTouches EXCEPT ![w] = {}]
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen, cache,
        staleEnvelopes, lastDebit, lastPublish, lastDelivery,
        lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 16. Replay duplicate of an already-committed prompt p through the real  *)
(*     IsDuplicatePrompt dedup check: zero debits, zero extra pushes.      *)
(***************************************************************************)
ReplayDuplicate(s, p) ==
    /\ scenario \in {"quota", "cache"}
    /\ p \in committedPrompts[s]
    /\ IsDuplicatePrompt(s, p)
    /\ UNCHANGED <<
        scenario, minuteCap, now, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen,
        cache, workers, postSnapTouches, staleEnvelopes,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastTouchCommitOk
       >>
    /\ lastReplay' =
         IF pushCount'[s][p] # pushCount[s][p] \/ RefTotalCount(debitLog') # RefTotalCount(debitLog)
         THEN [
           active |-> TRUE,
           pushDelta |-> pushCount'[s][p] - pushCount[s][p],
           debitDelta |-> RefTotalCount(debitLog') - RefTotalCount(debitLog)
         ]
         ELSE lastReplay

(***************************************************************************)
(* 17. Advance discrete clock up to MaxClock (crosses TTL, retryUntil,     *)
(*     lease expiry, and rolling-minute window expiry equality).           *)
(***************************************************************************)
TickClock ==
    /\ now < MaxClock
    /\ now' = now + 1
    /\ UNCHANGED <<
        scenario, minuteCap, breakerEpoch, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen,
        cache, workers, postSnapTouches, staleEnvelopes,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

(***************************************************************************)
(* 18. Advance the breaker epoch with old work outstanding in backoff.    *)
(*     Retain a validated envelope to vary epoch independently of owner   *)
(*     and generation when replaying a completion.                         *)
(***************************************************************************)
AdvanceBreakerEpoch(w) ==
    /\ scenario = "backoff"
    /\ breakerEpoch < MaxEpoch
    /\ workers[w].phase \in {"reserved", "debited", "http429", "validated"}
    /\ breakerEpoch' = breakerEpoch + 1
    /\ staleEnvelopes' =
         IF workers[w].phase = "validated" /\ staleEnvelopes = {}
         THEN {CompletionEnvelope(w)}
         ELSE staleEnvelopes
    /\ UNCHANGED <<
        scenario, minuteCap, now, retryUntil, last429, last429FenceOk,
        debitCounts, debitLog, debitLogSizePrev,
        gen, owner, authRev, reservedPrompts, committedPrompts, pushCount,
        turnDebits, sessionDebits, pending, covered, deliveredGen,
        cache, workers, postSnapTouches,
        lastDebit, lastPublish, lastDelivery, lastCacheHit, lastReplay, lastTouchCommitOk
       >>

Idle ==
    /\ now = MaxClock
    /\ \A w \in Workers : workers[w].phase = "idle"
    /\ staleEnvelopes = {}
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Workers, s \in Sessions, p \in PromptIds, rk \in KeyVals : ReservePrompt(w, s, p, rk)
    \/ \E w \in Workers : DebitPermit(w)
    \/ \E w \in Workers : ReadQuotaStale(w)
    \/ \E w \in Workers : StaleWriteDebit(w)
    \/ \E w \in Workers : SendWithPermit(w)
    \/ \E w \in Workers, out \in {"validated", "unsupported", "http429"}, d \in RetryDeltas :
         ReceiveResponse(w, out, d)
    \/ \E w \in Workers : Observe429(w)
    \/ \E w \in Workers : CompleteAndPublish(w)
    \/ \E env \in staleEnvelopes : CompleteEnvelope(env)
    \/ \E w \in Workers, s \in Sessions : ServeCacheHit(w, s)
    \/ \E s \in Sessions : RevokeAuth(s)
    \/ \E s \in Sessions, bit \in DomainBits : TouchWorkspace(s, bit)
    \/ \E s \in Sessions, kind \in {"full", "filtered"}, ok \in BOOLEAN, g \in Generations :
         ReadGuardDeliver(s, kind, ok, g)
    \/ \E s \in Sessions : CompactGeneration(s)
    \/ \E w \in Workers : ExpireLease(w)
    \/ \E w \in Workers : AbortOrCrash(w)
    \/ \E s \in Sessions, p \in PromptIds : ReplayDuplicate(s, p)
    \/ TickClock
    \/ \E w \in Workers : AdvanceBreakerEpoch(w)
    \/ Idle

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Safety invariants                                                       *)
(***************************************************************************)
AtMostOnePushPerTurn ==
    /\ \A s \in Sessions, p \in PromptIds : pushCount[s][p] <= 1
    /\ lastReplay.active => (lastReplay.pushDelta = 0 /\ lastReplay.debitDelta = 0)

NoDebitForCommittedPrompt ==
    lastDebit.active => ~lastDebit.wasCommitted

SendWithinLease ==
    \A w \in Workers : workers[w].sends > 0 => workers[w].sendTime <= workers[w].leaseUntil

NoStaleBreakerEpoch ==
    /\ lastDebit.active => lastDebit.epochMatch
    /\ \A w \in Workers : workers[w].sends > 0 => workers[w].sentAtEpoch = workers[w].epoch
    /\ last429FenceOk

NoStalePublication ==
    lastPublish.published =>
        /\ lastPublish.ownerMatch
        /\ lastPublish.genMatch
        /\ lastPublish.epochMatch

NoStaleDelivery ==
    lastDelivery.changed =>
        /\ lastDelivery.hostAccepted
        /\ lastDelivery.receiptGen = lastDelivery.activeGen
        /\ lastDelivery.afterGen = lastDelivery.activeGen

FilteredReadNeverDelivers ==
    lastDelivery.changed => lastDelivery.cause = "full_receipt"

NoLostDistinctTouch ==
    lastTouchCommitOk

BudgetNeverOvershoots ==
    /\ \A s \in Sessions, p \in PromptIds : turnDebits[s][p] <= TurnCap
    /\ \A s \in Sessions : sessionDebits[s] <= SessionCap
    /\ \A s \in Sessions, p \in PromptIds : RefTurnCount(debitLog, s, p) <= TurnCap
    /\ \A s \in Sessions : RefSessionCount(debitLog, s) <= SessionCap
    /\ RefMinuteCount(debitLog, now) <= minuteCap

ChargesNeverDecrease ==
    /\ RefTotalCount(debitLog) >= debitLogSizePrev
    /\ \A s \in Sessions, p \in PromptIds : turnDebits[s][p] >= RefTurnCount(debitLog, s, p)
    /\ \A s \in Sessions : sessionDebits[s] >= RefSessionCount(debitLog, s)

NoGrantDuringRetryAfter ==
    lastDebit.active => lastDebit.ts >= lastDebit.retryAt

NoEmbargoShortening ==
    /\ retryUntil >= last429.prior
    /\ retryUntil >= last429.observed
    /\ retryUntil >= last429.cooldown

CacheAuthMatchesSend ==
    /\ cache.valid =>
        /\ cache.authRev = cache.sentAuthRev
        /\ cache.authRev = cache.authRevAtPublish
    /\ lastCacheHit.active => lastCacheHit.cacheAuthRev = lastCacheHit.sentAuthRev

CacheHitFreshAndZeroDebit ==
    lastCacheHit.active =>
        /\ lastCacheHit.cacheValid
        /\ lastCacheHit.cacheSession = lastCacheHit.session
        /\ lastCacheHit.cacheGen = lastCacheHit.activeGen
        /\ lastCacheHit.cacheReqKey = lastCacheHit.reqKey
        /\ lastCacheHit.cacheAuthRev = lastCacheHit.activeAuthRev
        /\ lastCacheHit.created <= lastCacheHit.servedAt
        /\ lastCacheHit.servedAt - lastCacheHit.created < CacheTTL
        /\ lastCacheHit.debitLogDelta = 0
        /\ lastCacheHit.debitCountsUnchanged
        /\ lastCacheHit.turnDebitDelta = 0
        /\ lastCacheHit.sessionDebitDelta = 0
        /\ ~lastCacheHit.deliveredChanged

====
