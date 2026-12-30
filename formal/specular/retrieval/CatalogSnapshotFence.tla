---- MODULE CatalogSnapshotFence ----
EXTENDS Integers, TLC

(***************************************************************************)
(* Eligibility fixes the revision for the entire request. Small online     *)
(* catalogs skip lexical scoring. Every successful path hydrates its keys  *)
(* in a separate read transaction. Publications can occur between reads.  *)
(* Each fault disables one fence while retaining the other.                *)
(***************************************************************************)

CONSTANTS MaxRev, FaultLexical, FaultHydrate

ASSUME MaxRev >= 3
ASSUME FaultLexical \in BOOLEAN /\ FaultHydrate \in BOOLEAN

VARIABLES catalogRev, phase, needsLexical, eligibleRev, lexicalRev, hydrateRev

reader == <<phase, needsLexical, eligibleRev, lexicalRev, hydrateRev>>
vars == <<catalogRev, phase, needsLexical, eligibleRev, lexicalRev, hydrateRev>>

Idle ==
    /\ phase = "idle"
    /\ needsLexical = FALSE
    /\ eligibleRev = 0
    /\ lexicalRev = 0
    /\ hydrateRev = 0

Init == catalogRev = 1 /\ Idle

PublishCatalog ==
    /\ catalogRev < MaxRev
    /\ catalogRev' = catalogRev + 1
    /\ UNCHANGED reader

ReadEligible ==
    /\ phase = "idle"
    /\ phase' = "read_eligible"
    /\ needsLexical' \in BOOLEAN
    /\ eligibleRev' = catalogRev
    /\ UNCHANGED <<catalogRev, lexicalRev, hydrateRev>>

ReadLexicalFenced ==
    /\ phase = "read_eligible" /\ needsLexical
    /\ IF catalogRev = eligibleRev \/ FaultLexical THEN
         /\ phase' = "read_lexical"
         /\ lexicalRev' = catalogRev
       ELSE
         /\ phase' = "aborted"
         /\ lexicalRev' = 0
    /\ UNCHANGED <<catalogRev, needsLexical, eligibleRev, hydrateRev>>

ReadHydrateFenced ==
    /\ (phase = "read_lexical" \/ (phase = "read_eligible" /\ ~needsLexical))
    /\ IF catalogRev = eligibleRev \/ FaultHydrate THEN
         /\ phase' = "served"
         /\ hydrateRev' = catalogRev
       ELSE
         /\ phase' = "aborted"
         /\ hydrateRev' = 0
    /\ UNCHANGED <<catalogRev, needsLexical, eligibleRev, lexicalRev>>

ResetReader ==
    /\ phase \in {"served", "aborted"}
    /\ phase' = "idle"
    /\ needsLexical' = FALSE
    /\ eligibleRev' = 0
    /\ lexicalRev' = 0
    /\ hydrateRev' = 0
    /\ UNCHANGED catalogRev

Next ==
    \/ PublishCatalog
    \/ ReadEligible
    \/ ReadLexicalFenced
    \/ ReadHydrateFenced
    \/ ResetReader

TypeOK ==
    /\ catalogRev \in 1..MaxRev
    /\ phase \in {"idle", "read_eligible", "read_lexical", "served", "aborted"}
    /\ needsLexical \in BOOLEAN
    /\ eligibleRev \in 0..MaxRev
    /\ lexicalRev \in 0..MaxRev
    /\ hydrateRev \in 0..MaxRev

SnapshotConsistent ==
    /\ (phase = "read_lexical" => (needsLexical /\ lexicalRev = eligibleRev /\ eligibleRev > 0))
    /\ (phase = "served" =>
          /\ hydrateRev = eligibleRev /\ eligibleRev > 0
          /\ lexicalRev = (IF needsLexical THEN eligibleRev ELSE 0))
    /\ (phase = "aborted" => hydrateRev = 0)

Spec == Init /\ [][Next]_vars

====
