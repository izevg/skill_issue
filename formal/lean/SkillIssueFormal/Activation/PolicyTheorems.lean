import SkillIssueFormal.Activation.Policy

/-!
Activation policy theorems: caps, post-hysteresis abstention equivalence with full-pipeline
deadband survival, budget_exceeded preservation on optional-only overflow, noul vs choice
provenance, pin hard-gate respect, prerequisite visit order, symmetric conflict exclusion,
and exact UTF-8 token budget bound on canonical textual skill IDs with control escaping.
Covers THM-ACT-01, THM-ACT-02, THM-ACT-05, THM-ACT-06.
-/

namespace SkillIssueFormal.Activation

open scoped List

private theorem selectRequiredAux_length_le (maxReq : Nat) (p : PolicyParams) (reset : Bool)
    (acc rest : List Candidate) (hacc : acc.length ≤ maxReq) :
    (selectRequiredAux maxReq p reset acc rest).length ≤ maxReq := by
  induction rest generalizing acc with
  | nil => exact hacc
  | cons c cs ih =>
      unfold selectRequiredAux
      split
      case isTrue h =>
        simp only [Bool.and_eq_true, decide_eq_true_eq] at h
        exact ih (c :: acc) (by simp; omega)
      case isFalse _ =>
        exact ih acc hacc

theorem selectRequired_length_le (p : PolicyParams) (reset : Bool) (cands : List Candidate) :
    (selectRequired p reset cands).length ≤ p.maxRequired := by
  unfold selectRequired
  rw [List.length_reverse]
  exact selectRequiredAux_length_le p.maxRequired p reset [] cands (by simp)

theorem selectOptional_length_le (p : PolicyParams) (reset : Bool)
    (req cands : List Candidate) :
    (selectOptional p reset req cands).length ≤ p.maxOptional := by
  unfold selectOptional
  simp only [List.length_take]
  exact Nat.min_le_left _ _

private theorem packFrameNonEmpty_length_le (maxTokens : Nat) (req opt : List Candidate) :
    (packFrameNonEmpty maxTokens req opt).required.length ≤ req.length ∧
    (packFrameNonEmpty maxTokens req opt).optional.length ≤ opt.length := by
  cases req with
  | nil =>
      cases opt with
      | nil => simp [packFrameNonEmpty]
      | cons o0 os =>
          rw [packFrameNonEmpty]
          dsimp only
          split
          · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
          · have ih := packFrameNonEmpty_length_le maxTokens [] (o0 :: os).dropLast
            exact ⟨ih.1, Nat.le_trans ih.2 (by simp [List.length_dropLast])⟩
  | cons r0 rs =>
      cases opt with
      | nil =>
          cases rs with
          | nil =>
              rw [packFrameNonEmpty]
              dsimp only
              split
              · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
              · split <;> simp
          | cons r1 rs' =>
              rw [packFrameNonEmpty]
              dsimp only
              split
              · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
              · have ih := packFrameNonEmpty_length_le maxTokens (r0 :: r1 :: rs').dropLast []
                exact ⟨Nat.le_trans ih.1 (by simp [List.length_dropLast]), ih.2⟩
      | cons o0 os =>
          rw [packFrameNonEmpty]
          dsimp only
          split
          · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
          · have ih := packFrameNonEmpty_length_le maxTokens (r0 :: rs) (o0 :: os).dropLast
            exact ⟨ih.1, Nat.le_trans ih.2 (by simp [List.length_dropLast])⟩
termination_by req.length + opt.length
decreasing_by
  · simp [List.length_dropLast]
  · simp [List.length_dropLast]
  · simp [List.length_dropLast]

private theorem packFrame_length_le (maxTokens : Nat) (req opt : List Candidate) :
    (packFrame maxTokens req opt).required.length ≤ req.length ∧
    (packFrame maxTokens req opt).optional.length ≤ opt.length := by
  cases req with
  | nil =>
      cases opt with
      | nil => simp [packFrame]
      | cons o0 os => exact packFrameNonEmpty_length_le maxTokens [] (o0 :: os)
  | cons r0 rs => exact packFrameNonEmpty_length_le maxTokens (r0 :: rs) opt

/--
THM-ACT-01: Required and optional caps hold for all inputs and parameters.
-/
theorem THM_ACT_01 (p : PolicyParams) (reset : Bool) (cands : List Candidate) :
    let res := evaluatePush p reset cands
    res.required.length ≤ p.maxRequired ∧ res.optional.length ≤ p.maxOptional := by
  unfold evaluatePush
  dsimp only
  have hpack := packFrame_length_le p.maxRecommendationTokens
    (selectRequired p reset (sortCandidates cands))
    (selectOptional p reset (selectRequired p reset (sortCandidates cands)) (sortCandidates cands))
  exact ⟨Nat.le_trans hpack.1 (selectRequired_length_le p reset _),
         Nat.le_trans hpack.2 (selectOptional_length_le p reset _ _)⟩

private theorem packFrameNonEmpty_optOnly_budgetExceeded (maxTokens : Nat) (opt : List Candidate)
    (hempty : (packFrameNonEmpty maxTokens [] opt).optional = []) :
    (packFrameNonEmpty maxTokens [] opt).reason = PackReason.budgetExceeded := by
  cases opt with
  | nil => simp [packFrameNonEmpty]
  | cons o0 os =>
      rw [packFrameNonEmpty] at hempty ⊢
      dsimp only at hempty ⊢
      split at hempty
      · cases hempty
      · rename_i hfail
        simp only [hfail, ↓reduceIte]
        have _dec : (o0 :: os).dropLast.length < (o0 :: os).length := by
          simp [List.length_dropLast]
        exact packFrameNonEmpty_optOnly_budgetExceeded maxTokens (o0 :: os).dropLast hempty
termination_by opt.length

private theorem packOptional_retains_fittingPrefix (maxTokens : Nat) (opt : List Candidate)
    (rank : Nat) (hi : rank < opt.length)
    (hfit : frameTokens (renderFullFrame [] (opt.take (rank + 1))) ≤ maxTokens) :
    opt[rank] ∈ (packFrameNonEmpty maxTokens [] opt).optional := by
  cases opt with
  | nil => simp at hi
  | cons o rest =>
      rw [packFrameNonEmpty]
      dsimp only
      split
      · exact List.getElem_mem _
      · rename_i hfull
        have hshort : rank < (o :: rest).dropLast.length := by
          by_cases hn : rank < (o :: rest).dropLast.length
          · exact hn
          · have hle : (o :: rest).length ≤ rank + 1 := by
              simp only [List.length_dropLast, List.length_cons] at hn ⊢
              omega
            exact False.elim (hfull (by simpa only [List.take_of_length_le hle] using hfit))
        have hprefix : ((o :: rest).dropLast.take (rank + 1)) = (o :: rest).take (rank + 1) := by
          have hle : rank + 1 ≤ (o :: rest).length - 1 := by
            simp only [List.length_dropLast] at hshort
            omega
          rw [List.dropLast_eq_take, List.take_take, Nat.min_eq_left hle]
        have ih := packOptional_retains_fittingPrefix maxTokens (o :: rest).dropLast
          rank hshort (by simpa [hprefix] using hfit)
        simpa only [List.getElem_dropLast] using ih
termination_by opt.length
decreasing_by simp_all [List.length_dropLast]

/--
THM-ACT-02: Post-hysteresis abstention equivalence across the full `evaluatePush` pipeline:
- `status = noSkillNeeded` iff both final lists are empty;
- a valid `noul` candidate passes the sentinel check (no false abstention);
- a pin never bypasses hard eligibility or push emission gates;
- a hard-eligible, emission-eligible prior `Optional` candidate strictly inside
  `[optExitBps, optEnterBps)` enters the ranked Optional pool without reset or Required
  winners, and survives when its visit is within the cap and the prefix through that visit fits the frame;
- exhausting an initially nonempty Optional-only partition preserves `PackReason.budgetExceeded`.
-/
theorem THM_ACT_02 (p : PolicyParams) (reset : Bool) (cands : List Candidate) :
    let res := evaluatePush p reset cands
    (res.status = ActivationStatus.noSkillNeeded ↔ res.required = [] ∧ res.optional = []) ∧
    (∀ c : Candidate, c.scoreProv = some ScoreProvenance.noul → passesSentinel c = true) ∧
    (∀ c : Candidate, pushEligible c = false → meetsRequired p reset c = false) ∧
    (∀ c : Candidate,
      c ∈ sortCandidates cands →
      reset = false →
      selectRequired p reset (sortCandidates cands) = [] →
      c.prevTier = Tier.optional →
      pushEligible c = true →
      p.optExitBps ≤ c.emaBps →
      c.emaBps < p.optEnterBps →
      let pool := optionalPool p reset (selectRequired p reset (sortCandidates cands))
        (sortCandidates cands)
      c ∈ pool ∧
        (∀ rank, rank < p.maxOptional →
          (promotePrereqs [] (optionalPool p reset [] (sortCandidates cands)))[rank]? = some c →
          frameTokens (renderFullFrame [] ((selectOptional p reset [] (sortCandidates cands)).take (rank + 1))) ≤
            p.maxRecommendationTokens → c ∈ res.optional)) ∧
    (∀ o0 os,
      (packFrame p.maxRecommendationTokens [] (o0 :: os)).optional = [] →
      (packFrame p.maxRecommendationTokens [] (o0 :: os)).reason = PackReason.budgetExceeded) := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · unfold evaluatePush
    dsimp only
    cases hreq : (packFrame p.maxRecommendationTokens
        (selectRequired p reset (sortCandidates cands))
        (selectOptional p reset (selectRequired p reset (sortCandidates cands))
          (sortCandidates cands))).required with
    | nil =>
        cases hopt : (packFrame p.maxRecommendationTokens
            (selectRequired p reset (sortCandidates cands))
            (selectOptional p reset (selectRequired p reset (sortCandidates cands))
              (sortCandidates cands))).optional with
        | nil => simp
        | cons b bs => simp
    | cons a as => simp
  · intro c hnoul
    simp [passesSentinel, hnoul]
  · intro c hinel
    simp [meetsRequired, hinel]
  · intro c hc hreset hreq htier helig hexit _
    subst reset
    have hopt : meetsOptional p false c = true := by
      simp [meetsOptional, effOptThreshold, htier, helig, hexit]
    constructor
    · simp [optionalPool, hreq, hc, hopt]
    · intro i hi hat hfit
      let opt := selectOptional p false [] (sortCandidates cands)
      have ⟨hir, hv⟩ := List.getElem?_eq_some_iff.mp hat
      have ho : i < opt.length := by
        simp only [opt, selectOptional, List.length_take]
        omega
      have hvalue : opt[i] = c := by
        simpa [opt, selectOptional] using hv
      unfold evaluatePush
      simp only [hreq]
      change c ∈ (packFrame p.maxRecommendationTokens [] opt).optional
      cases hopt : opt with
      | nil => simp [hopt] at ho
      | cons o os =>
          rw [← hvalue]
          have he : packFrame p.maxRecommendationTokens [] (o :: os) =
              packFrameNonEmpty p.maxRecommendationTokens [] opt := by rw [hopt]; rfl
          rw [he]
          exact packOptional_retains_fittingPrefix _ opt i ho hfit
  · intro o0 os hempty
    exact packFrameNonEmpty_optOnly_budgetExceeded p.maxRecommendationTokens (o0 :: os) hempty

private theorem selectRequiredAux_conflict_free (maxReq : Nat) (p : PolicyParams) (reset : Bool)
    (acc rest : List Candidate)
    (hacc : ∀ a, a ∈ acc → ∀ b, b ∈ acc → conflictsSym a b = false) :
    let res := selectRequiredAux maxReq p reset acc rest
    ∀ a, a ∈ res → ∀ b, b ∈ res → conflictsSym a b = false := by
  induction rest generalizing acc with
  | nil => exact hacc
  | cons c cs ih =>
      unfold selectRequiredAux
      split
      case isTrue h =>
        simp only [Bool.and_eq_true, noConflictWith, Bool.not_eq_true', List.all_eq_true, decide_eq_true_eq] at h
        have hself : conflictsSym c c = false := h.2.1
        have hwith : ∀ x, x ∈ acc → conflictsSym x c = false := fun x hx => (h.2.2 x hx).1
        refine ih (c :: acc) ?_
        intro a ha b hb
        rcases List.mem_cons.mp ha with rfl | ha' <;> rcases List.mem_cons.mp hb with rfl | hb'
        · exact hself
        · rw [conflictsSym_comm]; exact hwith b hb'
        · exact hwith a ha'
        · exact hacc a ha' b hb'
      case isFalse _ =>
        exact ih acc hacc

private theorem packFrameNonEmpty_sublists (maxTokens : Nat) (req opt : List Candidate) :
    (packFrameNonEmpty maxTokens req opt).required <+ req ∧
    (packFrameNonEmpty maxTokens req opt).optional <+ opt := by
  cases req with
  | nil =>
      cases opt with
      | nil => simp [packFrameNonEmpty]
      | cons o os =>
          rw [packFrameNonEmpty]
          dsimp only
          split
          · exact ⟨List.Sublist.refl _, List.Sublist.refl _⟩
          · have ih := packFrameNonEmpty_sublists maxTokens [] (o :: os).dropLast
            exact ⟨ih.1, ih.2.trans (List.dropLast_sublist _)⟩
  | cons r rs =>
      cases opt with
      | nil =>
          cases rs with
          | nil =>
              rw [packFrameNonEmpty]
              dsimp only
              split
              · exact ⟨List.Sublist.refl _, List.Sublist.refl _⟩
              · split <;> simp
          | cons r' rs =>
              rw [packFrameNonEmpty]
              dsimp only
              split
              · exact ⟨List.Sublist.refl _, List.Sublist.refl _⟩
              · have ih := packFrameNonEmpty_sublists maxTokens (r :: r' :: rs).dropLast []
                exact ⟨ih.1.trans (List.dropLast_sublist _), ih.2⟩
      | cons o os =>
          rw [packFrameNonEmpty]
          dsimp only
          split
          · exact ⟨List.Sublist.refl _, List.Sublist.refl _⟩
          · have ih := packFrameNonEmpty_sublists maxTokens (r :: rs) (o :: os).dropLast
            exact ⟨ih.1, ih.2.trans (List.dropLast_sublist _)⟩
termination_by req.length + opt.length
decreasing_by all_goals simp [List.length_dropLast]

private theorem packFrame_sublists (maxTokens : Nat) (req opt : List Candidate) :
    (packFrame maxTokens req opt).required <+ req ∧
    (packFrame maxTokens req opt).optional <+ opt := by
  cases req with
  | nil =>
      cases opt with
      | nil => simp [packFrame]
      | cons o os => exact packFrameNonEmpty_sublists maxTokens [] (o :: os)
  | cons r rs => exact packFrameNonEmpty_sublists maxTokens (r :: rs) opt

private theorem distinctVisits (visits : List Candidate) :
    let selected := visits.eraseDupsBy (fun a b => decide (candKey a = candKey b))
    selected <+ visits ∧ (selected.map candKey).Nodup := by
  cases visits with
  | nil => simp
  | cons c rest =>
      rw [List.eraseDupsBy_cons]
      have ih := distinctVisits (rest.filter (fun b => decide (candKey b = candKey c) = false))
      refine ⟨(ih.1.trans (List.filter_sublist)).cons_cons _, ?_⟩
      simp only [List.map_cons, List.nodup_cons]
      refine ⟨?_, ih.2⟩
      rintro h
      rcases List.mem_map.mp h with ⟨a, ha, hkey⟩
      have hf := (List.mem_filter.mp (ih.1.subset ha)).2
      simp [hkey] at hf
termination_by visits.length
decreasing_by exact Nat.lt_succ_of_le (List.length_filter_le _ _)

private theorem optionalVisits_subset (req pool : List Candidate) : optionalVisits req pool ⊆ pool := by
  intro c hc
  simp only [optionalVisits, List.mem_append, List.mem_flatMap] at hc
  rcases hc with ⟨r, _, hc⟩ | hc
  · exact (List.mem_filter.mp hc).1
  · exact hc

private theorem mem_insertCand {x c : Candidate} {xs : List Candidate} :
    x ∈ insertCand c xs → x = c ∨ x ∈ xs := by
  induction xs with
  | nil => simp [insertCand]
  | cons a as ih =>
      simp only [insertCand]
      split
      · simp
      · intro h
        rcases List.mem_cons.mp h with rfl | h
        · exact Or.inr (by simp)
        · rcases ih h with rfl | h'
          · exact Or.inl rfl
          · exact Or.inr (List.mem_cons_of_mem _ h')

private theorem sortCandidates_subset (xs : List Candidate) : sortCandidates xs ⊆ xs := by
  induction xs with
  | nil => simp [sortCandidates, List.Subset.refl]
  | cons a as ih =>
      intro x hx
      rcases mem_insertCand hx with rfl | hx'
      · simp
      · exact List.mem_cons_of_mem _ (ih hx')

private theorem requiredAux_subset (maxReq : Nat) (p : PolicyParams) (reset : Bool)
    (acc rest : List Candidate) : selectRequiredAux maxReq p reset acc rest ⊆ acc ++ rest := by
  induction rest generalizing acc with
  | nil => simp [selectRequiredAux, List.Subset.refl]
  | cons a as ih =>
      intro x hx
      rw [selectRequiredAux] at hx
      split at hx
      · have hm := ih (a :: acc) hx
        simp only [List.cons_append, List.mem_cons, List.mem_append] at hm ⊢
        grind
      · have hm := ih acc hx
        simp only [List.mem_append, List.mem_cons] at hm ⊢
        grind

theorem evaluatePush_required_mem {p : PolicyParams} {reset : Bool} {cands : List Candidate}
    {c : Candidate} (h : c ∈ (evaluatePush p reset cands).required) : c ∈ cands := by
  let ranked := sortCandidates cands
  let req := selectRequired p reset ranked
  have hreq : c ∈ req := (packFrame_sublists p.maxRecommendationTokens req _).1.subset h
  unfold req selectRequired at hreq
  rw [List.mem_reverse] at hreq
  exact sortCandidates_subset cands (requiredAux_subset p.maxRequired p reset [] ranked hreq)

theorem evaluatePush_optional_mem {p : PolicyParams} {reset : Bool} {cands : List Candidate}
    {c : Candidate} (h : c ∈ (evaluatePush p reset cands).optional) : c ∈ cands := by
  let ranked := sortCandidates cands
  let req := selectRequired p reset ranked
  let pool := optionalPool p reset req ranked
  have hm : c ∈ selectOptional p reset req ranked := (packFrame_sublists p.maxRecommendationTokens req _).2.subset h
  have hv : c ∈ optionalVisits req pool :=
    (distinctVisits (optionalVisits req pool)).1.subset (List.mem_of_mem_take hm)
  exact sortCandidates_subset cands (List.mem_filter.mp (optionalVisits_subset req pool hv)).1

/--
THM-ACT-05: Mutual exclusion of symmetric conflicts in `required`.
-/
theorem THM_ACT_05 (p : PolicyParams) (reset : Bool) (cands : List Candidate)
    (a b : Candidate)
    (hconf : conflictsSym a b = true) :
    let res := evaluatePush p reset cands
    ¬ (a ∈ res.required ∧ b ∈ res.required) := by
  unfold evaluatePush
  dsimp only
  rintro ⟨ha, hb⟩
  have ha' : a ∈ selectRequired p reset (sortCandidates cands) :=
    (packFrame_sublists _ _ _).1.subset ha
  have hb' : b ∈ selectRequired p reset (sortCandidates cands) :=
    (packFrame_sublists _ _ _).1.subset hb
  unfold selectRequired at ha' hb'
  rw [List.mem_reverse] at ha' hb'
  have hcf := selectRequiredAux_conflict_free p.maxRequired p reset [] (sortCandidates cands)
    (by intro x hx; simp at hx)
  have hfalse : conflictsSym a b = false := hcf a ha' b hb'
  rw [hconf] at hfalse
  cases hfalse

private theorem packFrameNonEmpty_token_bound (maxTokens : Nat) (req opt : List Candidate) :
    let res := packFrameNonEmpty maxTokens req opt
    res.frame ≠ "" → ceilDiv4 res.frame.utf8ByteSize ≤ maxTokens := by
  cases req with
  | nil =>
      cases opt with
      | nil => simp [packFrameNonEmpty]
      | cons o0 os =>
          rw [packFrameNonEmpty]
          dsimp only
          split
          case isTrue hle => intro _; exact hle
          case isFalse _ => exact packFrameNonEmpty_token_bound maxTokens [] (o0 :: os).dropLast
  | cons r0 rs =>
      cases opt with
      | nil =>
          cases rs with
          | nil =>
              rw [packFrameNonEmpty]
              dsimp only
              split
              case isTrue hle => intro _; exact hle
              case isFalse _ =>
                split
                case isTrue hle => intro _; exact hle
                case isFalse _ => simp
          | cons r1 rs' =>
              rw [packFrameNonEmpty]
              dsimp only
              split
              case isTrue hle => intro _; exact hle
              case isFalse _ =>
                exact packFrameNonEmpty_token_bound maxTokens (r0 :: r1 :: rs').dropLast []
      | cons o0 os =>
          rw [packFrameNonEmpty]
          dsimp only
          split
          case isTrue hle => intro _; exact hle
          case isFalse _ => exact packFrameNonEmpty_token_bound maxTokens (r0 :: rs) (o0 :: os).dropLast
termination_by req.length + opt.length
decreasing_by
  · simp [List.length_dropLast]
  · simp [List.length_dropLast]
  · simp [List.length_dropLast]

/--
THM-ACT-06: Every non-empty emitted push recommendation (rendered with canonical textual
`skill_id` and visible escaping of all C0/DEL/C1 control characters in names) fits inside
`maxRecommendationTokens`.
-/
theorem THM_ACT_06 (p : PolicyParams) (reset : Bool) (cands : List Candidate) :
    let res := evaluatePush p reset cands
    (res.frame ≠ "" → ceilDiv4 res.frame.utf8ByteSize ≤ p.maxRecommendationTokens) ∧
    (∀ ch : Char, isControlChar ch = true →
      ∀ c, c ∈ (escapeControlChar ch).toList → isControlChar c = false) := by
  constructor
  · unfold evaluatePush
    dsimp only
    cases hreq : selectRequired p reset (sortCandidates cands) with
    | nil =>
        cases hopt : selectOptional p reset [] (sortCandidates cands) with
        | nil => simp [packFrame]
        | cons o0 os => exact packFrameNonEmpty_token_bound p.maxRecommendationTokens [] (o0 :: os)
    | cons r0 rs => exact packFrameNonEmpty_token_bound p.maxRecommendationTokens (r0 :: rs) _
  · intro ch hctrl c hc
    unfold escapeControlChar at hc
    by_cases h1 : ch = '\n'
    · subst h1; simp [isControlChar] at hc ⊢; rcases hc with rfl | rfl <;> decide
    · by_cases h2 : ch = '\r'
      · subst h2; simp [isControlChar] at hc ⊢; rcases hc with rfl | rfl <;> decide
      · by_cases h3 : ch = '\t'
        · subst h3; simp [isControlChar] at hc ⊢; rcases hc with rfl | rfl <;> decide
        · by_cases h4 : ch = '\\'
          · subst h4; simp [isControlChar] at hc ⊢; rcases hc with rfl | rfl <;> decide
          · simp only [h1, h2, h3, h4, hctrl, ↓reduceIte,
                       String.toList_append, List.mem_append,
                       String.toList_ofList, List.mem_cons] at hc
            have hhex : ∀ n : Nat, n < 16 → isControlChar (hexDigit n) = false := by
              intro n hn
              have hfin : n = 0 ∨ n = 1 ∨ n = 2 ∨ n = 3 ∨ n = 4 ∨ n = 5 ∨ n = 6 ∨ n = 7 ∨
                          n = 8 ∨ n = 9 ∨ n = 10 ∨ n = 11 ∨ n = 12 ∨ n = 13 ∨ n = 14 ∨ n = 15 := by
                omega
              rcases hfin with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl |
                               rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;> decide
            have hbound : ch.toNat ≤ 0x9F := by
              unfold isControlChar at hctrl
              simp only [Bool.or_eq_true, decide_eq_true_eq] at hctrl
              omega
            rcases hc with (h | h) | h
            · simp at h; rcases h with rfl | rfl | rfl <;> decide
            · rcases h with rfl | rfl | hnil
              · exact hhex (ch.toNat / 16) (by omega)
              · exact hhex (ch.toNat % 16) (by omega)
              · cases hnil
            · simp at h; subst h; decide

private theorem requiredKeys_nodup (p : PolicyParams) (reset : Bool)
    (acc rest : List Candidate) (hacc : (acc.map candKey).Nodup) :
    ((selectRequiredAux p.maxRequired p reset acc rest).map candKey).Nodup := by
  induction rest generalizing acc with
  | nil => exact hacc
  | cons c cs ih =>
      rw [selectRequiredAux]
      split
      · rename_i h
        simp only [Bool.and_eq_true, noConflictWith, List.all_eq_true, decide_eq_true_eq] at h
        apply ih
        simp only [List.map_cons, List.nodup_cons]
        refine ⟨?_, hacc⟩
        rintro hmem
        obtain ⟨a, ha, he⟩ := List.mem_map.mp hmem
        exact (h.2.2 a ha).2 he
      · exact ih acc hacc

private theorem optionalSelection_sublist (p : PolicyParams) (reset : Bool)
    (req ranked : List Candidate) :
    selectOptional p reset req ranked <+ optionalVisits req (optionalPool p reset req ranked) :=
  (List.take_sublist _ _).trans (distinctVisits _).1

/-- Packed keys are globally unique. Packing preserves both Required rank order
and the Optional visit order, including prerequisite promotion. -/
theorem evaluatePush_unique_ordered (p : PolicyParams) (reset : Bool) (cands : List Candidate) :
    let ranked := sortCandidates cands
    let req := selectRequired p reset ranked
    let res := evaluatePush p reset cands
    (res.required <+ req) ∧
    (res.optional <+ optionalVisits req (optionalPool p reset req ranked)) ∧
    ((res.required ++ res.optional).map candKey).Nodup := by
  let ranked := sortCandidates cands
  let req := selectRequired p reset ranked
  let pool := optionalPool p reset req ranked
  let opt := selectOptional p reset req ranked
  let res := evaluatePush p reset cands
  have hr : res.required <+ req := (packFrame_sublists p.maxRecommendationTokens req opt).1
  have ho : res.optional <+ opt := (packFrame_sublists p.maxRecommendationTokens req opt).2
  have hv : res.optional <+ optionalVisits req pool :=
    ho.trans (optionalSelection_sublist p reset req ranked)
  refine ⟨hr, hv, ?_⟩
  change ((res.required ++ res.optional).map candKey).Nodup
  rw [List.map_append, List.nodup_append]
  refine ⟨?_, ?_, ?_⟩
  · apply (hr.map candKey).nodup
    change ((selectRequired p reset ranked).map candKey).Nodup
    rw [selectRequired, List.map_reverse, List.nodup_iff_pairwise_ne, List.pairwise_reverse]
    exact (requiredKeys_nodup p reset [] ranked (by simp)).imp Ne.symm
  · apply (ho.map candKey).nodup
    exact ((List.take_sublist _ _).map candKey).nodup (distinctVisits (optionalVisits req pool)).2
  · intro a ha b hb he
    subst b
    rcases List.mem_map.mp hb with ⟨c, hc, rfl⟩
    have hPool := optionalVisits_subset req pool (hv.subset hc)
    have hNo := (List.mem_filter.mp hPool).2
    simp [List.contains_eq_mem, (hr.map candKey).subset ha] at hNo

/-- Non-vacuity regression witness: successive Required winners promote `[k3, k4]` in
Required-winner visit order even when `k4` precedes `k3` in the Optional pool. -/
theorem prereq_visit_order_witness :
    let base (id : String) (req : List (String × String)) : Candidate :=
      { scopeRootId := "root", skillId := id, name := id, emaBps := 5000, rawBps := 5000,
        scoreProv := some ScoreProvenance.noul, prevTier := Tier.none,
        eligibleBase := true, workflowOnly := false, pushEmissionEligible := true,
        pinned := false, muted := false, requires := req, conflictsWith := [] }
    let r1 := base "r1" [("root", "3")]
    let r2 := base "r2" [("root", "4")]
    let o3 := base "3" []
    let o4 := base "4" []
    promotePrereqs [r1, r2] [o4, o3, o3] = [o3, o4] ∧
    ∀ req pool, promotePrereqs req pool <+ optionalVisits req pool ∧
      ((promotePrereqs req pool).map candKey).Nodup := by
  exact ⟨by decide, fun req pool => distinctVisits (optionalVisits req pool)⟩

end SkillIssueFormal.Activation
