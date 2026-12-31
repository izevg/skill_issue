---- MODULE LexicalVersionInvariance ----
EXTENDS Integers, TLC

(***************************************************************************)
(* Models Phase 2 analyzer/glossary version bumps, retrieval arm toggles,  *)
(* bounded concept_signal accumulation, and isolated topic-drift checks:   *)
(*  - Changing analyzerVer or glossaryVer preserves delivery_identity and  *)
(*    keeps delivered session bindings delivered.                          *)
(*  - Toggling retrieval arms leaves surface topic-drift reset invariant.  *)
(*  - Deduplicated additive concept_signal stays within [0..7500].         *)
(***************************************************************************)

CONSTANTS MaxVer, FaultDelivery, FaultDrift

ASSUME MaxVer >= 2
ASSUME FaultDelivery \in BOOLEAN /\ FaultDrift \in BOOLEAN

VARIABLES
    textDigest,
    resourceDigest,
    analyzerVer,
    glossaryVer,
    catalogRev,
    deliveredFp,
    delivered,
    armLiterals,
    armMorph,
    armConcepts,
    surfaceDriftBps,
    driftReset,
    conceptSignal

vars == <<
    textDigest, resourceDigest, analyzerVer, glossaryVer, catalogRev,
    deliveredFp, delivered, armLiterals, armMorph, armConcepts,
    surfaceDriftBps, driftReset, conceptSignal
>>

DeliveryFp(t, r) == t * 100 + r
Min(a, b) == IF a <= b THEN a ELSE b

Init ==
    /\ textDigest = 1
    /\ resourceDigest = 1
    /\ analyzerVer = 1
    /\ glossaryVer = 1
    /\ catalogRev = 1
    /\ deliveredFp = DeliveryFp(1, 1)
    /\ delivered = TRUE
    /\ armLiterals = TRUE
    /\ armMorph = FALSE
    /\ armConcepts = TRUE
    /\ surfaceDriftBps = 5000
    /\ driftReset = FALSE
    /\ conceptSignal = 0

BumpAnalyzerVersion ==
    /\ analyzerVer < MaxVer
    /\ catalogRev < MaxVer + 4
    /\ analyzerVer' = analyzerVer + 1
    /\ catalogRev' = catalogRev + 1
    /\ delivered' = (IF FaultDelivery THEN FALSE ELSE delivered)
    /\ UNCHANGED <<textDigest, resourceDigest, glossaryVer, deliveredFp,
                   armLiterals, armMorph, armConcepts, surfaceDriftBps, driftReset, conceptSignal>>

BumpGlossaryVersion ==
    /\ glossaryVer < MaxVer
    /\ catalogRev < MaxVer + 4
    /\ glossaryVer' = glossaryVer + 1
    /\ catalogRev' = catalogRev + 1
    /\ delivered' = (IF FaultDelivery THEN FALSE ELSE delivered)
    /\ UNCHANGED <<textDigest, resourceDigest, analyzerVer, deliveredFp,
                   armLiterals, armMorph, armConcepts, surfaceDriftBps, driftReset, conceptSignal>>

EditSkillContent ==
    /\ textDigest < MaxVer
    /\ catalogRev < MaxVer + 4
    /\ textDigest' = textDigest + 1
    /\ catalogRev' = catalogRev + 1
    /\ delivered' = FALSE
    /\ UNCHANGED <<resourceDigest, analyzerVer, glossaryVer, deliveredFp,
                   armLiterals, armMorph, armConcepts, surfaceDriftBps, driftReset, conceptSignal>>

ToggleRetrievalArms ==
    /\ \E l \in BOOLEAN, m \in BOOLEAN, c \in BOOLEAN :
        /\ armLiterals' = l
        /\ armMorph' = m
        /\ armConcepts' = c
        /\ driftReset' = (IF FaultDrift /\ m THEN TRUE ELSE (surfaceDriftBps >= 7000))
    /\ UNCHANGED <<textDigest, resourceDigest, analyzerVer, glossaryVer, catalogRev,
                   deliveredFp, delivered, surfaceDriftBps, conceptSignal>>

EvaluateSurfaceDrift ==
    /\ \E d \in {0, 5000, 6999, 7000, 10000} :
        /\ surfaceDriftBps' = d
        /\ driftReset' = (IF FaultDrift /\ armMorph THEN TRUE ELSE (d >= 7000))
    /\ UNCHANGED <<textDigest, resourceDigest, analyzerVer, glossaryVer, catalogRev,
                   deliveredFp, delivered, armLiterals, armMorph, armConcepts, conceptSignal>>

AccumulateConceptSignal ==
    /\ \E w \in {0, 1800, 2200, 2500} :
        conceptSignal' = Min(7500, conceptSignal + w)
    /\ UNCHANGED <<textDigest, resourceDigest, analyzerVer, glossaryVer, catalogRev,
                   deliveredFp, delivered, armLiterals, armMorph, armConcepts,
                   surfaceDriftBps, driftReset>>

Next ==
    \/ BumpAnalyzerVersion
    \/ BumpGlossaryVersion
    \/ EditSkillContent
    \/ ToggleRetrievalArms
    \/ EvaluateSurfaceDrift
    \/ AccumulateConceptSignal

TypeOK ==
    /\ textDigest \in 1..MaxVer
    /\ resourceDigest \in 1..MaxVer
    /\ analyzerVer \in 1..MaxVer
    /\ glossaryVer \in 1..MaxVer
    /\ catalogRev \in 1..(MaxVer + 4)
    /\ delivered \in BOOLEAN
    /\ armLiterals \in BOOLEAN
    /\ armMorph \in BOOLEAN
    /\ armConcepts \in BOOLEAN
    /\ surfaceDriftBps \in {0, 5000, 6999, 7000, 10000}
    /\ driftReset \in BOOLEAN
    /\ conceptSignal \in 0..7500

DeliveryIdentityInvariantOnAnalyzerBump ==
    (deliveredFp = DeliveryFp(textDigest, resourceDigest)) => delivered

TopicDriftInvariantToRetrievalArms ==
    driftReset = (surfaceDriftBps >= 7000)

ConceptSignalNeverExceedsCap ==
    conceptSignal >= 0 /\ conceptSignal <= 7500

Spec == Init /\ [][Next]_vars

====
