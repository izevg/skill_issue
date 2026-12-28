---- MODULE GuardedPatch ----
EXTENDS Naturals, FiniteSets, Sequences

(***************************************************************************)
(* Concurrent guarded config / skill replacement model.                    *)
(* Stages each writer plan (pre-image + target/parent identity) BEFORE     *)
(* lock acquisition, verifies pre-image and identity under exclusive       *)
(* sidecar lock AND again at replacement, stores durable backup manifests  *)
(* keyed by operation_id (never overwriting prior recovery records),       *)
(* represents two distinct ordered foreign entries with payloads, models   *)
(* independent readback/validation failure (post_mismatch) with conflict   *)
(* retention and no auto-restore, supports crash mid-tx, and performs      *)
(* guarded rollback derived from durable manifests (even by another writer *)
(* or after crash/restart).                                                *)
(*                                                                         *)
(* Source spec: docs/specs/core/activation-and-formal-invariants.md §5     *)
(***************************************************************************)

CONSTANTS
    Writers,      \* e.g. {"w1", "w2"}
    OwnedValues,  \* e.g. {"v1"}
    MaxOps,       \* >= 3 (e.g. patch, foreign edit, rollback)
    FaultSkipLock \* FALSE in positive model; TRUE in negative control

ASSUME MaxOps >= 3
ASSUME FaultSkipLock \in BOOLEAN

ForeignIds == {"fA", "fB"}
ForeignPayloads == {"p0", "p1"}
OpKinds == {"patch", "rollback", "recovery", "foreign_edit"}
RestoreKinds == {"rollback", "recovery"}
ManifestStatuses == {"absent", "prepared", "verified", "conflict"}
Violations == {"unchecked_pre_image", "unverified_rollback", "conflicted_rollback"}
Phases == {
    "idle",
    "planned",
    "locked",
    "pre_checked",
    "backed_up",
    "replaced",
    "verified",
    "pre_mismatch",
    "post_mismatch",
    "committed",
    "crashed",
    "rolled_back"
}
NoHolder == "none"
TargetId == 1
ParentId == 1
TargetIds == {TargetId, 2}
ParentIds == {ParentId, 2}

ForeignEntry(id, payload) == [id |-> id, payload |-> payload]
ForeignPair(pA, pB) == <<ForeignEntry("fA", pA), ForeignEntry("fB", pB)>>

InitialDoc == [
    id |-> TargetId,
    parentId |-> ParentId,
    owned |-> "none",
    foreign |-> ForeignPair("p0", "p0")
]

VARIABLES
    target,                \* Live document with identity, owned slot, ordered foreign entries
    lockHolder,            \* Writers \cup {"none"}
    inCritical,            \* Writers currently holding/inside the critical section
    nextOpId,              \* Monotonic operation ID allocator in 1..(MaxOps + 1)
    manifests,             \* [1..MaxOps -> durable backup manifest record]
    violations,            \* Ghost set of violated pre-check and plan requirements
    conflictedOps,         \* Ghost set of operation IDs whose verification failed
    wState,                \* [Writers -> writer transaction state]
    foreignClobbered,      \* Ghost: TRUE if patch/rollback altered ordered foreign projection
    wroteOnPreMismatch,    \* Ghost: TRUE if replace ran after mismatch or failed live pre-image check
    replacedWithoutBackup, \* Ghost: TRUE if replace lacked valid synced op-keyed manifest
    rollbackMismatch       \* Ghost: TRUE if verified rollback differed from manifest pre-image

vars == <<
    target, lockHolder, inCritical, nextOpId, manifests, violations, conflictedOps,
    wState, foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch
>>

ForeignEntryType == [id : ForeignIds, payload : ForeignPayloads]
DocRec == [
    id : TargetIds,
    parentId : ParentIds,
    owned : {"none"} \cup OwnedValues,
    foreign : [1..2 -> ForeignEntryType]
]

ManifestRec == [
    valid : BOOLEAN,
    synced : BOOLEAN,
    status : ManifestStatuses,
    conflictImage : DocRec,
    targetId : TargetIds,
    parentId : ParentIds,
    preImage : DocRec,
    postImage : DocRec,
    owner : Writers \cup {NoHolder},
    kind : OpKinds
]

NoManifest == [
    valid |-> FALSE,
    synced |-> FALSE,
    status |-> "absent",
    conflictImage |-> InitialDoc,
    targetId |-> TargetId,
    parentId |-> ParentId,
    preImage |-> InitialDoc,
    postImage |-> InitialDoc,
    owner |-> NoHolder,
    kind |-> "patch"
]

WriterRec == [
    phase : Phases,
    kind : OpKinds,
    plannedPre : DocRec,
    plannedTargetId : TargetIds,
    plannedParentId : ParentIds,
    stagedDoc : DocRec,
    sawMismatch : BOOLEAN,
    opId : 0..MaxOps,
    rollbackOpId : 0..MaxOps
]

IdleWriter == [
    phase |-> "idle",
    kind |-> "patch",
    plannedPre |-> InitialDoc,
    plannedTargetId |-> TargetId,
    plannedParentId |-> ParentId,
    stagedDoc |-> InitialDoc,
    sawMismatch |-> FALSE,
    opId |-> 0,
    rollbackOpId |-> 0
]

TypeOK ==
    /\ target \in DocRec
    /\ lockHolder \in Writers \cup {NoHolder}
    /\ inCritical \subseteq Writers
    /\ nextOpId \in 1..(MaxOps + 1)
    /\ manifests \in [1..MaxOps -> ManifestRec]
    /\ violations \subseteq Violations
    /\ conflictedOps \subseteq 1..MaxOps
    /\ wState \in [Writers -> WriterRec]
    /\ foreignClobbered \in BOOLEAN
    /\ wroteOnPreMismatch \in BOOLEAN
    /\ replacedWithoutBackup \in BOOLEAN
    /\ rollbackMismatch \in BOOLEAN

Init ==
    /\ target = InitialDoc
    /\ lockHolder = NoHolder
    /\ inCritical = {}
    /\ nextOpId = 1
    /\ manifests = [i \in 1..MaxOps |-> NoManifest]
    /\ violations = {}
    /\ conflictedOps = {}
    /\ wState = [w \in Writers |-> IdleWriter]
    /\ foreignClobbered = FALSE
    /\ wroteOnPreMismatch = FALSE
    /\ replacedWithoutBackup = FALSE
    /\ rollbackMismatch = FALSE

(***************************************************************************)
(* 1. Plan BEFORE acquiring the lock (captures expected pre-image + IDs)   *)
(***************************************************************************)
PlanPatch(w, desiredOwned) ==
    /\ wState[w].phase \in {"idle", "committed"}
    /\ target.owned # desiredOwned
    /\ LET staged == [target EXCEPT !.owned = desiredOwned] IN
       wState' = [wState EXCEPT ![w] = [
            phase |-> "planned",
            kind |-> "patch",
            plannedPre |-> target,
            plannedTargetId |-> target.id,
            plannedParentId |-> target.parentId,
            stagedDoc |-> staged,
            sawMismatch |-> FALSE,
            opId |-> 0,
            rollbackOpId |-> 0
          ]]
    /\ UNCHANGED <<
        target, lockHolder, inCritical, nextOpId, manifests, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

PlanForeignEdit(w) ==
    /\ wState[w].phase \in {"idle", "committed"}
    /\ target.foreign[1].payload = "p0"
    /\ LET newForeign == ForeignPair("p1", target.foreign[2].payload)
           staged == [target EXCEPT !.foreign = newForeign]
       IN
       wState' = [wState EXCEPT ![w] = [
            phase |-> "planned",
            kind |-> "foreign_edit",
            plannedPre |-> target,
            plannedTargetId |-> target.id,
            plannedParentId |-> target.parentId,
            stagedDoc |-> staged,
            sawMismatch |-> FALSE,
            opId |-> 0,
            rollbackOpId |-> 0
          ]]
    /\ UNCHANGED <<
        target, lockHolder, inCritical, nextOpId, manifests, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

RestorePlan(mId, kind, baseline) == [
    phase |-> "planned",
    kind |-> kind,
    plannedPre |-> baseline,
    plannedTargetId |-> baseline.id,
    plannedParentId |-> baseline.parentId,
    stagedDoc |-> manifests[mId].preImage,
    sawMismatch |-> FALSE,
    opId |-> 0,
    rollbackOpId |-> mId
]

RestoreSource(w, mId) ==
    /\ wState[w].phase \in {"idle", "committed", "crashed"}
    /\ manifests[mId].valid
    /\ manifests[mId].synced
    /\ manifests[mId].kind = "patch"

PlanRollback(w, mId) ==
    /\ RestoreSource(w, mId)
    /\ manifests[mId].status = "verified"
    /\ wState' = [wState EXCEPT ![w] = RestorePlan(mId, "rollback", manifests[mId].postImage)]
    /\ violations' = violations
        \cup (IF manifests[mId].status = "verified" THEN {} ELSE {"unverified_rollback"})
        \cup (IF mId \in conflictedOps THEN {"conflicted_rollback"} ELSE {})
    /\ UNCHANGED <<
        target, lockHolder, inCritical, nextOpId, manifests,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

ConfirmFreshBaseline(w, mId, approved) ==
    /\ RestoreSource(w, mId)
    /\ manifests[mId].status = "conflict"
    /\ approved = target
    /\ approved.id = manifests[mId].targetId
    /\ approved.parentId = manifests[mId].parentId
    /\ approved.foreign = manifests[mId].preImage.foreign
    /\ wState' = [wState EXCEPT ![w] = RestorePlan(mId, "recovery", approved)]
    /\ UNCHANGED <<
        target, lockHolder, inCritical, nextOpId, manifests, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

\* A cooperating entry replacement acquires and releases the sidecar in
\* one step. It changes one identity and preserves all document bytes.
SubstituteEntry(entry) ==
    /\ lockHolder = NoHolder
    /\ inCritical = {}
    /\ nextOpId = 1
    /\ \E w \in Writers : wState[w].phase = "planned"
    /\ target.id = TargetId
    /\ target.parentId = ParentId
    /\ target' = IF entry = "target" THEN [target EXCEPT !.id = 2]
                 ELSE [target EXCEPT !.parentId = 2]
    /\ UNCHANGED <<
        lockHolder, inCritical, nextOpId, manifests, violations, wState,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

(***************************************************************************)
(* 2. Acquire exclusive sidecar lock (skipped when FaultSkipLock = TRUE)   *)
(***************************************************************************)
AcquireLock(w) ==
    /\ wState[w].phase = "planned"
    /\ (FaultSkipLock \/ lockHolder = NoHolder)
    /\ lockHolder' = w
    /\ inCritical' = inCritical \cup {w}
    /\ wState' = [wState EXCEPT ![w].phase = "locked"]
    /\ UNCHANGED <<
        target, nextOpId, manifests, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

(***************************************************************************)
(* 3. Verify live pre-image AND target/parent identity under lock          *)
(***************************************************************************)
DocumentBytes(doc) == <<doc.owned, doc.foreign>>

PlannedEntryMatches(w) ==
    /\ DocumentBytes(target) = DocumentBytes(wState[w].plannedPre)
    /\ target.id = wState[w].plannedTargetId
    /\ target.parentId = wState[w].plannedParentId

CheckPreImage(w) ==
    /\ wState[w].phase = "locked"
    /\ lockHolder = w
    /\ IF PlannedEntryMatches(w)
       THEN /\ wState' = [wState EXCEPT ![w].phase = "pre_checked"]
            /\ violations' = violations \cup
                 (IF target = wState[w].plannedPre /\ w \in inCritical
                  THEN {} ELSE {"unchecked_pre_image"})
       ELSE /\ wState' = [wState EXCEPT
                ![w].phase = "pre_mismatch",
                ![w].sawMismatch = TRUE]
            /\ UNCHANGED violations
    /\ UNCHANGED <<
        target, lockHolder, inCritical, nextOpId, manifests,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

(***************************************************************************)
(* 4. Write and fsync durable manifest keyed by unique operation_id        *)
(***************************************************************************)
WriteBackup(w) ==
    /\ wState[w].phase = "pre_checked"
    /\ nextOpId <= MaxOps
    /\ ~manifests[nextOpId].valid
    /\ manifests' = [manifests EXCEPT ![nextOpId] = [
        valid |-> TRUE,
        synced |-> TRUE,
        status |-> "prepared",
        conflictImage |-> InitialDoc,
        targetId |-> target.id,
        parentId |-> target.parentId,
        preImage |-> target,
        postImage |-> wState[w].stagedDoc,
        owner |-> w,
        kind |-> wState[w].kind
       ]]
    /\ wState' = [wState EXCEPT
        ![w].phase = "backed_up",
        ![w].opId = nextOpId]
    /\ nextOpId' = nextOpId + 1
    /\ UNCHANGED <<
        target, lockHolder, inCritical, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

(***************************************************************************)
(* 5. Recheck lock, pre-image, identity, and manifest; atomic replace      *)
(***************************************************************************)
AtomicReplace(w) ==
    /\ wState[w].phase = "backed_up"
    /\ lockHolder = w
    /\ LET oid == wState[w].opId
           m == manifests[oid]
           preOk ==
               /\ PlannedEntryMatches(w)
               /\ ~wState[w].sawMismatch
           backupOk ==
               /\ oid \in 1..MaxOps
               /\ m.valid
               /\ m.synced
               /\ m.status = "prepared"
               /\ m.owner = w
               /\ m.targetId = target.id
               /\ m.parentId = target.parentId
               /\ m.preImage = wState[w].plannedPre
               /\ m.postImage = wState[w].stagedDoc
           newDoc == wState[w].stagedDoc
           foreignChanged ==
               /\ wState[w].kind \in ({"patch"} \cup RestoreKinds)
               /\ newDoc.foreign # target.foreign
       IN
       IF ~preOk /\ ~FaultSkipLock
       THEN /\ wState' = [wState EXCEPT
                ![w].phase = "pre_mismatch",
                ![w].sawMismatch = TRUE]
            /\ UNCHANGED <<
                target, lockHolder, inCritical, nextOpId, manifests, violations,
                foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
               >>
       ELSE /\ target' = newDoc
            /\ wState' = [wState EXCEPT ![w].phase = "replaced"]
            /\ wroteOnPreMismatch' =
                 (wroteOnPreMismatch \/ target # wState[w].plannedPre \/ wState[w].sawMismatch)
            /\ violations' = violations \cup
                 (IF lockHolder = w /\ w \in inCritical THEN {} ELSE {"unchecked_pre_image"})
            /\ replacedWithoutBackup' = (replacedWithoutBackup \/ ~backupOk)
            /\ foreignClobbered' = (foreignClobbered \/ foreignChanged)
            /\ UNCHANGED <<lockHolder, inCritical, nextOpId, manifests, rollbackMismatch, conflictedOps>>

(***************************************************************************)
(* 6. Independent readback/validation check (post_mismatch reachable)      *)
(***************************************************************************)
VerifyPostImage(w, readbackOk) ==
    /\ wState[w].phase = "replaced"
    /\ lockHolder = w
    /\ LET oid == wState[w].opId IN
       IF readbackOk /\ target = manifests[oid].postImage
       THEN /\ wState' = [wState EXCEPT ![w].phase = "verified"]
            /\ manifests' = [manifests EXCEPT ![oid].status = "verified"]
            /\ UNCHANGED conflictedOps
            /\ rollbackMismatch' =
                (rollbackMismatch
                 \/ (wState[w].kind \in RestoreKinds
                     /\ target # manifests[wState[w].rollbackOpId].preImage))
       ELSE /\ wState' = [wState EXCEPT ![w].phase = "post_mismatch"]
            /\ manifests' = [manifests EXCEPT
                 ![oid].status = "conflict",
                 ![oid].conflictImage = target]
            /\ conflictedOps' = conflictedOps \cup {oid}
            /\ UNCHANGED rollbackMismatch
    /\ UNCHANGED <<
        target, lockHolder, inCritical, nextOpId, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup
       >>

\* Restart verification reads the live entry under a newly acquired guard.
\* This atomic read-and-record step has no dependency on the first writer.
VerifyRecoveredPostImage(mId) ==
    /\ lockHolder = NoHolder
    /\ inCritical = {}
    /\ manifests[mId].valid
    /\ manifests[mId].synced
    /\ manifests[mId].kind = "patch"
    /\ manifests[mId].status = "prepared"
    /\ target = manifests[mId].postImage
    /\ manifests' = [manifests EXCEPT ![mId].status = "verified"]
    /\ UNCHANGED <<
        target, lockHolder, inCritical, nextOpId, violations, wState,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

(***************************************************************************)
(* 7. Release lock after verified commit or abort                          *)
(***************************************************************************)
ReleaseCommitted(w) ==
    /\ wState[w].phase = "verified"
    /\ lockHolder' = IF lockHolder = w THEN NoHolder ELSE lockHolder
    /\ inCritical' = inCritical \ {w}
    /\ wState' = [wState EXCEPT
        ![w].phase = IF wState[w].kind \in RestoreKinds THEN "rolled_back" ELSE "committed"]
    /\ UNCHANGED <<
        target, nextOpId, manifests, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

ReleaseAborted(w) ==
    /\ wState[w].phase \in {"pre_mismatch", "post_mismatch"}
    /\ lockHolder' = IF lockHolder = w THEN NoHolder ELSE lockHolder
    /\ inCritical' = inCritical \ {w}
    /\ wState' = [wState EXCEPT ![w].phase = "idle"]
    /\ UNCHANGED <<
        target, nextOpId, manifests, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

(***************************************************************************)
(* 8. Crash mid-transaction (releases sidecar lock; manifests persist)     *)
(***************************************************************************)
CrashMidTx(w) ==
    /\ wState[w].phase \in {"locked", "pre_checked", "backed_up", "replaced"}
    /\ lockHolder' = IF lockHolder = w THEN NoHolder ELSE lockHolder
    /\ inCritical' = inCritical \ {w}
    /\ wState' = [wState EXCEPT ![w].phase = "crashed"]
    /\ UNCHANGED <<
        target, nextOpId, manifests, violations,
        foreignClobbered, wroteOnPreMismatch, replacedWithoutBackup, rollbackMismatch, conflictedOps
       >>

Idle ==
    /\ \A w \in Writers : wState[w].phase \in {"idle", "committed", "rolled_back", "crashed"}
    /\ inCritical = {}
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Writers, val \in OwnedValues : PlanPatch(w, val)
    \/ \E w \in Writers : PlanForeignEdit(w)
    \/ \E w \in Writers, mId \in 1..MaxOps : PlanRollback(w, mId)
    \/ \E w \in Writers, mId \in 1..MaxOps :
        \E approved \in {target, manifests[mId].preImage, manifests[mId].postImage} :
            ConfirmFreshBaseline(w, mId, approved)
    \/ \E entry \in {"target", "parent"} : SubstituteEntry(entry)
    \/ \E mId \in 1..MaxOps : VerifyRecoveredPostImage(mId)
    \/ \E w \in Writers : AcquireLock(w)
    \/ \E w \in Writers : CheckPreImage(w)
    \/ \E w \in Writers : WriteBackup(w)
    \/ \E w \in Writers : AtomicReplace(w)
    \/ \E w \in Writers, ok \in BOOLEAN : VerifyPostImage(w, ok)
    \/ \E w \in Writers : ReleaseCommitted(w)
    \/ \E w \in Writers : ReleaseAborted(w)
    \/ \E w \in Writers : CrashMidTx(w)
    \/ Idle

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Invariants                                                              *)
(***************************************************************************)
MutualExclusionUnderLock ==
    Cardinality(inCritical) <= 1

ForeignEntriesPreserved ==
    ~foreignClobbered

NoWriteOnPreImageMismatch ==
    ~wroteOnPreMismatch

BackupExistsBeforeReplace ==
    ~replacedWithoutBackup

RollbackRestoresPreImage ==
    ~rollbackMismatch

GuardedActionsRequireLockAndPreImage ==
    "unchecked_pre_image" \notin violations

NoRollbackAfterPostMismatch ==
    /\ "conflicted_rollback" \notin violations
    /\ \A oid \in conflictedOps : manifests[oid].status = "conflict"

RollbackRequiresVerifiedPostImage ==
    "unverified_rollback" \notin violations

====
