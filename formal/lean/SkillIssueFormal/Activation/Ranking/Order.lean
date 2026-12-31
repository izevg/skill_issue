/-!
Deterministic integer basis-point ranking, tie-breaking, and shortlist proofs.
Covers THM-RANK-01, THM-RANK-02, THM-RANK-03.
Matches docs/specs/core/activation-and-formal-invariants.md section 2.
-/

namespace SkillIssueFormal.Activation

structure RankItem where
  scopeRootId : Nat
  skillId : Nat
  scoreBps : Nat
deriving BEq, DecidableEq, Repr

def keyOf (a : RankItem) : Nat × Nat := (a.scopeRootId, a.skillId)

def rankLtProp (a b : RankItem) : Prop :=
  a.scoreBps > b.scoreBps ∨
  (a.scoreBps = b.scoreBps ∧
    (a.scopeRootId < b.scopeRootId ∨
      (a.scopeRootId = b.scopeRootId ∧ a.skillId < b.skillId)))

def rankLt (a b : RankItem) : Bool :=
  if a.scoreBps > b.scoreBps then true
  else if a.scoreBps < b.scoreBps then false
  else if a.scopeRootId < b.scopeRootId then true
  else if a.scopeRootId > b.scopeRootId then false
  else decide (a.skillId < b.skillId)

theorem rankLt_iff (a b : RankItem) : rankLt a b = true ↔ rankLtProp a b := by
  unfold rankLt rankLtProp
  by_cases h1 : a.scoreBps > b.scoreBps
  · simp [h1]
  · by_cases h2 : a.scoreBps < b.scoreBps
    · simp [h1, h2]
      omega
    · have heq : a.scoreBps = b.scoreBps := by omega
      simp [heq]
      by_cases h3 : a.scopeRootId < b.scopeRootId
      · simp [h3]
      · by_cases h4 : a.scopeRootId > b.scopeRootId
        · simp [h3]
          omega
        · have heq2 : a.scopeRootId = b.scopeRootId := by omega
          simp [heq2]

theorem rankLtProp_irrefl (a : RankItem) : ¬ rankLtProp a a := by
  unfold rankLtProp
  omega

theorem rankLtProp_trans {a b c : RankItem}
    (hab : rankLtProp a b) (hbc : rankLtProp b c) : rankLtProp a c := by
  unfold rankLtProp at *
  omega

theorem rankLtProp_trichotomy {a b : RankItem} (hkey : keyOf a ≠ keyOf b) :
    rankLtProp a b ∨ rankLtProp b a := by
  unfold keyOf rankLtProp at *
  by_cases hs : a.scoreBps = b.scoreBps
  · by_cases hr : a.scopeRootId = b.scopeRootId
    · have hsk : a.skillId ≠ b.skillId := by
        intro h
        exact hkey (by rw [hr, h])
      omega
    · omega
  · omega

def insertRanked (x : RankItem) : List RankItem → List RankItem
  | [] => [x]
  | y :: ys =>
      if rankLt x y then x :: y :: ys
      else y :: insertRanked x ys

def rank : List RankItem → List RankItem
  | [] => []
  | x :: xs => insertRanked x (rank xs)

def shortlist (xs : List RankItem) (k : Nat) : List RankItem :=
  (rank xs).take k

/-- Exact integer half-up quantization of `num / den` into basis points `[0..10000]`. -/
def quantizeRationalBps (num : Int) (den : Int) : Nat :=
  if den ≤ 0 then 0
  else
    let clamped := if num ≤ 0 then 0 else if num ≥ den then den else num
    ((2 * 10000 * clamped + den) / (2 * den)).toNat

/-- Signed zero (`-0.0` and `+0.0` share `num = 0, den > 0`) quantizes to `0`. -/
theorem quantize_zero_bps (den : Int) (hden : den > 0) :
    quantizeRationalBps 0 den = 0 := by
  unfold quantizeRationalBps
  have hnotle : ¬ (den ≤ 0) := by omega
  simp [hnotle]
  have hdiv : den / (2 * den) = 0 := Int.ediv_eq_zero_of_lt (by omega) (by omega)
  simp [hdiv]

theorem insertRanked_perm (x : RankItem) (xs : List RankItem) :
    (insertRanked x xs).Perm (x :: xs) := by
  induction xs with
  | nil => simp [insertRanked]
  | cons y ys ih =>
      unfold insertRanked
      split
      · exact List.Perm.refl _
      · exact (List.Perm.cons y ih).trans (List.Perm.swap x y ys)

theorem rank_perm (xs : List RankItem) : (rank xs).Perm xs := by
  induction xs with
  | nil => simp [rank]
  | cons x xs ih =>
      exact (insertRanked_perm x (rank xs)).trans (List.Perm.cons x ih)

private theorem insertRanked_pairwise {x : RankItem} {xs : List RankItem}
    (hs : xs.Pairwise rankLtProp) (huniq : ∀ y, y ∈ xs → keyOf x ≠ keyOf y) :
    (insertRanked x xs).Pairwise rankLtProp := by
  induction xs with
  | nil => simp [insertRanked]
  | cons y ys ih =>
      rw [List.pairwise_cons] at hs
      unfold insertRanked
      split
      case isTrue hlt =>
        rw [rankLt_iff] at hlt
        rw [List.pairwise_cons]
        refine ⟨?_, List.pairwise_cons.mpr hs⟩
        intro z hz
        rcases List.mem_cons.mp hz with rfl | hz'
        · exact hlt
        · exact rankLtProp_trans hlt (hs.1 z hz')
      case isFalse hnot =>
        have hlt_yx : rankLtProp y x := by
          have hne : keyOf x ≠ keyOf y := huniq y (List.mem_cons_self ..)
          rcases rankLtProp_trichotomy hne with hxy | hyx
          · exact False.elim (hnot ((rankLt_iff x y).mpr hxy))
          · exact hyx
        rw [List.pairwise_cons]
        refine ⟨?_, ih hs.2 (fun z hz => huniq z (List.mem_cons_of_mem y hz))⟩
        intro z hz
        have hzmem : z ∈ x :: ys := (insertRanked_perm x ys).subset hz
        rcases List.mem_cons.mp hzmem with rfl | hz'
        · exact hlt_yx
        · exact hs.1 z hz'

theorem rank_pairwise {xs : List RankItem} (hnodup : (xs.map keyOf).Nodup) :
    (rank xs).Pairwise rankLtProp := by
  induction xs with
  | nil => simp [rank]
  | cons x xs ih =>
      simp only [List.map_cons, List.nodup_cons] at hnodup
      refine insertRanked_pairwise (ih hnodup.2) ?_
      intro y hy hEq
      have hy' : y ∈ xs := (rank_perm xs).subset hy
      exact hnodup.1 (by rw [hEq]; exact List.mem_map_of_mem (f := keyOf) hy')

private theorem pairwise_perm_eq {xs ys : List RankItem}
    (hperm : xs.Perm ys)
    (hx : xs.Pairwise rankLtProp) (hy : ys.Pairwise rankLtProp) : xs = ys := by
  induction xs generalizing ys with
  | nil => exact (hperm.nil_eq)
  | cons a xs ih =>
      cases ys with
      | nil => cases hperm.length_eq
      | cons b ys =>
          rw [List.pairwise_cons] at hx hy
          have hab : a = b := by
            by_cases hne : a = b
            · exact hne
            · have ha_mem : a ∈ b :: ys := hperm.subset (List.mem_cons_self ..)
              have hb_mem : b ∈ a :: xs := hperm.symm.subset (List.mem_cons_self ..)
              have ha_ys : a ∈ ys := by
                rcases List.mem_cons.mp ha_mem with h | h
                · exact absurd h hne
                · exact h
              have hb_xs : b ∈ xs := by
                rcases List.mem_cons.mp hb_mem with h | h
                · exact absurd h.symm hne
                · exact h
              exact False.elim (rankLtProp_irrefl a (rankLtProp_trans (hx.1 b hb_xs) (hy.1 a ha_ys)))
          subst hab
          congr 1
          exact ih (List.Perm.cons_inv hperm) hx.2 hy.2

/--
THM-RANK-01: Strict determinism (permutation invariance) on inputs with unique scoped keys.
-/
theorem THM_RANK_01 (xs ys : List RankItem)
    (hperm : xs.Perm ys)
    (hnodup : (xs.map keyOf).Nodup) :
    rank xs = rank ys := by
  have hnodup_y : (ys.map keyOf).Nodup := (hperm.map keyOf).nodup_iff.mp hnodup
  exact pairwise_perm_eq
    ((rank_perm xs).trans (hperm.trans (rank_perm ys).symm))
    (rank_pairwise hnodup)
    (rank_pairwise hnodup_y)

private theorem pairwise_adj {xs : List RankItem} (hp : xs.Pairwise rankLtProp) :
    ∀ i (hi : i + 1 < xs.length), rankLtProp xs[i] xs[i + 1] := by
  induction xs with
  | nil => intro i hi; simp at hi
  | cons a xs ih =>
      rw [List.pairwise_cons] at hp
      intro i hi
      cases i with
      | zero =>
          simp at hi ⊢
          exact hp.1 xs[0] (List.getElem_mem hi)
      | succ j =>
          simp at hi ⊢
          exact ih hp.2 j (by omega)

/--
THM-RANK-02: Every adjacent pair in `rank xs` strictly obeys integer basis-point order
with `(scopeRootId, skillId)` tie-breaking, and signed zero quantizes to `0`.
-/
theorem THM_RANK_02 (xs : List RankItem) (hnodup : (xs.map keyOf).Nodup) :
    (∀ i (hi : i + 1 < (rank xs).length), rankLtProp (rank xs)[i] (rank xs)[i + 1]) ∧
    (∀ den : Int, den > 0 → quantizeRationalBps 0 den = 0) :=
  ⟨pairwise_adj (rank_pairwise hnodup), quantize_zero_bps⟩

/--
THM-RANK-03: Shortlist length bound and exact small-catalog preservation.
-/
theorem THM_RANK_03 (xs : List RankItem) (k : Nat) :
    (shortlist xs k).length ≤ min xs.length k ∧
    (xs.length ≤ k → ∀ x, x ∈ xs → x ∈ shortlist xs k) := by
  have hlen : (rank xs).length = xs.length := (rank_perm xs).length_eq
  constructor
  · simp [shortlist, hlen]
    omega
  · intro hle x hx
    unfold shortlist
    have htake : (rank xs).take k = rank xs := List.take_of_length_le (by omega)
    rw [htake]
    exact (rank_perm xs).symm.subset hx


end SkillIssueFormal.Activation
