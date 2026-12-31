---- MODULE CircuitBreakerLease ----
EXTENDS Naturals, FiniteSets

(***************************************************************************)
(* Concurrent SQLite WAL half-open circuit breaker lease model.            *)
(* Separates admission/claim from actual network send transitions, checks  *)
(* every send and completion against Open cooldown, current lease owner,   *)
(* inclusive expiry (now <= probe_lease_until_ms), and epoch fencing,      *)
(* models a paused process resuming after takeover, enforces immediate     *)
(* auth tripping, and preserves the entire breaker row on fenced Closed    *)
(* policy denial.                                                          *)
(*                                                                         *)
(* Source spec: docs/arch/systemone-protocol.md                            *)
(***************************************************************************)

CONSTANTS
    Procs,                    \* e.g. {"p1", "p2"}
    FailureThreshold,         \* >= 1 (set to 2 to distinguish auth vs transport)
    Cooldown,                 \* > 0
    LeaseDuration,            \* > 0
    MaxTime,                  \* Bounded wall clock horizon
    MaxEpoch,                 \* Bounded epoch counter
    MaxFails,                 \* Bounded consecutive_fails counter
    FaultSkipLeaseExpiryCheck,
    FaultSkipProbeOwnerFence

ASSUME FailureThreshold >= 1
ASSUME Cooldown >= 1
ASSUME LeaseDuration >= 1
ASSUME MaxTime >= 2
ASSUME MaxEpoch >= 5
ASSUME MaxFails >= FailureThreshold
ASSUME FaultSkipLeaseExpiryCheck \in BOOLEAN
ASSUME FaultSkipProbeOwnerFence \in BOOLEAN

Modes == {"closed", "open", "half_open"}
Origins == {"none", "transport", "auth"}
ErrorKinds == {
    "none", "transport", "transient_http", "auth",
    "unsupported", "http_shape", "parse", "policy_denied"
}
Outcomes == {
    "success", "transport", "transient_http", "auth",
    "unsupported", "http_shape", "parse", "policy_denied"
}
ProcStatuses == {
    "idle",
    "admitted_closed",
    "sent_closed",
    "claimed_half_open",
    "sent_half_open"
}
NoOwner == "none"
OperationBudgets == {0, LeaseDuration + 1}
MaxSends == 2

VARIABLES
    now,                    \* Monotonic system clock in 0..MaxTime
    mode,                   \* "closed" | "open" | "half_open"
    consecutiveFails,       \* 0..MaxFails
    openUntil,              \* 0..(MaxTime + Cooldown)
    tripOrigin,             \* "none" | "transport" | "auth"
    lastErrorKind,          \* ErrorKinds
    probeOwner,             \* Procs \cup {"none"}
    probeLeaseUntil,        \* 0..(MaxTime + LeaseDuration)
    probeEpoch,             \* 0..MaxEpoch
    updatedAt,              \* 0..MaxTime
    proc,                   \* [Procs -> local in-flight request record]
    lastProbeSend,          \* Snapshot of the most recent actual half-open send
    openCallViolation,      \* Ghost: TRUE if any admission or send violates Open cooldown
    expiredCommitViolation, \* Ghost: TRUE if expired lease owner committed
    staleEpochViolation,    \* Ghost: TRUE if stale epoch/wrong owner mutated state
    authTripViolation,      \* Ghost: TRUE if accepted auth failure failed to trip
    policyDeniedMutated     \* Ghost: TRUE if Closed policy_denied modified breaker row

breakerRow == <<
    mode, consecutiveFails, openUntil, tripOrigin, lastErrorKind,
    probeOwner, probeLeaseUntil, probeEpoch, updatedAt
>>

vars == <<
    now, breakerRow, proc, lastProbeSend,
    openCallViolation, expiredCommitViolation, staleEpochViolation,
    authTripViolation, policyDeniedMutated
>>

IdleProc == [
    status |-> "idle",
    startEpoch |-> 0,
    admittedMode |-> "closed",
    admittedAt |-> 0,
    admittedOpenUntil |-> 0,
    operationDeadline |-> 0,
    sends |-> 0
]

ProcRec == [
    status : ProcStatuses,
    startEpoch : 0..MaxEpoch,
    admittedMode : Modes,
    admittedAt : 0..MaxTime,
    admittedOpenUntil : 0..(MaxTime + Cooldown),
    operationDeadline : 0..(MaxTime + LeaseDuration + 1),
    sends : 0..MaxSends
]

ProbeSendRec == [
    sender : Procs,
    rowMode : Modes,
    rowOwner : Procs \cup {NoOwner},
    rowEpoch : 0..MaxEpoch,
    startFence : 0..MaxEpoch,
    sampledTime : 0..MaxTime,
    operationDeadline : 0..(MaxTime + LeaseDuration + 1),
    leaseDeadline : 0..(MaxTime + LeaseDuration)
]

TypeOK ==
    /\ now \in 0..MaxTime
    /\ mode \in Modes
    /\ consecutiveFails \in 0..MaxFails
    /\ openUntil \in 0..(MaxTime + Cooldown)
    /\ tripOrigin \in Origins
    /\ lastErrorKind \in ErrorKinds
    /\ probeOwner \in Procs \cup {NoOwner}
    /\ probeLeaseUntil \in 0..(MaxTime + LeaseDuration)
    /\ probeEpoch \in 0..MaxEpoch
    /\ updatedAt \in 0..MaxTime
    /\ proc \in [Procs -> ProcRec]
    /\ lastProbeSend \subseteq ProbeSendRec
    /\ Cardinality(lastProbeSend) <= 1
    /\ openCallViolation \in BOOLEAN
    /\ expiredCommitViolation \in BOOLEAN
    /\ staleEpochViolation \in BOOLEAN
    /\ authTripViolation \in BOOLEAN
    /\ policyDeniedMutated \in BOOLEAN

SampleNow == IF now >= updatedAt THEN now ELSE updatedAt

IncFails(c) == IF c < MaxFails THEN c + 1 ELSE c

NextEpoch == probeEpoch + 1

Init ==
    /\ now = 0
    /\ mode = "closed"
    /\ consecutiveFails = 0
    /\ openUntil = 0
    /\ tripOrigin = "none"
    /\ lastErrorKind = "none"
    /\ probeOwner = NoOwner
    /\ probeLeaseUntil = 0
    /\ probeEpoch = 0
    /\ updatedAt = 0
    /\ proc = [p \in Procs |-> IdleProc]
    /\ lastProbeSend = {}
    /\ openCallViolation = FALSE
    /\ expiredCommitViolation = FALSE
    /\ staleEpochViolation = FALSE
    /\ authTripViolation = FALSE
    /\ policyDeniedMutated = FALSE

(***************************************************************************)
(* 1. Admit a Closed request (captures start_epoch; no network send yet)   *)
(***************************************************************************)
EnterClosed(p) ==
    /\ proc[p].status = "idle"
    /\ mode = "closed"
    /\ LET ts == SampleNow IN
       /\ openCallViolation' = (openCallViolation \/ (mode = "open" /\ ts < openUntil))
       /\ proc' = [proc EXCEPT ![p] = [
            status |-> "admitted_closed",
            startEpoch |-> probeEpoch,
            admittedMode |-> mode,
            admittedAt |-> ts,
            admittedOpenUntil |-> openUntil,
            operationDeadline |-> 0,
            sends |-> 0
          ]]
    /\ UNCHANGED <<
        now, breakerRow, expiredCommitViolation, staleEpochViolation,
        authTripViolation, policyDeniedMutated, lastProbeSend
       >>

(***************************************************************************)
(* 2. Network send for an admitted Closed request (rechecks live fence)    *)
(***************************************************************************)
SendClosed(p) ==
    /\ proc[p].status = "admitted_closed"
    /\ LET ts == SampleNow
           admittedDuringOpen ==
               (proc[p].admittedMode = "open" /\ proc[p].admittedAt < proc[p].admittedOpenUntil)
           sendOk == (mode = "closed" /\ proc[p].startEpoch = probeEpoch)
       IN
       IF ~sendOk
       THEN /\ proc' = [proc EXCEPT ![p] = IdleProc]
            /\ UNCHANGED <<
                now, breakerRow, openCallViolation, expiredCommitViolation,
                staleEpochViolation, authTripViolation, policyDeniedMutated, lastProbeSend
               >>
       ELSE /\ openCallViolation' =
                (openCallViolation
                 \/ admittedDuringOpen
                 \/ (mode = "open" /\ ts < openUntil))
            /\ proc' = [proc EXCEPT ![p].status = "sent_closed"]
            /\ UNCHANGED <<
                now, breakerRow, expiredCommitViolation,
                staleEpochViolation, authTripViolation, policyDeniedMutated, lastProbeSend
               >>

(***************************************************************************)
(* 3. Complete a Closed request (policy_denied leaves entire row unchanged)*)
(***************************************************************************)
CompleteClosed(p, out) ==
    /\ proc[p].status = "sent_closed"
    /\ LET ts == SampleNow
           fenceOk == (mode = "closed" /\ proc[p].startEpoch = probeEpoch)
       IN
       /\ proc' = [proc EXCEPT ![p] = IdleProc]
       /\ IF ~fenceOk \/ out = "policy_denied"
          THEN UNCHANGED <<
                now, breakerRow, openCallViolation, expiredCommitViolation,
                staleEpochViolation, authTripViolation, lastProbeSend
               >>
          ELSE /\ updatedAt' = ts
               /\ CASE out = "success" ->
                    /\ mode' = "closed"
                    /\ consecutiveFails' = 0
                    /\ openUntil' = 0
                    /\ tripOrigin' = "none"
                    /\ lastErrorKind' = lastErrorKind
                    /\ probeEpoch' = probeEpoch
                    /\ authTripViolation' = authTripViolation
                  [] out = "auth" ->
                    /\ probeEpoch < MaxEpoch
                    /\ mode' = "open"
                    /\ consecutiveFails' = IncFails(consecutiveFails)
                    /\ openUntil' = ts + Cooldown
                    /\ tripOrigin' = "auth"
                    /\ lastErrorKind' = "auth"
                    /\ probeEpoch' = NextEpoch
                    /\ authTripViolation' = (authTripViolation \/ mode' # "open" \/ tripOrigin' # "auth")
                  [] out \in {"transport", "transient_http"} ->
                    LET nextF == IncFails(consecutiveFails) IN
                    IF nextF >= FailureThreshold
                    THEN /\ probeEpoch < MaxEpoch
                         /\ mode' = "open"
                         /\ consecutiveFails' = nextF
                         /\ openUntil' = ts + Cooldown
                         /\ tripOrigin' = "transport"
                         /\ lastErrorKind' = out
                         /\ probeEpoch' = NextEpoch
                         /\ authTripViolation' = authTripViolation
                    ELSE /\ mode' = "closed"
                         /\ consecutiveFails' = nextF
                         /\ openUntil' = openUntil
                         /\ tripOrigin' = tripOrigin
                         /\ lastErrorKind' = out
                         /\ probeEpoch' = probeEpoch
                         /\ authTripViolation' = authTripViolation
                  [] out \in {"unsupported", "http_shape", "parse"} ->
                    /\ mode' = "closed"
                    /\ consecutiveFails' = consecutiveFails
                    /\ openUntil' = openUntil
                    /\ tripOrigin' = tripOrigin
                    /\ lastErrorKind' = out
                    /\ probeEpoch' = probeEpoch
                    /\ authTripViolation' = authTripViolation
               /\ staleEpochViolation' = (staleEpochViolation \/ proc[p].startEpoch # probeEpoch)
               /\ UNCHANGED <<
                    now, probeOwner, probeLeaseUntil,
                    openCallViolation, expiredCommitViolation, lastProbeSend
                  >>

       /\ policyDeniedMutated' =
            (policyDeniedMutated
             \/ (fenceOk /\ out = "policy_denied" /\ breakerRow' # breakerRow))

(***************************************************************************)
(* 4. Claim a half-open probe lease from Open or expired HalfOpen          *)
(***************************************************************************)
ClaimHalfOpen(p, budget) ==
    /\ proc[p].status = "idle"
    /\ probeEpoch + 2 <= MaxEpoch
    /\ LET ts == SampleNow
           canClaim ==
               \/ (mode = "open" /\ openUntil <= ts)
               \/ (mode = "half_open" /\ probeLeaseUntil < ts)
       IN
       /\ canClaim
       /\ openCallViolation' = (openCallViolation \/ (mode = "open" /\ ts < openUntil))
       /\ mode' = "half_open"
       /\ probeOwner' = p
       /\ probeLeaseUntil' = ts + LeaseDuration
       /\ probeEpoch' = NextEpoch
       /\ updatedAt' = ts
       /\ proc' = [proc EXCEPT ![p] = [
            status |-> "claimed_half_open",
            startEpoch |-> NextEpoch,
            admittedMode |-> "half_open",
            admittedAt |-> ts,
            admittedOpenUntil |-> openUntil,
            operationDeadline |-> ts + budget,
            sends |-> 0
          ]]
       /\ UNCHANGED <<
            now, consecutiveFails, openUntil, tripOrigin, lastErrorKind,
            expiredCommitViolation, staleEpochViolation, authTripViolation,
            policyDeniedMutated, lastProbeSend
          >>

(***************************************************************************)
(* 5. Serial probe network send (rechecks owner, epoch, and expiry fence)  *)
(***************************************************************************)
SendHalfOpen(p) ==
    /\ proc[p].status = "claimed_half_open"
    /\ proc[p].sends < MaxSends
    /\ LET ts == SampleNow
           sendOk ==
               /\ mode = "half_open"
               /\ (FaultSkipProbeOwnerFence
                   \/ (probeOwner = p /\ probeEpoch = proc[p].startEpoch))
               /\ (FaultSkipLeaseExpiryCheck \/ ts <= probeLeaseUntil)
               /\ ts <= proc[p].operationDeadline
       IN
       IF ~sendOk
       THEN /\ proc' = [proc EXCEPT ![p] = IdleProc]
            /\ UNCHANGED <<openCallViolation, lastProbeSend>>
       ELSE /\ proc' = [proc EXCEPT ![p].status = "sent_half_open", ![p].sends = @ + 1]
            /\ openCallViolation' = (openCallViolation \/ (mode = "open" /\ ts < openUntil))
            /\ lastProbeSend' = {[
                 sender |-> p,
                 rowMode |-> mode,
                 rowOwner |-> probeOwner,
                 rowEpoch |-> probeEpoch,
                 startFence |-> proc[p].startEpoch,
                 sampledTime |-> ts,
                 operationDeadline |-> proc[p].operationDeadline,
                 leaseDeadline |-> probeLeaseUntil
               ]}
    /\ UNCHANGED <<
        now, breakerRow, expiredCommitViolation, staleEpochViolation,
        authTripViolation, policyDeniedMutated
       >>

ContinueHalfOpen(p) ==
    /\ proc[p].status = "sent_half_open"
    /\ proc[p].sends < MaxSends
    \* The prior request returned a chunk or a response requiring fallback.
    /\ proc' = [proc EXCEPT ![p].status = "claimed_half_open"]
    /\ UNCHANGED <<
        now, breakerRow, lastProbeSend, openCallViolation, expiredCommitViolation,
        staleEpochViolation, authTripViolation, policyDeniedMutated
       >>

(***************************************************************************)
(* 6. Complete a half-open probe (may resume after expiry or takeover)     *)
(***************************************************************************)
CompleteHalfOpen(p, out) ==
    /\ proc[p].status = "sent_half_open"
    /\ LET ts == SampleNow
           ownerAndEpochOk ==
               /\ mode = "half_open"
               /\ probeOwner = p
               /\ probeEpoch = proc[p].startEpoch
           notExpired == ts <= probeLeaseUntil
           fenceOk ==
               ownerAndEpochOk
               /\ (FaultSkipLeaseExpiryCheck \/ notExpired)
       IN
       /\ proc' = [proc EXCEPT ![p] = IdleProc]
       /\ IF ~fenceOk
          THEN UNCHANGED <<
                now, breakerRow, openCallViolation, expiredCommitViolation,
                staleEpochViolation, authTripViolation, policyDeniedMutated, lastProbeSend
               >>
          ELSE /\ probeEpoch < MaxEpoch
               /\ updatedAt' = ts
               /\ probeOwner' = NoOwner
               /\ probeLeaseUntil' = 0
               /\ probeEpoch' = NextEpoch
               /\ expiredCommitViolation' = (expiredCommitViolation \/ ~notExpired)
               /\ staleEpochViolation' = (staleEpochViolation \/ ~ownerAndEpochOk)
               /\ CASE out \in {"success", "unsupported", "http_shape", "parse"} ->
                    /\ mode' = "closed"
                    /\ consecutiveFails' = 0
                    /\ openUntil' = 0
                    /\ tripOrigin' = "none"
                    /\ lastErrorKind' = IF out = "success" THEN lastErrorKind ELSE out
                    /\ authTripViolation' = authTripViolation
                  [] out = "auth" ->
                    /\ mode' = "open"
                    /\ consecutiveFails' = IncFails(consecutiveFails)
                    /\ openUntil' = ts + Cooldown
                    /\ tripOrigin' = "auth"
                    /\ lastErrorKind' = "auth"
                    /\ authTripViolation' = (authTripViolation \/ mode' # "open" \/ tripOrigin' # "auth")
                  [] out \in {"transport", "transient_http"} ->
                    /\ mode' = "open"
                    /\ consecutiveFails' = IncFails(consecutiveFails)
                    /\ openUntil' = ts + Cooldown
                    /\ tripOrigin' = "transport"
                    /\ lastErrorKind' = out
                    /\ authTripViolation' = authTripViolation
                  [] out = "policy_denied" ->
                    /\ mode' = "open"
                    /\ consecutiveFails' = consecutiveFails
                    /\ openUntil' = ts + Cooldown
                    /\ tripOrigin' = tripOrigin
                    /\ lastErrorKind' = "policy_denied"
                    /\ authTripViolation' = authTripViolation
               /\ UNCHANGED <<now, openCallViolation, policyDeniedMutated, lastProbeSend>>

(***************************************************************************)
(* 7. Monotonic clock tick and horizon idle                                *)
(***************************************************************************)
ClockTick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<
        breakerRow, proc, openCallViolation, expiredCommitViolation,
        staleEpochViolation, authTripViolation, policyDeniedMutated, lastProbeSend
       >>

Idle ==
    /\ (now = MaxTime \/ probeEpoch + 2 > MaxEpoch)
    /\ \A p \in Procs : proc[p].status = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E p \in Procs : EnterClosed(p)
    \/ \E p \in Procs : SendClosed(p)
    \/ \E p \in Procs, out \in Outcomes : CompleteClosed(p, out)
    \/ \E p \in Procs, budget \in OperationBudgets : ClaimHalfOpen(p, budget)
    \/ \E p \in Procs : SendHalfOpen(p)
    \/ \E p \in Procs : ContinueHalfOpen(p)
    \/ \E p \in Procs, out \in Outcomes : CompleteHalfOpen(p, out)
    \/ ClockTick
    \/ Idle

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Invariants                                                              *)
(***************************************************************************)
NoCallWhileOpen ==
    ~openCallViolation

SingleActiveLeaseOwner ==
    /\ (mode = "half_open") => (probeOwner \in Procs)
    /\ (mode # "half_open") => (probeOwner = NoOwner)
    /\ \A p \in Procs :
        (mode = "half_open"
         /\ proc[p].status \in {"claimed_half_open", "sent_half_open"}
         /\ proc[p].startEpoch = probeEpoch)
            => p = probeOwner

ProbeSendHasCurrentOwner ==
    \A send \in lastProbeSend :
        /\ send.rowMode = "half_open"
        /\ send.rowOwner = send.sender
        /\ send.rowEpoch = send.startFence

ProbeSendWithinOperationDeadline ==
    \A send \in lastProbeSend : send.sampledTime <= send.operationDeadline

ProbeSendWithinLeaseDeadline ==
    \A send \in lastProbeSend : send.sampledTime <= send.leaseDeadline

ExpiredOwnerNeverCommits ==
    ~expiredCommitViolation

StaleEpochNeverMutatesState ==
    ~staleEpochViolation

AuthTripsImmediately ==
    ~authTripViolation

PolicyDeniedPreservesRow ==
    ~policyDeniedMutated

====
