import Lean
import SkillIssueFormal

open Lean Elab Command

-- Emit one line per theorem for the repository verifier, regardless of name length.
elab "#audit" decl:ident : command => do
  let name := decl.getId
  unless (← getEnv).contains name do
    throwErrorAt decl "Unknown audit declaration: {name}"
  let dependencies := (← collectAxioms name).toList.map toString
  let report := if dependencies.isEmpty then "does not depend on any axioms"
    else s!"depends on axioms: [{String.intercalate ", " dependencies}]"
  logInfo (s!"'{name}' {report}" : String)

#audit SkillIssueFormal.Activation.THM_ACT_01
#audit SkillIssueFormal.Activation.THM_ACT_02
#audit SkillIssueFormal.Activation.THM_ACT_05
#audit SkillIssueFormal.Activation.THM_ACT_06
#audit SkillIssueFormal.Activation.THM_RANK_01
#audit SkillIssueFormal.Activation.THM_RANK_02
#audit SkillIssueFormal.Activation.THM_RANK_03
#audit SkillIssueFormal.Activation.THM_RANK_03_MODES
#audit SkillIssueFormal.Activation.THM_RANK_05_SCOPE_ISOLATION
#audit SkillIssueFormal.Activation.THM_PHASE2_CONCEPT_SIGNAL_BOUNDED
#audit SkillIssueFormal.Activation.THM_PHASE2_PRECONCEPT_WINNER_NON_EVICTION
#audit SkillIssueFormal.Activation.THM_PHASE2_CUTOFF_ORDER_CONTROL
#audit SkillIssueFormal.Activation.THM_PHASE2_SCOPE_AND_MODE_PRESERVED
#audit SkillIssueFormal.Activation.THM_PHASE2_DELIVERY_IDENTITY_INVARIANT
#audit SkillIssueFormal.Activation.THM_PHASE2_TOPIC_DRIFT_ARM_INVARIANT
#audit SkillIssueFormal.Activation.prereq_visit_order_witness
#audit SkillIssueFormal.Breaker.THM_CB_01
#audit SkillIssueFormal.Breaker.THM_CB_02
#audit SkillIssueFormal.Breaker.THM_CB_03
#audit SkillIssueFormal.Governor.THM_GOV_01
#audit SkillIssueFormal.Governor.THM_GOV_02
#audit SkillIssueFormal.Governor.THM_RG_01
#audit SkillIssueFormal.Governor.THM_RG_02
#audit SkillIssueFormal.Governor.THM_RG_03
#audit SkillIssueFormal.Governor.governor_cache_hit_witness
#audit SkillIssueFormal.Governor.governor_grant_witness
#audit SkillIssueFormal.Governor.governor_ledger_consume
#audit SkillIssueFormal.Governor.governor_ledger_grant
#audit SkillIssueFormal.Governor.governor_ledger_trace
#audit SkillIssueFormal.Governor.read_guard_full_witness
#audit SkillIssueFormal.Governor.read_guard_native_origin_witness
#audit SkillIssueFormal.Governor.read_guard_rejects_readme_alias
#audit SkillIssueFormal.Governor.read_guard_rejects_stale_catalog
#audit SkillIssueFormal.Governor.read_guard_retains_pending_origin
#audit SkillIssueFormal.Governor.terminal_delivery_suppression
#audit SkillIssueFormal.Governance.THM_GOV_OVERLAY_01_DELIVERY_IDENTITY_PRESERVED
#audit SkillIssueFormal.Governance.THM_GOV_OVERLAY_02_QUARANTINE_EXCLUSION
#audit SkillIssueFormal.Governance.THM_GOV_OVERLAY_03_EVIDENCE_PIN_INVALIDATION
#audit SkillIssueFormal.Governance.THM_GOV_FACET_04_STAGE1_INVARIANCE
#audit SkillIssueFormal.Safety.THM_PATCH_01
#audit SkillIssueFormal.Safety.THM_PATCH_02
#audit SkillIssueFormal.Safety.THM_PATCH_03
#audit SkillIssueFormal.Safety.THM_PATCH_04
#audit SkillIssueFormal.Safety.THM_PATCH_05
#audit SkillIssueFormal.Safety.THM_PATH_01
#audit SkillIssueFormal.Safety.THM_PATH_02
#audit SkillIssueFormal.Safety.THM_PATH_03
#audit SkillIssueFormal.Session.THM_SM_01
#audit SkillIssueFormal.Session.THM_SM_02
#audit SkillIssueFormal.Session.THM_SM_03
#audit SkillIssueFormal.Session.THM_SM_04
#audit SkillIssueFormal.Session.THM_SM_05
#audit SkillIssueFormal.Session.THM_SM_06
#audit SkillIssueFormal.Session.THM_SM_07
#audit SkillIssueFormal.Session.THM_SM_08
#audit SkillIssueFormal.Session.THM_SM_09
#audit SkillIssueFormal.Session.THM_SM_10
#audit SkillIssueFormal.Session.THM_SM_11
#audit SkillIssueFormal.Session.THM_SM_12
#audit SkillIssueFormal.Session.gateway_request_replay
#audit SkillIssueFormal.Session.session_reachability_fresh_to_delivered
