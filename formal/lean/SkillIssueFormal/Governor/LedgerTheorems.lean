import SkillIssueFormal.Governor.GovernorTheorems

namespace SkillIssueFormal.Governor

/-- Each successful grant appends one fresh row and preserves ledger well-formedness. -/
theorem governor_ledger_grant {gs next : GovernorState} {req : GrantRequest} {p : Permit}
    (hwf : LedgerWf gs) (hg : tryGrant gs req = .granted next p) :
    next.log = gs.log ++ [p] ∧ (∀ q ∈ gs.log, p.id ≠ q.id) ∧ LedgerWf next := by
  have grant := (THM_GOV_01 gs req 0 0 0 0 0 0).1 next p hg
  obtain ⟨hlog, hid, hpTime, _, _, hclock, _, _, _, _, _, _, htime, _⟩ := grant
  have hids := tryGrant_preserves_unique gs req hwf.ids
  rw [hg] at hids
  refine ⟨hlog, ?_, ⟨hids, ?_, ?_⟩⟩
  · intro q hq heq
    exact (Nat.ne_of_lt (hwf.ids.2 q hq)) (heq.symm.trans hid)
  · rw [hlog, List.pairwise_append]
    refine ⟨hwf.ordered, by simp, ?_⟩
    intro q hq x hx
    obtain rfl := List.mem_singleton.mp hx
    exact Nat.le_trans (hwf.clock q hq) (hpTime ▸ htime)
  · intro q hq
    rw [hlog, List.mem_append, List.mem_singleton] at hq
    rcases hq with hq | rfl
    · exact Nat.le_trans (hwf.clock q hq) (hclock ▸ htime)
    · simp [hpTime, hclock]

@[simp] private theorem markConsumed_id (id : Nat) (p : Permit) :
    (p.markConsumed id).id = p.id := by unfold Permit.markConsumed; split <;> rfl

@[simp] private theorem markConsumed_charge (id : Nat) (p : Permit) :
    (p.markConsumed id).chargedMs = p.chargedMs := by unfold Permit.markConsumed; split <;> rfl

private theorem consume_update {gs next : GovernorState} {id : Nat} {p : Permit}
    (hc : consumePermit gs id = some (next, p)) :
    p ∈ gs.log ∧ p.id = id ∧ p.consumed = false ∧
      next = { gs with log := gs.log.map (Permit.markConsumed id) } := by
  unfold consumePermit at hc
  split at hc
  · cases hc
  · rename_i q hfind
    obtain ⟨rfl, rfl⟩ := Prod.mk.inj (Option.some.inj hc)
    have hcheck := List.find?_some (p := fun row : Permit =>
      decide (row.id = id ∧ row.consumed = false)) hfind
    have hq := of_decide_eq_true hcheck
    exact ⟨List.mem_of_find?_eq_some hfind, hq.1, hq.2, rfl⟩

private theorem spent_rejects (gs : GovernorState) (id : Nat) (hs : PermitSpent gs id) :
    consumePermit gs id = none := by
  have hnone : (gs.log.find? (fun p => decide (p.id = id ∧ p.consumed = false))) = none := by
    apply List.find?_eq_none.mpr
    intro p hmem
    by_cases hid : p.id = id
    · simp [hid, hs.2 p hmem hid]
    · simp [hid]
  unfold consumePermit
  rw [hnone]

/-- A consume uses an unspent committed permit, preserves the ledger, and makes replay fail. -/
theorem governor_ledger_consume {gs next : GovernorState} {id : Nat} {p : Permit}
    (hwf : LedgerWf gs) (hc : consumePermit gs id = some (next, p)) :
    p ∈ gs.log ∧ p.id = id ∧ p.consumed = false ∧ LedgerWf next ∧
      PermitSpent next id ∧ consumePermit next id = none := by
  obtain ⟨hmem, hid, hready, rfl⟩ := consume_update hc
  have hwf' : LedgerWf { gs with log := gs.log.map (Permit.markConsumed id) } := by
    refine ⟨⟨?_, ?_⟩, ?_, ?_⟩
    · simpa [List.map_map, Function.comp_def] using hwf.ids.1
    · intro q hq
      obtain ⟨row, hrow, rfl⟩ := List.mem_map.mp hq
      simpa using hwf.ids.2 row hrow
    · exact List.pairwise_map.mpr (hwf.ordered.imp (by intro a b hab; simpa using hab))
    · intro q hq
      obtain ⟨row, hrow, rfl⟩ := List.mem_map.mp hq
      simpa using hwf.clock row hrow
  have hspent : PermitSpent { gs with log := gs.log.map (Permit.markConsumed id) } id := by
    refine ⟨⟨p.markConsumed id, List.mem_map.mpr ⟨p, hmem, rfl⟩, by simpa using hid⟩, ?_⟩
    intro q hq hqid
    obtain ⟨row, hrow, rfl⟩ := List.mem_map.mp hq
    simp [Permit.markConsumed, show row.id = id by simpa using hqid]
  exact ⟨hmem, hid, hready, hwf', hspent, spent_rejects _ _ hspent⟩

private theorem grant_keeps_spent {gs next : GovernorState} {p : Permit} {id : Nat}
    (hlog : next.log = gs.log ++ [p]) (hfresh : ∀ q ∈ gs.log, p.id ≠ q.id)
    (hs : PermitSpent gs id) : PermitSpent next id := by
  obtain ⟨q, hq, hqid⟩ := hs.1
  rw [PermitSpent, hlog]
  refine ⟨⟨q, List.mem_append_left _ hq, hqid⟩, ?_⟩
  intro row hrow hrowid
  rw [List.mem_append, List.mem_singleton] at hrow
  rcases hrow with hold | rfl
  · exact hs.2 row hold hrowid
  · exact (hfresh q hq (hrowid.trans hqid.symm)).elim

private theorem consume_keeps_spent {gs next : GovernorState} {result : Permit}
    {id other : Nat} (hc : consumePermit gs other = some (next, result))
    (hs : PermitSpent gs id) : PermitSpent next id := by
  obtain ⟨_, _, _, rfl⟩ := consume_update hc
  obtain ⟨p, hp, hpid⟩ := hs.1
  refine ⟨⟨p.markConsumed other, List.mem_map.mpr ⟨p, hp, rfl⟩, by simpa using hpid⟩, ?_⟩
  intro q hq hqid
  obtain ⟨row, hrow, rfl⟩ := List.mem_map.mp hq
  have hused := hs.2 row hrow (by simpa using hqid)
  by_cases he : row.id = other <;> simp [Permit.markConsumed, he, hused]

private theorem ledger_action_preserves (gs : GovernorState) (action : LedgerAction)
    (hwf : LedgerWf gs) :
    LedgerWf (action.apply gs) ∧
      ∀ id, PermitSpent gs id → PermitSpent (action.apply gs) id := by
  cases action with
  | grant req =>
      cases hg : tryGrant gs req with
      | denied same reason =>
          have he := ((THM_GOV_01 gs req 0 0 0 0 0 0).2.1 same reason hg).1
          simp [LedgerAction.apply, hg, grantState, he, hwf]
      | granted next p =>
          obtain ⟨hl, hf, hwf'⟩ := governor_ledger_grant hwf hg
          simpa [LedgerAction.apply, hg, grantState] using
            ⟨hwf', fun _ hs => grant_keeps_spent hl hf hs⟩
  | consume id =>
      cases hc : consumePermit gs id with
      | none => simp [LedgerAction.apply, hc, hwf]
      | some pair =>
          obtain ⟨next, p⟩ := pair
          have hwf' := (governor_ledger_consume hwf hc).2.2.2.1
          simpa [LedgerAction.apply, hc] using ⟨hwf', fun _ hs => consume_keeps_spent hc hs⟩

private theorem ledger_run_preserves (gs : GovernorState) (actions : List LedgerAction)
    (hwf : LedgerWf gs) :
    LedgerWf (runLedger gs actions) ∧ ∀ id, PermitSpent gs id → PermitSpent (runLedger gs actions) id := by
  induction actions generalizing gs with
  | nil => exact ⟨hwf, fun _ h => h⟩
  | cons action rest ih =>
      obtain ⟨hwf', hspent⟩ := ledger_action_preserves gs action hwf
      obtain ⟨hend, hkeep⟩ := ih (action.apply gs) hwf'
      exact ⟨hend, fun id h => hkeep id (hspent id h)⟩

/-- Every mixed prefix from the empty ledger is well-formed. A successful consume
permanently prevents a second consume of that ID, through any mixed continuation. -/
theorem governor_ledger_trace (before after : List LedgerAction) (id : Nat) :
    let gs := runLedger GovernorState.empty before
    LedgerWf gs ∧
    ∀ next p, consumePermit gs id = some (next, p) →
      LedgerWf (runLedger next after) ∧ consumePermit (runLedger next after) id = none := by
  have hempty : LedgerWf GovernorState.empty := by
    constructor <;> simp [GovernorState.empty, idsUnique, orderedBefore]
  have hwf := (ledger_run_preserves _ before hempty).1
  refine ⟨hwf, fun next p hc => ?_⟩
  obtain ⟨_, _, _, hnext, hspent, _⟩ := governor_ledger_consume hwf hc
  obtain ⟨hend, hkeep⟩ := ledger_run_preserves next after hnext
  exact ⟨hend, spent_rejects _ id (hkeep id hspent)⟩

end SkillIssueFormal.Governor
