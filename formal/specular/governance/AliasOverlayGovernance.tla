---- MODULE AliasOverlayGovernance ----
EXTENDS Integers, TLC

(***************************************************************************)
(* Models Phase 1A local governance:                                       *)
(*  - Alias-only overlay updates preserve delivery_identity and keep       *)
(*    already-delivered session bindings delivered.                        *)
(*  - Stale text_digest or ambiguous/unmapped namespace bindings are       *)
(*    quarantined and excluded from active lexical evidence.               *)
(*  - Advisory facets leave Stage 1 eligibility and ordering invariant.    *)
(***************************************************************************)

CONSTANTS MaxVer, FaultQuarantine, FaultDelivery

ASSUME MaxVer >= 2
ASSUME FaultQuarantine \in BOOLEAN /\ FaultDelivery \in BOOLEAN

VARIABLES
    textDigest,
    resourceDigest,
    nsRootCount,
    ovlTextDigest,
    ovlAliasVer,
    ovlActive,
    ovlQuarantined,
    catalogRev,
    deliveredFp,
    delivered,
    facetVer,
    stage1Eligible,
    lastOp

vars == <<
    textDigest, resourceDigest, nsRootCount, ovlTextDigest, ovlAliasVer,
    ovlActive, ovlQuarantined, catalogRev, deliveredFp, delivered,
    facetVer, stage1Eligible, lastOp
>>

DeliveryFp(t, r) == t * 100 + r

OverlayValid(ns, expT, liveT) ==
    /\ ns = 1
    /\ expT = liveT

Init ==
    /\ textDigest = 1
    /\ resourceDigest = 1
    /\ nsRootCount = 1
    /\ ovlTextDigest = 1
    /\ ovlAliasVer = 1
    /\ ovlActive = TRUE
    /\ ovlQuarantined = FALSE
    /\ catalogRev = 1
    /\ deliveredFp = DeliveryFp(1, 1)
    /\ delivered = TRUE
    /\ facetVer = 1
    /\ stage1Eligible = TRUE
    /\ lastOp = "init"

EditAliasOnly ==
    /\ ovlAliasVer < MaxVer
    /\ catalogRev < MaxVer + 4
    /\ ovlAliasVer' = ovlAliasVer + 1
    /\ catalogRev' = catalogRev + 1
    /\ ovlActive' = (IF FaultQuarantine THEN TRUE ELSE OverlayValid(nsRootCount, ovlTextDigest, textDigest))
    /\ ovlQuarantined' = ~ovlActive'
    /\ delivered' = (IF FaultDelivery THEN FALSE ELSE delivered)
    /\ lastOp' = "alias_only"
    /\ UNCHANGED <<textDigest, resourceDigest, nsRootCount, ovlTextDigest, deliveredFp, facetVer, stage1Eligible>>

EditSkillText ==
    /\ textDigest < MaxVer
    /\ catalogRev < MaxVer + 4
    /\ textDigest' = textDigest + 1
    /\ catalogRev' = catalogRev + 1
    /\ delivered' = FALSE
    /\ ovlActive' = (IF FaultQuarantine THEN TRUE ELSE OverlayValid(nsRootCount, ovlTextDigest, textDigest'))
    /\ ovlQuarantined' = ~ovlActive'
    /\ lastOp' = "text_edit"
    /\ UNCHANGED <<resourceDigest, nsRootCount, ovlTextDigest, ovlAliasVer, deliveredFp, facetVer, stage1Eligible>>

EditResourceOnly ==
    /\ resourceDigest < MaxVer
    /\ catalogRev < MaxVer + 4
    /\ resourceDigest' = resourceDigest + 1
    /\ catalogRev' = catalogRev + 1
    /\ delivered' = FALSE
    /\ ovlActive' = (IF FaultQuarantine THEN TRUE ELSE OverlayValid(nsRootCount, ovlTextDigest, textDigest))
    /\ ovlQuarantined' = ~ovlActive'
    /\ lastOp' = "resource_edit"
    /\ UNCHANGED <<textDigest, nsRootCount, ovlTextDigest, ovlAliasVer, deliveredFp, facetVer, stage1Eligible>>

ChangeNamespaceCount ==
    /\ \E n \in {0, 1, 2} :
        /\ n # nsRootCount
        /\ nsRootCount' = n
        /\ ovlActive' = (IF FaultQuarantine THEN TRUE ELSE OverlayValid(n, ovlTextDigest, textDigest))
        /\ ovlQuarantined' = ~ovlActive'
    /\ lastOp' = "ns_change"
    /\ UNCHANGED <<textDigest, resourceDigest, ovlTextDigest, ovlAliasVer, catalogRev, deliveredFp, delivered, facetVer, stage1Eligible>>

RebindOverlayToLive ==
    /\ ovlTextDigest # textDigest
    /\ ovlTextDigest' = textDigest
    /\ ovlActive' = OverlayValid(nsRootCount, textDigest, textDigest)
    /\ ovlQuarantined' = ~ovlActive'
    /\ lastOp' = "rebind_overlay"
    /\ UNCHANGED <<textDigest, resourceDigest, nsRootCount, ovlAliasVer, catalogRev, deliveredFp, delivered, facetVer, stage1Eligible>>

UpdateAdvisoryFacets ==
    /\ facetVer < MaxVer
    /\ facetVer' = facetVer + 1
    /\ lastOp' = "facets"
    /\ UNCHANGED <<textDigest, resourceDigest, nsRootCount, ovlTextDigest, ovlAliasVer, ovlActive, ovlQuarantined, catalogRev, deliveredFp, delivered, stage1Eligible>>

Next ==
    \/ EditAliasOnly
    \/ EditSkillText
    \/ EditResourceOnly
    \/ ChangeNamespaceCount
    \/ RebindOverlayToLive
    \/ UpdateAdvisoryFacets

TypeOK ==
    /\ textDigest \in 1..MaxVer
    /\ resourceDigest \in 1..MaxVer
    /\ nsRootCount \in {0, 1, 2}
    /\ ovlTextDigest \in 1..MaxVer
    /\ ovlAliasVer \in 1..MaxVer
    /\ ovlActive \in BOOLEAN
    /\ ovlQuarantined \in BOOLEAN
    /\ catalogRev \in 1..(MaxVer + 4)
    /\ delivered \in BOOLEAN
    /\ facetVer \in 1..MaxVer
    /\ stage1Eligible \in BOOLEAN

StaleOrAmbiguousNeverActive ==
    (~OverlayValid(nsRootCount, ovlTextDigest, textDigest)) => (~ovlActive /\ ovlQuarantined)

DeliveryIdentityPreservedOnAliasOnly ==
    (deliveredFp = DeliveryFp(textDigest, resourceDigest)) => delivered

FacetsNeverAlterEligibility ==
    stage1Eligible = TRUE

Spec == Init /\ [][Next]_vars

====
