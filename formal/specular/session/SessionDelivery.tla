---- MODULE SessionDelivery ----
EXTENDS Integers, FiniteSets, TLC

(***************************************************************************)
(* Concurrent multi-process session delivery model for skill-issue.        *)
(* Models two hook processes with staged turn reservations, pre-commit     *)
(* crash/retry, atomic scoring+receipt+recommendation commit, post-commit  *)
(* output/omission/replay, independent in-flight MCP/CLI load results      *)
(* preserved across invalidation and request replacement, unsolicited      *)
(* native reads, queued invalidation/catalog updates with stale-guard      *)
(* rejection, fork preserving full parent delivery provenance, permanent   *)
(* retirement tombstones, and independent live cutoff vs watermark.        *)
(*                                                                         *)
(* Source spec: docs/specs/core/session-state-machine.md                   *)
(***************************************************************************)

CONSTANTS
    Sessions,               \* e.g. {"s1", "s2"}
    Skills,                 \* e.g. {"k1"}
    Hooks,                  \* e.g. {"h1", "h2"}
    MaxGen,                 \* >= 3 for stale invalidation headroom
    MaxRev,                 \* >= 3 for stale catalog update headroom
    MaxTime,                \* >= 2 for expiry, cutoff, and timeout coverage
    MaxTurn,                \* >= 2 for turn sequence monotonicity
    EventIds,               \* e.g. {1, 2} with immutable EventTs = eid - 1
    FaultAllowStaleDelivery \* FALSE in positive model; TRUE in negative control

ASSUME MaxGen >= 3
ASSUME MaxRev >= 3
ASSUME MaxTime >= 2
ASSUME MaxTurn >= 2
ASSUME FaultAllowStaleDelivery \in BOOLEAN

Channels == {"mcp", "cli"}
LoadOutcomes == {"success", "partial", "failure", "timeout"}
BindingStates == {
    "discovered",
    "eligible",
    "recommended",
    "load_requested",
    "delivered",
    "unknown",
    "stale"
}
DeliveryOrigins == {"none", "matched_terminal", "native_read"}
ReceiptKinds == {"push", "native", "fork", "load"}
HookPhases == {"idle", "reserved", "committed", "output_done", "output_omitted", "replayed"}

NoParent == "none"
Scope(s, k) == [session |-> s, skill |-> k, root |-> "active"]

ReceiptExpectation(fp, whole) == [
    digest |-> fp,
    byte_count |-> fp + 1,
    whole_file |-> whole
]

VerifiedAttestation(expected) == [
    digest |-> expected.digest,
    byte_count |-> expected.byte_count,
    whole_file |-> TRUE,
    model_visible_verified |-> TRUE
]

NoPending == [
    active |-> FALSE,
    inv |-> 0,
    channel |-> "mcp",
    fp |-> 0,
    gen |-> 0,
    deadline |-> 0,
    expectation |-> ReceiptExpectation(0, FALSE)
]
NoEvidence == [origin |-> "none", gen |-> 0, fp |-> 0]

\* Each event ID carries an immutable replay-stable source timestamp.
EventTs(eid) == eid - 1

PromptKey(gen, eid) == <<gen, "push", eid>>
PromptKeys == (1..MaxGen) \X {"push"} \X EventIds
NoReservations == [key \in PromptKeys |-> 0]

EnvelopeKinds == {"native", "fork", "load"}
EnvelopeRec == [session : Sessions, kind : EnvelopeKinds, gen : 1..MaxGen, eid : EventIds]
Scenarios == {"hooks", "loads", "fork", "versions"}
Violations == {"receipt", "envelope", "invalidation", "catalog", "reservation"}

VARIABLES
    now,                    \* Monotonic logical clock in 0..MaxTime
    cut,                    \* Live replay horizon cutoff in -1..MaxTime
    catalogRev,             \* Active catalog revision in 1..MaxRev
    catalogFp,              \* [Skills -> 1..MaxRev] active catalog fingerprint
    sessions,               \* [Sessions -> session record]
    bindings,               \* [Sessions -> [Skills -> binding record]]
    pending,                \* [Sessions -> [Skills -> pending invocation record]]
    deliveredEvidence,      \* [Sessions -> [Skills -> [origin, gen, fp]]]
    hooks,                  \* [Hooks -> staged reservation & commit worker state]
    inFlightLoads,          \* Outstanding source requests, independent of live pending rows
    queuedInvalidations,    \* Set of [session, expectedGen]
    queuedCatalogUpdates,   \* Set of [expectedRev]
    tombstones,             \* Permanent retired session set
    retiredLog,             \* Ghost set of every session ever retired
    maxGenSeen,             \* Ghost [Sessions -> 0..MaxGen]
    receipts,               \* Active SQLite receipts: set of [session, kind, gen, eid]
    appliedKeys,            \* Ghost set of [session, kind, gen, eid] applied >0 times
    pushAttemptKeys,        \* Ghost set of [session, kind, gen, eid] emitted >0 times
    duplicateApply,         \* Ghost: TRUE if any receipt key applied twice
    duplicatePush,          \* Ghost: TRUE if any push key attempted twice
    terminalMatchedOk,      \* Ghost: TRUE if every accepted terminal satisfied strictMatch
    pushAfterDelivered,     \* Ghost: TRUE if output was attempted over an already delivered binding
    forkParentIntact,       \* Ghost: TRUE if every fork preserved complete parent state
    violations,            \* Ghost witnesses from actual transition outcomes
    envelopes,             \* Immutable source envelopes available for dispatch and replay
    rejectedEnvelopes,     \* Old-generation envelopes attempted and rejected
    scenario               \* Fixed interleaving family for the run

vars == <<
    now, cut, catalogRev, catalogFp, sessions, bindings, pending,
    deliveredEvidence, hooks, inFlightLoads, queuedInvalidations,
    queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen, receipts,
    appliedKeys, pushAttemptKeys, duplicateApply, duplicatePush,
    terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
>>

FreshSession(parent, floor) == [
    alive |-> TRUE,
    gen |-> 1,
    parent |-> parent,
    loadFloor |-> floor,
    watermark |-> -1,
    nextTurn |-> 1,
    lastAppliedTurn |-> 0,
    latestPromptTs |-> -1,
    reservations |-> NoReservations
]

DeadSession == [
    loadFloor |-> 0,
    alive |-> FALSE,
    gen |-> 0,
    parent |-> NoParent,
    watermark |-> -1,
    nextTurn |-> 1,
    lastAppliedTurn |-> 0,
    latestPromptTs |-> -1,
    reservations |-> NoReservations
]

FreshBinding(k) == [
    state |-> "discovered",
    fp |-> catalogFp[k],
    gen |-> 1,
    recCount |-> 0,
    reentry |-> FALSE
]

IdleHook == [
    phase |-> "idle",
    session |-> "s1",
    skill |-> "k1",
    gen |-> 0,
    rev |-> 1,
    turnSeq |-> 0,
    eid |-> 1
]

SessionRec == [
    alive : BOOLEAN,
    gen : 0..MaxGen,
    parent : Sessions \cup {NoParent},
    loadFloor : 0..MaxTime,
    watermark : -1..MaxTime,
    nextTurn : 1..(MaxTurn + 1),
    lastAppliedTurn : 0..MaxTurn,
    latestPromptTs : -1..MaxTime,
    reservations : [PromptKeys -> 0..MaxTurn]
]

BindingRec == [
    state : BindingStates,
    fp : 1..MaxRev,
    gen : 0..MaxGen,
    recCount : 0..2,
    reentry : BOOLEAN
]

ReceiptExpectationRec == [
    digest : 0..MaxRev,
    byte_count : 1..(MaxRev + 1),
    whole_file : BOOLEAN
]

PendingRec == [
    active : BOOLEAN,
    inv : EventIds \cup {0},
    channel : Channels,
    fp : 0..MaxRev,
    gen : 0..MaxGen,
    deadline : 0..(MaxTime + 1),
    expectation : ReceiptExpectationRec
]

EvidenceRec == [
    origin : DeliveryOrigins,
    gen : 0..MaxGen,
    fp : 0..MaxRev
]

HookRec == [
    phase : HookPhases,
    session : Sessions,
    skill : Skills,
    gen : 0..MaxGen,
    rev : 1..MaxRev,
    turnSeq : 0..MaxTurn,
    eid : EventIds
]

LoadRequestRec == [
    session : Sessions,
    skill : Skills,
    inv : EventIds,
    channel : Channels,
    fp : 1..MaxRev,
    gen : 1..MaxGen,
    deadline : 0..(MaxTime + 1),
    expectation : ReceiptExpectationRec
]

QueuedInvRec == [session : Sessions, expectedGen : 1..MaxGen]
QueuedCatRec == [expectedRev : 1..MaxRev]
ReceiptRec == [session : Sessions, kind : ReceiptKinds, gen : 1..MaxGen, eid : EventIds]

TypeOK ==
    /\ now \in 0..MaxTime
    /\ cut \in -1..MaxTime
    /\ catalogRev \in 1..MaxRev
    /\ catalogFp \in [Skills -> 1..MaxRev]
    /\ sessions \in [Sessions -> SessionRec]
    /\ bindings \in [Sessions -> [Skills -> BindingRec]]
    /\ pending \in [Sessions -> [Skills -> PendingRec]]
    /\ deliveredEvidence \in [Sessions -> [Skills -> EvidenceRec]]
    /\ hooks \in [Hooks -> HookRec]
    /\ inFlightLoads \subseteq LoadRequestRec
    /\ queuedInvalidations \subseteq QueuedInvRec
    /\ queuedCatalogUpdates \subseteq QueuedCatRec
    /\ tombstones \subseteq Sessions
    /\ retiredLog \subseteq Sessions
    /\ maxGenSeen \in [Sessions -> 0..MaxGen]
    /\ receipts \subseteq ReceiptRec
    /\ appliedKeys \subseteq ReceiptRec
    /\ pushAttemptKeys \subseteq ReceiptRec
    /\ duplicateApply \in BOOLEAN
    /\ duplicatePush \in BOOLEAN
    /\ terminalMatchedOk \in BOOLEAN
    /\ pushAfterDelivered \in BOOLEAN
    /\ forkParentIntact \in BOOLEAN
    /\ violations \subseteq Violations
    /\ envelopes \subseteq EnvelopeRec
    /\ rejectedEnvelopes \subseteq envelopes
    /\ scenario \in Scenarios

ReceiptPresent(s, kind, gen, eid) ==
    [session |-> s, kind |-> kind, gen |-> gen, eid |-> eid] \in receipts

CanAcceptEvent(s, kind, gen, eid) ==
    LET ts == EventTs(eid) IN
    /\ sessions[s].alive
    /\ s \notin tombstones
    /\ ts <= now
    /\ ts > cut
    /\ ts > sessions[s].watermark
    /\ gen = sessions[s].gen
    /\ ~ReceiptPresent(s, kind, gen, eid)

InvalidateBinding(b, newGen, newFp) ==
    [
        state |-> IF b.state = "discovered" THEN "discovered" ELSE "stale",
        fp |-> newFp,
        gen |-> newGen,
        recCount |-> 0,
        reentry |-> FALSE
    ]

InitBase ==
    /\ now = 0
    /\ cut = -1
    /\ catalogRev = 1
    /\ catalogFp = [k \in Skills |-> 1]
    /\ sessions = [s \in Sessions |->
        IF s = "s1" THEN FreshSession(NoParent, 0) ELSE DeadSession]
    /\ bindings = [s \in Sessions |-> [k \in Skills |-> FreshBinding(k)]]
    /\ pending = [s \in Sessions |-> [k \in Skills |-> NoPending]]
    /\ deliveredEvidence = [s \in Sessions |-> [k \in Skills |-> NoEvidence]]
    /\ hooks = [h \in Hooks |-> IdleHook]
    /\ inFlightLoads = {}
    /\ queuedInvalidations = {}
    /\ queuedCatalogUpdates = {}
    /\ tombstones = {}
    /\ retiredLog = {}
    /\ maxGenSeen = [s \in Sessions |-> IF s = "s1" THEN 1 ELSE 0]
    /\ receipts = {}
    /\ appliedKeys = {}
    /\ pushAttemptKeys = {}
    /\ duplicateApply = FALSE
    /\ duplicatePush = FALSE
    /\ terminalMatchedOk = TRUE
    /\ pushAfterDelivered = FALSE
    /\ forkParentIntact = TRUE
    /\ violations = {}
    /\ envelopes = {}
    /\ rejectedEnvelopes = {}

Init == InitBase /\ scenario \in {"hooks", "loads", "fork"}
VersionsInit == InitBase /\ scenario = "versions"

(***************************************************************************)
(* 1. Start absent non-retired session                                     *)
(***************************************************************************)
StartSession(s) ==
    /\ ~sessions[s].alive
    /\ s \notin tombstones
    /\ sessions' = [sessions EXCEPT ![s] = FreshSession(NoParent, now)]
    /\ bindings' = [bindings EXCEPT ![s] = [k \in Skills |-> FreshBinding(k)]]
    /\ pending' = [pending EXCEPT ![s] = [k \in Skills |-> NoPending]]
    /\ deliveredEvidence' = [deliveredEvidence EXCEPT ![s] = [k \in Skills |-> NoEvidence]]
    /\ maxGenSeen' = [maxGenSeen EXCEPT ![s] = IF @ < 1 THEN 1 ELSE @]
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, hooks, inFlightLoads,
        queuedInvalidations, queuedCatalogUpdates, tombstones, retiredLog,
        receipts, appliedKeys, pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

(***************************************************************************)
(* 2. Fork(parent, child) — verifies complete parent projection            *)
(***************************************************************************)
ForkSession(env, c) ==
    LET p == env.session IN
    /\ p # c
    /\ ~sessions[c].alive
    /\ c \notin tombstones
    /\ LET rKey == env
           nextSessions == [sessions EXCEPT ![c] = FreshSession(p, EventTs(env.eid))]
           nextBindings == [bindings EXCEPT ![c] = [k \in Skills |-> FreshBinding(k)]]
           nextPending  == [pending  EXCEPT ![c] = [k \in Skills |-> NoPending]]
           nextEvidence == [deliveredEvidence EXCEPT ![c] = [k \in Skills |-> NoEvidence]]
       IN
       /\ sessions' = nextSessions
       /\ bindings' = nextBindings
       /\ pending' = nextPending
       /\ deliveredEvidence' = nextEvidence
       /\ receipts' = receipts \cup {rKey}
       /\ appliedKeys' = appliedKeys \cup {rKey}
       /\ duplicateApply' = (duplicateApply \/ rKey \in appliedKeys)
       /\ violations' = violations \cup
            (IF env.gen = sessions[p].gen THEN {} ELSE {"envelope"})
       /\ forkParentIntact' =
            (forkParentIntact
             /\ nextSessions[p] = sessions[p]
             /\ nextBindings[p] = bindings[p]
             /\ nextPending[p] = pending[p]
             /\ nextEvidence[p] = deliveredEvidence[p])
    /\ maxGenSeen' = [maxGenSeen EXCEPT ![c] = IF @ < 1 THEN 1 ELSE @]
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, hooks, inFlightLoads,
        queuedInvalidations, queuedCatalogUpdates, tombstones, retiredLog,
        pushAttemptKeys, duplicatePush, terminalMatchedOk, pushAfterDelivered
       >>

(***************************************************************************)
(* 3. Hook reservation, pre-commit crash, atomic commit, output, replay    *)
(***************************************************************************)
ReserveHook(h, s, k, eid) ==
    /\ hooks[h].phase = "idle"
    /\ LET gen == sessions[s].gen
           key == PromptKey(gen, eid)
           existing == sessions[s].reservations[key]
           seq == IF existing # 0 THEN existing ELSE sessions[s].nextTurn
       IN
       /\ CanAcceptEvent(s, "push", gen, eid)
       /\ IF existing # 0
          THEN UNCHANGED sessions
          ELSE /\ seq <= MaxTurn
               /\ EventTs(eid) >= sessions[s].latestPromptTs
               /\ sessions' = [sessions EXCEPT
                    ![s].nextTurn = @ + 1,
                    ![s].latestPromptTs = EventTs(eid),
                    ![s].reservations[key] = seq]
       /\ hooks' = [hooks EXCEPT ![h] = [
            phase |-> "reserved",
            session |-> s,
            skill |-> k,
            gen |-> gen,
            rev |-> catalogRev,
            turnSeq |-> seq,
            eid |-> eid
          ]]
       /\ violations' = violations \cup
            (IF existing # 0 /\ hooks'[h].turnSeq # existing THEN {"reservation"} ELSE {})
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, bindings, pending,
        deliveredEvidence, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        receipts, appliedKeys, pushAttemptKeys, duplicateApply,
        duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact
       >>

PreCommitCrash(h) ==
    /\ hooks[h].phase = "reserved"
    /\ hooks' = [hooks EXCEPT ![h] = IdleHook]
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        receipts, appliedKeys, pushAttemptKeys, duplicateApply,
        duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

CommitHook(h) ==
    /\ hooks[h].phase = "reserved"
    /\ LET s == hooks[h].session
           k == hooks[h].skill
           eid == hooks[h].eid
           hGen == hooks[h].gen
           rKey == [session |-> s, kind |-> "push", gen |-> hGen, eid |-> eid]
           canCommit ==
               /\ CanAcceptEvent(s, "push", hGen, eid)
               /\ sessions[s].reservations[PromptKey(hGen, eid)] = hooks[h].turnSeq
               /\ hooks[h].rev = catalogRev
               /\ hooks[h].turnSeq > sessions[s].lastAppliedTurn
               /\ bindings[s][k].gen = sessions[s].gen
               /\ bindings[s][k].fp = catalogFp[k]
               /\ bindings[s][k].state \in {"discovered", "eligible", "stale", "unknown"}
               /\ bindings[s][k].recCount < 2
       IN
       IF canCommit
       THEN /\ hooks' = [hooks EXCEPT ![h].phase = "committed"]
            /\ sessions' = [sessions EXCEPT ![s].lastAppliedTurn = hooks[h].turnSeq]
            /\ bindings' = [bindings EXCEPT
                ![s][k].state = "recommended",
                ![s][k].recCount = @ + 1,
                ![s][k].reentry = FALSE]
            /\ receipts' = receipts \cup {rKey}
            /\ appliedKeys' = appliedKeys \cup {rKey}
            /\ duplicateApply' = (duplicateApply \/ rKey \in appliedKeys)
            /\ UNCHANGED <<
                now, cut, catalogRev, catalogFp, pending, deliveredEvidence,
                inFlightLoads, queuedInvalidations, queuedCatalogUpdates,
                tombstones, retiredLog, maxGenSeen, pushAttemptKeys,
                duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
               >>
       ELSE /\ hooks' = [hooks EXCEPT ![h] = IdleHook]
            /\ UNCHANGED <<
                now, cut, catalogRev, catalogFp, sessions, bindings, pending,
                deliveredEvidence, inFlightLoads, queuedInvalidations,
                queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
                receipts, appliedKeys, pushAttemptKeys, duplicateApply,
                duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
               >>

PostCommitOutput(h) ==
    /\ hooks[h].phase = "committed"
    /\ LET s == hooks[h].session
           k == hooks[h].skill
           rKey == [session |-> s, kind |-> "push", gen |-> hooks[h].gen, eid |-> hooks[h].eid]
           mayEmit ==
               /\ sessions[s].alive
               /\ hooks[h].gen = sessions[s].gen
               /\ hooks[h].rev = catalogRev
               /\ bindings[s][k].state # "delivered"
       IN
       /\ hooks' = [hooks EXCEPT ![h] = [
            @ EXCEPT !.phase = IF mayEmit THEN "output_done" ELSE "output_omitted",
                     !.rev = 1, !.turnSeq = 0
          ]]
       /\ IF mayEmit
          THEN /\ pushAttemptKeys' = pushAttemptKeys \cup {rKey}
               /\ duplicatePush' = (duplicatePush \/ rKey \in pushAttemptKeys)
               /\ pushAfterDelivered' = (pushAfterDelivered \/ bindings[s][k].state = "delivered")
          ELSE UNCHANGED <<pushAttemptKeys, duplicatePush, pushAfterDelivered>>
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        receipts, appliedKeys, duplicateApply, terminalMatchedOk, forkParentIntact, violations
       >>

PostCommitCrash(h) ==
    /\ hooks[h].phase = "committed"
    /\ hooks' = [hooks EXCEPT ![h] = [
         @ EXCEPT !.phase = "output_omitted", !.rev = 1, !.turnSeq = 0
       ]]
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        receipts, appliedKeys, pushAttemptKeys, duplicateApply,
        duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

SymmetryHooks == Permutations(Hooks)

ReplayHook(h) ==
    /\ hooks[h].phase \in {"output_done", "output_omitted"}
    /\ LET s == hooks[h].session
           hGen == hooks[h].gen
           eid == hooks[h].eid
           rKey == [session |-> s, kind |-> "push", gen |-> hGen, eid |-> eid]
       IN
       IF CanAcceptEvent(s, "push", hGen, eid)
       THEN /\ duplicateApply' = (duplicateApply \/ rKey \in appliedKeys)
            /\ appliedKeys' = appliedKeys \cup {rKey}
            /\ receipts' = receipts \cup {rKey}
            /\ hooks' = [hooks EXCEPT ![h] = [IdleHook EXCEPT !.phase = "replayed"]]
       ELSE /\ hooks' = [hooks EXCEPT ![h] = [IdleHook EXCEPT !.phase = "replayed"]]
            /\ UNCHANGED <<receipts, appliedKeys, duplicateApply>>
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        pushAttemptKeys, duplicatePush, terminalMatchedOk,
        pushAfterDelivered, forkParentIntact, violations
       >>

(***************************************************************************)
(* 4. RequestLoad spawns independent in-flight result                      *)
(***************************************************************************)
SeenInvocation(ledger, s, inv) ==
    \E r \in ledger : r.session = s /\ r.kind = "load" /\ r.eid = inv

\* A gateway envelope can arrive for the first time after a generation change.
\* Its source generation and timestamp are immutable. Only the receipt lookup
\* projects away generation, so a retained invocation cannot stage twice.
RequestLoad(env, k, ch, whole) ==
    LET s == env.session
        inv == env.eid
    IN
    /\ CanAcceptEvent(s, "load", env.gen, inv)
    /\ EventTs(inv) >= sessions[s].loadFloor
    /\ ~SeenInvocation(receipts, s, inv)
    /\ sessions[s].alive
    /\ s \notin tombstones
    /\ bindings[s][k].gen = sessions[s].gen
    /\ bindings[s][k].fp = catalogFp[k]
    /\ bindings[s][k].state \notin {"load_requested", "delivered"}
    /\ ~pending[s][k].active
    /\ LET expected == ReceiptExpectation(catalogFp[k], whole)
           request == [
               session |-> s,
               skill |-> k,
               inv |-> inv,
               channel |-> ch,
               fp |-> catalogFp[k],
               gen |-> env.gen,
               deadline |-> EventTs(inv) + 1,
               expectation |-> expected
             ]
       IN
       /\ now <= request.deadline
       /\ bindings' = [bindings EXCEPT ![s][k].state = "load_requested"]
       /\ pending' = [pending EXCEPT ![s][k] = [
            active |-> TRUE,
            inv |-> request.inv,
            channel |-> request.channel,
            fp |-> request.fp,
            gen |-> request.gen,
            deadline |-> request.deadline,
            expectation |-> expected
          ]]
       /\ inFlightLoads' = inFlightLoads \cup {request}
       /\ receipts' = receipts \cup {env}
       /\ appliedKeys' = appliedKeys \cup {env}
       /\ duplicateApply' = (duplicateApply \/ SeenInvocation(appliedKeys, s, inv))
       /\ violations' = violations \cup
            (IF env.gen = sessions[s].gen /\ EventTs(inv) > cut /\ EventTs(inv) >= sessions[s].loadFloor
                /\ EventTs(inv) > sessions[s].watermark THEN {} ELSE {"envelope"})
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, deliveredEvidence, hooks,
        queuedInvalidations, queuedCatalogUpdates, tombstones, retiredLog,
        maxGenSeen, pushAttemptKeys,
        duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact
       >>

(***************************************************************************)
(* 5. Independent terminal reports and host attestations                  *)
(***************************************************************************)
TerminalReports(request) ==
    LET scope == Scope(request.session, request.skill)
        result == [
            outcome |-> "success",
            scope |-> scope,
            inv |-> request.inv,
            channel |-> request.channel,
            fp |-> request.fp,
            gen |-> request.gen,
            deadline |-> request.deadline,
            attestation |-> VerifiedAttestation(request.expectation)
        ]
    IN
    \* Vary one field at a time while keeping invocation metadata unchanged.
    {result,
     [result EXCEPT !.attestation.model_visible_verified = FALSE],
     [result EXCEPT !.attestation.digest = 0],
     [result EXCEPT !.attestation.byte_count = 0],
     [result EXCEPT !.attestation.whole_file = FALSE],
     [result EXCEPT !.scope.root = "shadowed"]}
    \cup {[result EXCEPT !.outcome = out, !.attestation = [present |-> FALSE]]
          : out \in LoadOutcomes \ {"success"}}

LoadTerminal(request, report) ==
    LET s == request.session
        k == request.skill
        p == pending[s][k]
        b == bindings[s][k]
        receipt == report.attestation
        deadlineOk ==
            IF report.outcome = "timeout"
            THEN now > report.deadline
            ELSE now <= report.deadline
        originCurrent ==
            /\ (report.channel # "mcp" \/ report.outcome = "timeout" \/
                (ReceiptPresent(s, "load", report.gen, report.inv)
                    /\ EventTs(report.inv) >= sessions[s].loadFloor
                    /\ EventTs(report.inv) > cut /\ EventTs(report.inv) > sessions[s].watermark))
        strictMatch ==
            /\ report.inv = p.inv
            /\ report.channel = p.channel
            /\ report.fp = p.fp
            /\ report.fp = b.fp
            /\ report.fp = catalogFp[k]
            /\ report.gen = p.gen
            /\ report.gen = b.gen
            /\ report.gen = sessions[s].gen
            /\ report.deadline = p.deadline
        guardMatch ==
            /\ sessions[s].alive
            /\ s \notin tombstones
            /\ b.state = "load_requested"
            /\ p.active
            /\ report.scope = Scope(s, k)
            /\ originCurrent
            /\ (strictMatch \/ (FaultAllowStaleDelivery /\ report.outcome = "success"))
        evidenceOk ==
            report.outcome # "success" \/
                /\ p.expectation.whole_file
                /\ receipt.whole_file
                /\ receipt.digest = p.expectation.digest
                /\ receipt.byte_count = p.expectation.byte_count
                /\ receipt.model_visible_verified
        validReceipt ==
            p.expectation.whole_file /\ receipt = VerifiedAttestation(p.expectation)
    IN
    /\ deadlineOk
    /\ inFlightLoads' =
         IF guardMatch /\ ~evidenceOk THEN inFlightLoads ELSE inFlightLoads \ {request}
    /\ IF guardMatch /\ evidenceOk
       THEN /\ terminalMatchedOk' = (terminalMatchedOk /\ strictMatch /\ report.scope = Scope(s, k))
            /\ IF report.outcome = "success"
               THEN /\ bindings' = [bindings EXCEPT ![s][k].state = "delivered"]
                    /\ deliveredEvidence' = [deliveredEvidence EXCEPT ![s][k] = [
                         origin |-> "matched_terminal",
                         gen |-> report.gen,
                         fp |-> report.fp
                       ]]
               ELSE /\ bindings' = [bindings EXCEPT ![s][k].state = "unknown"]
                    /\ deliveredEvidence' = [deliveredEvidence EXCEPT ![s][k] = NoEvidence]
            /\ pending' = [pending EXCEPT ![s][k] = NoPending]
       ELSE UNCHANGED <<bindings, pending, deliveredEvidence, terminalMatchedOk>>
    /\ violations' = violations \cup
         (IF report.outcome = "success" /\ ~validReceipt
             /\ <<bindings'[s][k], pending'[s][k], deliveredEvidence'[s][k]>>
                # <<b, p, deliveredEvidence[s][k]>>
          THEN {"receipt"} ELSE {})
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, hooks,
        queuedInvalidations, queuedCatalogUpdates, tombstones, retiredLog,
        maxGenSeen, receipts, appliedKeys, pushAttemptKeys, duplicateApply,
        duplicatePush, pushAfterDelivered, forkParentIntact
       >>

(***************************************************************************)
(* 6. Unsolicited verified reads and fork envelopes retained by the host   *)
(***************************************************************************)
IssueEnvelope(kind) ==
    LET env == [session |-> "s1", kind |-> kind, gen |-> sessions["s1"].gen, eid |-> 1]
    IN
    /\ sessions[env.session].alive
    /\ env \notin envelopes
    /\ envelopes' = envelopes \cup {env}
    /\ UNCHANGED <<vars, rejectedEnvelopes>>

NativeReadObserved(env, k) ==
    LET s == env.session IN
    /\ bindings[s][k].gen = sessions[s].gen
    /\ bindings[s][k].fp = catalogFp[k]
    /\ bindings[s][k].state # "load_requested"
    /\ ~pending[s][k].active
    /\ receipts' = receipts \cup {env}
    /\ appliedKeys' = appliedKeys \cup {env}
    /\ duplicateApply' = (duplicateApply \/ env \in appliedKeys)
    /\ violations' = violations \cup
         (IF env.gen = sessions[s].gen THEN {} ELSE {"envelope"})
    /\ IF bindings[s][k].state # "delivered"
       THEN /\ bindings' = [bindings EXCEPT ![s][k].state = "delivered"]
            /\ deliveredEvidence' = [deliveredEvidence EXCEPT ![s][k] = [
                 origin |-> "native_read",
                 gen |-> env.gen,
                 fp |-> catalogFp[k]
               ]]
       ELSE UNCHANGED <<bindings, deliveredEvidence>>
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, pending, hooks,
        inFlightLoads, queuedInvalidations, queuedCatalogUpdates,
        tombstones, retiredLog, maxGenSeen, pushAttemptKeys,
        duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact
       >>

DispatchEnvelope(env) ==
    /\ UNCHANGED envelopes
    /\ IF CanAcceptEvent(env.session, env.kind, env.gen, env.eid)
       THEN /\ IF env.kind = "native"
               THEN \E k \in Skills : NativeReadObserved(env, k)
               ELSE IF env.kind = "load"
                    THEN \E k \in Skills, whole \in BOOLEAN : RequestLoad(env, k, "mcp", whole)
                    ELSE ForkSession(env, "s2")
            /\ UNCHANGED rejectedEnvelopes
       ELSE /\ env.gen # sessions[env.session].gen
            /\ rejectedEnvelopes' = rejectedEnvelopes \cup {env}
            /\ UNCHANGED vars

(***************************************************************************)
(* 7. Queued invalidation with expected generation (stale rejected)        *)
(***************************************************************************)
QueueInvalidation(s) ==
    /\ sessions[s].alive
    /\ s \notin tombstones
    /\ sessions[s].gen < MaxGen
    /\ Cardinality(queuedInvalidations) < 1
    /\ LET q == [session |-> s, expectedGen |-> sessions[s].gen] IN
       /\ q \notin queuedInvalidations
       /\ queuedInvalidations' = queuedInvalidations \cup {q}
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, hooks, inFlightLoads, queuedCatalogUpdates,
        tombstones, retiredLog, maxGenSeen, receipts, appliedKeys,
        pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

GenerationProjection(s) ==
    <<sessions[s], maxGenSeen[s], bindings[s], pending[s], deliveredEvidence[s]>>

AdvanceGeneration(s) ==
    LET newGen == sessions[s].gen + 1 IN
    /\ sessions' = [sessions EXCEPT
         ![s].gen = newGen,
         ![s].loadFloor = now,
         ![s].nextTurn = 1,
         ![s].lastAppliedTurn = 0,
         ![s].latestPromptTs = -1,
         ![s].reservations = NoReservations]
    /\ maxGenSeen' = [maxGenSeen EXCEPT ![s] = newGen]
    /\ bindings' = [bindings EXCEPT ![s] =
         [k \in Skills |-> InvalidateBinding(bindings[s][k], newGen, catalogFp[k])]]
    /\ pending' = [pending EXCEPT ![s] = [k \in Skills |-> NoPending]]
    /\ deliveredEvidence' = [deliveredEvidence EXCEPT ![s] = [k \in Skills |-> NoEvidence]]

ApplyInvalidation(q) ==
    /\ q \in queuedInvalidations
    /\ queuedInvalidations' = queuedInvalidations \ {q}
    /\ LET s == q.session IN
       /\ IF sessions[s].alive /\ s \notin tombstones /\ sessions[s].gen = q.expectedGen /\ sessions[s].gen < MaxGen
          THEN AdvanceGeneration(s)
          ELSE UNCHANGED <<sessions, maxGenSeen, bindings, pending, deliveredEvidence>>
       /\ violations' = violations \cup
            (IF sessions[s].gen # q.expectedGen /\ GenerationProjection(s)' # GenerationProjection(s)
             THEN {"invalidation"} ELSE {})
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, hooks, inFlightLoads,
        queuedCatalogUpdates, tombstones, retiredLog, receipts,
        appliedKeys, pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact
       >>

CompactNow(s) ==
    /\ sessions[s].alive
    /\ s \notin tombstones
    /\ sessions[s].gen < MaxGen
    /\ queuedInvalidations # {}
    /\ AdvanceGeneration(s)
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, hooks, inFlightLoads,
        queuedInvalidations, queuedCatalogUpdates, tombstones, retiredLog,
        receipts, appliedKeys, pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

(***************************************************************************)
(* 8. Queued catalog update with expected revision (stale rejected)        *)
(***************************************************************************)
QueueCatalogUpdate ==
    /\ catalogRev < MaxRev
    /\ Cardinality(queuedCatalogUpdates) < 1
    /\ LET q == [expectedRev |-> catalogRev] IN
       /\ q \notin queuedCatalogUpdates
       /\ queuedCatalogUpdates' = queuedCatalogUpdates \cup {q}
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, hooks, inFlightLoads, queuedInvalidations,
        tombstones, retiredLog, maxGenSeen, receipts, appliedKeys,
        pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

CatalogProjection == <<catalogRev, catalogFp, bindings, pending, deliveredEvidence>>

AdvanceCatalog ==
    LET newRev == catalogRev + 1 IN
    /\ catalogRev' = newRev
    /\ catalogFp' = [k \in Skills |-> newRev]
    /\ bindings' = [s \in Sessions |->
         IF sessions[s].alive
         THEN [k \in Skills |-> InvalidateBinding(bindings[s][k], sessions[s].gen, newRev)]
         ELSE bindings[s]]
    /\ pending' = [s \in Sessions |->
         IF sessions[s].alive
         THEN [k \in Skills |-> NoPending]
         ELSE pending[s]]
    /\ deliveredEvidence' = [s \in Sessions |->
         IF sessions[s].alive
         THEN [k \in Skills |-> NoEvidence]
         ELSE deliveredEvidence[s]]

ApplyCatalogUpdate(q) ==
    /\ q \in queuedCatalogUpdates
    /\ queuedCatalogUpdates' = queuedCatalogUpdates \ {q}
    /\ IF catalogRev = q.expectedRev /\ catalogRev < MaxRev
       THEN AdvanceCatalog
       ELSE UNCHANGED CatalogProjection
    /\ violations' = violations \cup
         (IF catalogRev # q.expectedRev /\ CatalogProjection' # CatalogProjection
          THEN {"catalog"} ELSE {})
    /\ UNCHANGED <<
        now, cut, sessions, hooks, inFlightLoads, queuedInvalidations,
        tombstones, retiredLog, maxGenSeen, receipts, appliedKeys,
        pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact
       >>

ReindexNow ==
    /\ catalogRev < MaxRev
    /\ queuedCatalogUpdates # {}
    /\ AdvanceCatalog
    /\ UNCHANGED <<
        now, cut, sessions, hooks, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen, receipts,
        appliedKeys, pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

(***************************************************************************)
(* 9. Retire(s) — permanent tombstone                                      *)
(***************************************************************************)
RetireSession(s) ==
    /\ sessions[s].alive
    /\ s \notin tombstones
    /\ tombstones' = tombstones \cup {s}
    /\ retiredLog' = retiredLog \cup {s}
    /\ sessions' = [sessions EXCEPT ![s] = DeadSession]
    /\ bindings' = [bindings EXCEPT ![s] = [k \in Skills |-> FreshBinding(k)]]
    /\ pending' = [pending EXCEPT ![s] = [k \in Skills |-> NoPending]]
    /\ deliveredEvidence' = [deliveredEvidence EXCEPT ![s] = [k \in Skills |-> NoEvidence]]
    /\ receipts' = {r \in receipts : r.session # s}
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, hooks, inFlightLoads,
        queuedInvalidations, queuedCatalogUpdates, maxGenSeen,
        appliedKeys, pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

(***************************************************************************)
(* 10. ClockTick, independent live cutoff AdvanceCut, and PruneReceipts    *)
(***************************************************************************)
ClockTick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<
        cut, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, hooks, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        receipts, appliedKeys, pushAttemptKeys, duplicateApply,
        duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

AdvanceCut ==
    /\ cut < now
    /\ cut' = now
    /\ UNCHANGED <<
        now, catalogRev, catalogFp, sessions, bindings, pending,
        deliveredEvidence, hooks, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        receipts, appliedKeys, pushAttemptKeys, duplicateApply,
        duplicatePush, terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

PruneReceipts ==
    /\ cut >= 0
    /\ \E s \in Sessions : sessions[s].alive /\ sessions[s].watermark < cut
    /\ sessions' = [s \in Sessions |->
        IF sessions[s].alive /\ sessions[s].watermark < cut
        THEN [sessions[s] EXCEPT !.watermark = cut,
              !.reservations = [key \in PromptKeys |-> IF EventTs(key[3]) <= cut THEN 0 ELSE @[key]]]
        ELSE sessions[s]]
    /\ receipts' = {r \in receipts :
        ~(sessions[r.session].alive /\ EventTs(r.eid) <= cut)}
    /\ UNCHANGED <<
        now, cut, catalogRev, catalogFp, bindings, pending,
        deliveredEvidence, hooks, inFlightLoads, queuedInvalidations,
        queuedCatalogUpdates, tombstones, retiredLog, maxGenSeen,
        appliedKeys, pushAttemptKeys, duplicateApply, duplicatePush,
        terminalMatchedOk, pushAfterDelivered, forkParentIntact, violations
       >>

Idle ==
    /\ now = MaxTime
    /\ cut = now
    /\ inFlightLoads = {}
    /\ queuedInvalidations = {}
    /\ queuedCatalogUpdates = {}
    /\ UNCHANGED vars

StateConstraint ==
    /\ maxGenSeen["s1"] + catalogRev <= 3
    /\ ~(queuedInvalidations # {} /\ queuedCatalogUpdates # {})
    /\ cut >= 0 => maxGenSeen["s1"] + catalogRev = 2

HookNext ==
    \/ \E h \in Hooks, k \in Skills, eid \in EventIds : ReserveHook(h, "s1", k, eid)
    \/ \E h \in Hooks : PreCommitCrash(h)
    \/ \E h \in Hooks : CommitHook(h)
    \/ \E h \in Hooks : PostCommitOutput(h)
    \/ \E h \in Hooks : PostCommitCrash(h)
    \/ \E h \in Hooks : ReplayHook(h)

LoadNext(invocations, wholeFileOptions) ==
    \/ \E k \in Skills, inv \in invocations, whole \in wholeFileOptions :
        RequestLoad([session |-> "s1", kind |-> "load", gen |-> sessions["s1"].gen, eid |-> inv],
                    k, IF inv = 1 THEN "mcp" ELSE "cli", whole)
    \/ \E r \in inFlightLoads : \E report \in TerminalReports(r) : LoadTerminal(r, report)

GenerationNext ==
    \/ QueueInvalidation("s1")
    \/ CompactNow("s1")
    \/ \E q \in queuedInvalidations : ApplyInvalidation(q)

CatalogNext ==
    \/ QueueCatalogUpdate
    \/ ReindexNow
    \/ \E q \in queuedCatalogUpdates : ApplyCatalogUpdate(q)

EnvelopeNext ==
    \/ \E kind \in (CASE scenario = "fork" -> {"native", "fork"}
                      [] scenario = "loads" -> {"native", "load"}
                      [] OTHER -> {"native"}) :
        IssueEnvelope(kind)
    \/ \E env \in envelopes : DispatchEnvelope(env)

Next ==
    /\ UNCHANGED scenario
    /\ \/ EnvelopeNext
       \/ /\ UNCHANGED <<envelopes, rejectedEnvelopes>>
          /\ \/ GenerationNext
             \/ CatalogNext
             \/ ClockTick
             \/ AdvanceCut
             \/ PruneReceipts
             \/ Idle
             \/ CASE scenario = "hooks" -> HookNext
                  [] scenario = "loads" -> LoadNext(EventIds, BOOLEAN)
                  [] scenario = "fork" ->
                      \/ StartSession("s2")
                      \/ \E s \in Sessions : RetireSession(s)
                      \/ LoadNext({1}, {TRUE})

VersionsNext ==
    /\ UNCHANGED <<scenario, envelopes, rejectedEnvelopes>>
    /\ \/ GenerationNext
       \/ CatalogNext
       \/ /\ sessions["s1"].gen = MaxGen
          /\ catalogRev = MaxRev
          /\ queuedInvalidations = {}
          /\ queuedCatalogUpdates = {}
          /\ UNCHANGED vars

AllVars == <<vars, envelopes, rejectedEnvelopes, scenario>>
Spec == Init /\ [][Next]_AllVars
VersionsSpec == VersionsInit /\ [][VersionsNext]_AllVars

(***************************************************************************)
(* Invariants                                                              *)
(***************************************************************************)
NoPushAfterDelivered ==
    ~pushAfterDelivered

StaleNeverDelivers ==
    \A s \in Sessions, k \in Skills :
        (sessions[s].alive /\ bindings[s][k].state = "delivered") =>
            /\ deliveredEvidence[s][k].origin \in {"matched_terminal", "native_read"}
            /\ deliveredEvidence[s][k].gen = sessions[s].gen
            /\ deliveredEvidence[s][k].fp = catalogFp[k]
            /\ bindings[s][k].gen = sessions[s].gen
            /\ bindings[s][k].fp = catalogFp[k]

TerminalRequiresMatchingPending ==
    terminalMatchedOk

GenerationMonotonic ==
    \A s \in Sessions :
        sessions[s].alive => sessions[s].gen >= maxGenSeen[s]

ForkPreservesParent ==
    forkParentIntact

TombstonePermanent ==
    \A s \in retiredLog :
        s \in tombstones /\ ~sessions[s].alive

AtMostOnceReceipt ==
    /\ ~duplicateApply
    /\ ~duplicatePush

TerminalRequiresVerifiedReceipt ==
    "receipt" \notin violations

EnvelopeRequiresCurrentGeneration ==
    "envelope" \notin violations

StaleInvalidationPreservesGeneration ==
    "invalidation" \notin violations

StaleCatalogUpdatePreservesCatalog ==
    "catalog" \notin violations

SamePromptReusesReservation ==
    /\ "reservation" \notin violations
    /\ \A h \in Hooks :
         LET w == hooks[h] IN
         (w.phase = "reserved" /\ sessions[w.session].alive
          /\ w.gen = sessions[w.session].gen /\ EventTs(w.eid) > sessions[w.session].watermark)
           => w.turnSeq = sessions[w.session].reservations[PromptKey(w.gen, w.eid)]

====
