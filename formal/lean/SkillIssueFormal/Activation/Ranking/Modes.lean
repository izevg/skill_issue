import SkillIssueFormal.Activation.Ranking.Order

namespace SkillIssueFormal.Activation

/-- Stage 1 retrieval modes matching Rust `Stage1Mode` in `shortlist.rs`. -/
inductive Stage1Mode where
  | onlineSemantic
  | lexicalPull (limit : Nat)
deriving BEq, DecidableEq, Repr

/-- Stage 1 candidate carrying positive-hit evidence alongside canonical key & score. -/
structure Stage1Candidate where
  item : RankItem
  hasPositiveHit : Bool
deriving BEq, DecidableEq, Repr

/-- Explicit Stage 1 shortlist outcome matching Rust `ShortlistOutcome` in `shortlist.rs`. -/
inductive ShortlistOutcome where
  | fullPassThrough (items : List Stage1Candidate)
  | shortlisted (items : List Stage1Candidate)
  | lexicalHits (items : List Stage1Candidate)
  | emptyLexical
deriving BEq, DecidableEq, Repr

def candKeyOf (c : Stage1Candidate) : Nat × Nat := keyOf c.item
def candLtProp (a b : Stage1Candidate) : Prop := rankLtProp a.item b.item

def defaultShortlistMax : Nat := 64
def maxShortlistCap : Nat := 128

def clampCap (k : Nat) : Nat :=
  min maxShortlistCap (max 1 k)

def insertCandidate (x : Stage1Candidate) : List Stage1Candidate → List Stage1Candidate
  | [] => [x]
  | y :: ys =>
      if rankLt x.item y.item then x :: y :: ys
      else y :: insertCandidate x ys

def rankCandidates : List Stage1Candidate → List Stage1Candidate
  | [] => []
  | x :: xs => insertCandidate x (rankCandidates xs)

theorem insertCandidate_perm (x : Stage1Candidate) (xs : List Stage1Candidate) :
    (insertCandidate x xs).Perm (x :: xs) := by
  induction xs with
  | nil => simp [insertCandidate]
  | cons y ys ih =>
      unfold insertCandidate
      split
      · exact List.Perm.refl _
      · exact (List.Perm.cons y ih).trans (List.Perm.swap x y ys)

theorem rankCandidates_perm (xs : List Stage1Candidate) :
    (rankCandidates xs).Perm xs := by
  induction xs with
  | nil => simp [rankCandidates]
  | cons x xs ih =>
      exact (insertCandidate_perm x (rankCandidates xs)).trans (List.Perm.cons x ih)

private theorem insertCandidate_pairwise {x : Stage1Candidate} {xs : List Stage1Candidate}
    (hs : xs.Pairwise candLtProp) (huniq : ∀ y, y ∈ xs → candKeyOf x ≠ candKeyOf y) :
    (insertCandidate x xs).Pairwise candLtProp := by
  induction xs with
  | nil => simp [insertCandidate]
  | cons y ys ih =>
      rw [List.pairwise_cons] at hs
      unfold insertCandidate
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
        have hlt_yx : candLtProp y x := by
          have hne : keyOf x.item ≠ keyOf y.item := huniq y (List.mem_cons_self ..)
          rcases rankLtProp_trichotomy hne with hxy | hyx
          · exact False.elim (hnot ((rankLt_iff x.item y.item).mpr hxy))
          · exact hyx
        rw [List.pairwise_cons]
        refine ⟨?_, ih hs.2 (fun z hz => huniq z (List.mem_cons_of_mem y hz))⟩
        intro z hz
        have hzmem : z ∈ x :: ys := (insertCandidate_perm x ys).subset hz
        rcases List.mem_cons.mp hzmem with rfl | hz'
        · exact hlt_yx
        · exact hs.1 z hz'

theorem rankCandidates_pairwise {xs : List Stage1Candidate}
    (hnodup : (xs.map candKeyOf).Nodup) :
    (rankCandidates xs).Pairwise candLtProp := by
  induction xs with
  | nil => simp [rankCandidates]
  | cons x xs ih =>
      simp only [List.map_cons, List.nodup_cons] at hnodup
      refine insertCandidate_pairwise (ih hnodup.2) ?_
      intro y hy hEq
      have hy' : y ∈ xs := (rankCandidates_perm xs).subset hy
      exact hnodup.1 (by rw [hEq]; exact List.mem_map_of_mem (f := candKeyOf) hy')

/-- Exact model of Rust `select_shortlist` branches in `shortlist.rs`. -/
def selectShortlistOutcome
    (hasTerms : Bool)
    (xs : List Stage1Candidate)
    (shortlistMax : Nat)
    (mode : Stage1Mode) : ShortlistOutcome :=
  match mode with
  | .onlineSemantic =>
      if xs.length ≤ defaultShortlistMax then
        .fullPassThrough (rankCandidates xs)
      else if !hasTerms then
        .emptyLexical
      else
        let ranked := rankCandidates (xs.filter (·.hasPositiveHit))
        if ranked.isEmpty then .emptyLexical
        else .shortlisted (ranked.take (clampCap shortlistMax))
  | .lexicalPull limit =>
      if !hasTerms then
        .emptyLexical
      else
        let ranked := rankCandidates (xs.filter (·.hasPositiveHit))
        if ranked.isEmpty then .emptyLexical
        else .lexicalHits (ranked.take limit)

/--
THM-RANK-03-MODES: Exact verification of all Rust `select_shortlist` branches:
1. Online `|C| ≤ 64` returns `fullPassThrough` of all canonically ordered candidates regardless of
   `shortlistMax` (including `k = 1`), `hasTerms`, or zero lexical hits.
2. Online `|C| > 64` returns `emptyLexical` on empty terms or zero positive hits; otherwise returns
   `shortlisted` with exact prefix equality, exact length `min pos.length (clampCap k)`, canonical
   pairwise order, and all-positive membership.
3. Lexical pull returns `emptyLexical` on empty terms or zero positive hits; otherwise returns
   `lexicalHits` with exact prefix equality, exact length `min pos.length limit`, canonical
   pairwise order, and all-positive membership.
-/
def ModeGuarantees (hasTerms : Bool) (xs : List Stage1Candidate) (k : Nat) : Prop :=
    let pos := xs.filter (·.hasPositiveHit)
    (xs.length ≤ defaultShortlistMax →
      selectShortlistOutcome hasTerms xs k .onlineSemantic = .fullPassThrough (rankCandidates xs) ∧
      (rankCandidates xs).length = xs.length ∧
      (rankCandidates xs).Pairwise candLtProp ∧
      ∀ x, x ∈ xs ↔ x ∈ rankCandidates xs) ∧
    (xs.length > defaultShortlistMax →
      ((hasTerms = false ∨ pos = []) →
        selectShortlistOutcome hasTerms xs k .onlineSemantic = .emptyLexical) ∧
      (hasTerms = true → pos ≠ [] →
        let out := (rankCandidates pos).take (clampCap k)
        selectShortlistOutcome hasTerms xs k .onlineSemantic = .shortlisted out ∧
        out.length = min pos.length (clampCap k) ∧
        clampCap k ≤ maxShortlistCap ∧
        out.Pairwise candLtProp ∧
        ∀ x, x ∈ out → x.hasPositiveHit = true)) ∧
    (∀ limit,
      ((hasTerms = false ∨ pos = []) →
        selectShortlistOutcome hasTerms xs k (.lexicalPull limit) = .emptyLexical) ∧
      (hasTerms = true → pos ≠ [] →
        let out := (rankCandidates pos).take limit
        selectShortlistOutcome hasTerms xs k (.lexicalPull limit) = .lexicalHits out ∧
        out.length = min pos.length limit ∧
        out.Pairwise candLtProp ∧
        ∀ x, x ∈ out → x.hasPositiveHit = true))

theorem THM_RANK_03_MODES
    (hasTerms : Bool) (xs : List Stage1Candidate) (k : Nat)
    (hnodup : (xs.map candKeyOf).Nodup) : ModeGuarantees hasTerms xs k := by
  unfold ModeGuarantees
  intro pos
  have hpos_nodup : (pos.map candKeyOf).Nodup :=
    hnodup.sublist (List.Sublist.map candKeyOf (List.filter_sublist))
  have hpos_perm : (rankCandidates pos).Perm pos := rankCandidates_perm pos
  have hpos_len : (rankCandidates pos).length = pos.length := hpos_perm.length_eq
  have hpos_pw : (rankCandidates pos).Pairwise candLtProp := rankCandidates_pairwise hpos_nodup
  refine ⟨?_, ?_, ?_⟩
  · intro hle
    have hp := rankCandidates_perm xs
    refine ⟨?_, hp.length_eq, rankCandidates_pairwise hnodup, fun x => hp.symm.mem_iff⟩
    simp [selectShortlistOutcome, hle]
  · intro hgt
    have hnot : ¬ (xs.length ≤ defaultShortlistMax) := by omega
    refine ⟨?_, ?_⟩
    · intro hempty
      rcases hempty with hfalse | hnil
      · simp [selectShortlistOutcome, hnot, hfalse]
      · have hrnil : rankCandidates pos = [] := by
          rw [hnil]; rfl
        simp [selectShortlistOutcome, hnot, pos, hrnil]
    · intro htrue hne
      have hrne : (rankCandidates pos).isEmpty = false := by
        cases h : rankCandidates pos with
        | nil =>
            have hzero : pos.length = 0 := by rw [← hpos_len, h]; rfl
            exact False.elim (hne (List.eq_nil_of_length_eq_zero hzero))
        | cons _ _ => rfl
      refine ⟨?_, ?_, ?_, ?_, ?_⟩
      · simp [selectShortlistOutcome, hnot, htrue, pos, hrne]
      · simp [List.length_take, hpos_len]
        omega
      · unfold clampCap maxShortlistCap
        omega
      · exact hpos_pw.sublist (List.take_sublist _ _)
      · intro x hx
        have hmem : x ∈ rankCandidates pos := List.mem_of_mem_take hx
        have hfilt : x ∈ pos := hpos_perm.subset hmem
        exact (List.mem_filter.mp hfilt).2
  · intro limit
    refine ⟨?_, ?_⟩
    · intro hempty
      rcases hempty with hfalse | hnil
      · simp [selectShortlistOutcome, hfalse]
      · have hrnil : rankCandidates pos = [] := by
          rw [hnil]; rfl
        simp [selectShortlistOutcome, pos, hrnil]
    · intro htrue hne
      have hrne : (rankCandidates pos).isEmpty = false := by
        cases h : rankCandidates pos with
        | nil =>
            have hzero : pos.length = 0 := by rw [← hpos_len, h]; rfl
            exact False.elim (hne (List.eq_nil_of_length_eq_zero hzero))
        | cons _ _ => rfl
      refine ⟨?_, ?_, ?_, ?_⟩
      · simp [selectShortlistOutcome, htrue, pos, hrne]
      · simp [List.length_take, hpos_len]
        omega
      · exact hpos_pw.sublist (List.take_sublist _ _)
      · intro x hx
        have hmem : x ∈ rankCandidates pos := List.mem_of_mem_take hx
        have hfilt : x ∈ pos := hpos_perm.subset hmem
        exact (List.mem_filter.mp hfilt).2


end SkillIssueFormal.Activation
