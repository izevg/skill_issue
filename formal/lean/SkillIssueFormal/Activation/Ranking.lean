import SkillIssueFormal.Activation.Ranking.Modes

namespace SkillIssueFormal.Activation

/-- One concept's occurrences in the five indexed fields of a document. -/
structure FieldCounts where
  name : Nat := 0
  description : Nat := 0
  keywords : Nat := 0
  headings : Nat := 0
  body : Nat := 0
deriving BEq, DecidableEq, Repr

/-- Scoped catalog row carrying precedence, active vs recommendable flags, and token statistics. -/
structure ScopedRow where
  projectVisible : Bool
  active : Bool
  recommendable : Bool
  priority : Nat
  scopeRootId : Nat
  skillId : Nat
  relPath : Nat
  tokenLen : Nat
  muted : Bool
  workflowOnly : Bool
  delivered : Bool
  counts : List FieldCounts
deriving BEq, DecidableEq, Repr

/-- Deterministic precedence comparator (`priority DESC, scopeRootId ASC, relPath ASC`). -/
def winnerBetter (a b : ScopedRow) : Bool :=
  if a.priority > b.priority then true
  else if a.priority < b.priority then false
  else if a.scopeRootId < b.scopeRootId then true
  else if a.scopeRootId > b.scopeRootId then false
  else decide (a.relPath < b.relPath)

/-- Inserts one active visible row into a skillId-sorted winner list, keeping the winning row. -/
def upsertWinner (r : ScopedRow) : List ScopedRow → List ScopedRow
  | [] => [r]
  | w :: ws =>
      if r.skillId = w.skillId then
        (if winnerBetter r w then r else w) :: ws
      else if r.skillId < w.skillId then
        r :: w :: ws
      else
        w :: upsertWinner r ws

/-- Single visible winner population `V` resolved strictly over `projectVisible && active`. -/
def resolveWinners (rows : List ScopedRow) : List ScopedRow :=
  (rows.filter (fun r => r.projectVisible && r.active)).foldl
    (fun acc r => upsertWinner r acc) []

def scopedDocCount (v : List ScopedRow) : Nat := v.length
def scopedTotalTokens (v : List ScopedRow) : Nat := (v.map (·.tokenLen)).sum
def weightedTf (r : ScopedRow) (concept : Nat) : Nat :=
  let f := r.counts[concept]?.getD {}
  8*f.name + 3*f.description + 5*f.keywords + 4*f.headings + f.body

def scopedDf (v : List ScopedRow) (concept : Nat) : Nat :=
  (v.filter (fun r => decide (0 < weightedTf r concept))).length

def eligible (online includeDelivered : Bool) (r : ScopedRow) : Bool :=
  r.active && (!online || r.recommendable) && !r.muted && !r.workflowOnly &&
    (includeDelivered || !r.delivered)

private theorem upsertWinner_mem_skillId {r : ScopedRow} {ws : List ScopedRow} {z : ScopedRow}
    (hz : z ∈ upsertWinner r ws) :
    z.skillId = r.skillId ∨ ∃ y, y ∈ ws ∧ z.skillId = y.skillId := by
  induction ws with
  | nil =>
      simp [upsertWinner] at hz
      left; rw [hz]
  | cons w ws ih =>
      unfold upsertWinner at hz
      split at hz
      case isTrue hEq =>
        rcases List.mem_cons.mp hz with hhead | htail
        · subst hhead
          split
          · left; rfl
          · right; exact ⟨w, List.mem_cons_self .., rfl⟩
        · right; exact ⟨z, List.mem_cons_of_mem w htail, rfl⟩
      case isFalse hNe =>
        split at hz
        case isTrue hLt =>
          rcases List.mem_cons.mp hz with hhead | htail
          · subst hhead; left; rfl
          · right; exact ⟨z, htail, rfl⟩
        case isFalse hGt =>
          rcases List.mem_cons.mp hz with hhead | htail
          · right; exact ⟨w, List.mem_cons_self .., by rw [hhead]⟩
          · rcases ih htail with h1 | ⟨y, hy, h2⟩
            · left; exact h1
            · right; exact ⟨y, List.mem_cons_of_mem w hy, h2⟩

private theorem upsertWinner_sorted {r : ScopedRow} {ws : List ScopedRow}
    (hs : ws.Pairwise (fun a b => a.skillId < b.skillId)) :
    (upsertWinner r ws).Pairwise (fun a b => a.skillId < b.skillId) := by
  induction ws with
  | nil => simp [upsertWinner]
  | cons w ws ih =>
      rw [List.pairwise_cons] at hs
      unfold upsertWinner
      split
      case isTrue hEq =>
        rw [List.pairwise_cons]
        refine ⟨?_, hs.2⟩
        intro z hz
        have hlt := hs.1 z hz
        split <;> omega
      case isFalse hNe =>
        split
        case isTrue hLt =>
          rw [List.pairwise_cons]
          refine ⟨?_, List.pairwise_cons.mpr hs⟩
          intro z hz
          rcases List.mem_cons.mp hz with rfl | hz'
          · exact hLt
          · exact Nat.lt_trans hLt (hs.1 z hz')
        case isFalse hGt =>
          rw [List.pairwise_cons]
          refine ⟨?_, ih hs.2⟩
          intro z hz
          rcases upsertWinner_mem_skillId hz with hzr | ⟨y, hy, hzy⟩
          · omega
          · rw [hzy]; exact hs.1 y hy

private theorem foldl_upsert_sorted (rs init : List ScopedRow)
    (hs : init.Pairwise (fun a b => a.skillId < b.skillId)) :
    (rs.foldl (fun acc r => upsertWinner r acc) init).Pairwise (fun a b => a.skillId < b.skillId) := by
  induction rs generalizing init with
  | nil => exact hs
  | cons r rs ih =>
      exact ih (upsertWinner r init) (upsertWinner_sorted hs)

theorem resolveWinners_sorted (rows : List ScopedRow) :
    (resolveWinners rows).Pairwise (fun a b => a.skillId < b.skillId) :=
  foldl_upsert_sorted _ [] List.Pairwise.nil

private theorem upsertWinner_shadowed_eq {r : ScopedRow} {ws : List ScopedRow}
    (hs : ws.Pairwise (fun a b => a.skillId < b.skillId))
    (hshad : ∃ w, w ∈ ws ∧ w.skillId = r.skillId ∧ winnerBetter r w = false) :
    upsertWinner r ws = ws := by
  induction ws with
  | nil =>
      rcases hshad with ⟨w, hw, _⟩
      cases hw
  | cons w0 ws ih =>
      rw [List.pairwise_cons] at hs
      rcases hshad with ⟨w, hw, hEq, hNotBetter⟩
      rcases List.mem_cons.mp hw with rfl | hw'
      · unfold upsertWinner
        simp [hEq, hNotBetter]
      · have hlt : w0.skillId < r.skillId := by
          have := hs.1 w hw'
          omega
        have hne : ¬ (r.skillId = w0.skillId) := by omega
        have hnlt : ¬ (r.skillId < w0.skillId) := by omega
        unfold upsertWinner
        simp only [hne, ↓reduceIte, hnlt]
        congr 1
        exact ih hs.2 ⟨w, hw', hEq, hNotBetter⟩

private theorem foldl_upsert_shadowed_eq (extra ws : List ScopedRow)
    (hs : ws.Pairwise (fun a b => a.skillId < b.skillId))
    (hshad : ∀ r, r ∈ extra → ∃ w, w ∈ ws ∧ w.skillId = r.skillId ∧ winnerBetter r w = false) :
    extra.foldl (fun acc r => upsertWinner r acc) ws = ws := by
  induction extra with
  | nil => rfl
  | cons r rs ih =>
      simp only [List.foldl_cons]
      have h1 : upsertWinner r ws = ws :=
        upsertWinner_shadowed_eq hs (hshad r (List.mem_cons_self ..))
      rw [h1]
      exact ih (fun x hx => hshad x (List.mem_cons_of_mem r hx))

def slot (r : ScopedRow) := (r.scopeRootId, r.skillId)

private theorem better_spec (x y : ScopedRow) : winnerBetter x y = true ↔
      x.priority > y.priority ∨ (x.priority = y.priority ∧
      (x.scopeRootId < y.scopeRootId ∨
        (x.scopeRootId = y.scopeRootId ∧ x.relPath < y.relPath))) := by
    unfold winnerBetter
    (repeat' split) <;> simp <;> omega

private theorem choose_swap (a b w : ScopedRow) (h : a.scopeRootId ≠ b.scopeRootId) :
    (if winnerBetter a (if winnerBetter b w then b else w) then a
      else (if winnerBetter b w then b else w)) =
    (if winnerBetter b (if winnerBetter a w then a else w) then b
      else (if winnerBetter a w then a else w)) := by
  simp only [better_spec]
  (repeat' split) <;> first | rfl | omega

private theorem upsert_swap (a b : ScopedRow) (hne : slot a ≠ slot b)
    (ws : List ScopedRow) :
    upsertWinner a (upsertWinner b ws) = upsertWinner b (upsertWinner a ws) := by
  have diff : a.scopeRootId ≠ b.scopeRootId ∨ a.skillId ≠ b.skillId := by
    simp [slot] at hne
    omega
  have cmp : a.skillId = b.skillId → (winnerBetter a b = true ↔ ¬winnerBetter b a = true) := by
    simp only [better_spec]
    omega
  induction ws with
  | nil =>
    simp only [upsertWinner]
    by_cases h : a.skillId = b.skillId
    · simp only [h, ↓reduceIte, List.cons.injEq, and_true]
      simp [cmp h]
      cases winnerBetter b a <;> rfl
    · (repeat' split) <;> first | rfl | omega
  | cons w ws ih =>
    by_cases ha : a.skillId = w.skillId
    · by_cases hb : b.skillId = w.skillId
      · have hr : a.scopeRootId ≠ b.scopeRootId := by omega
        have pre : ∀ r : ScopedRow, r.skillId = w.skillId →
            (if winnerBetter r w then r else w).skillId = w.skillId := by
          intro r h
          split <;> simp_all only
        simp only [upsertWinner, ha, hb, pre a ha, pre b hb, ↓reduceIte]
        rw [choose_swap a b w hr]
      · simp only [upsertWinner]
        (repeat' split) <;> simp only [upsertWinner] <;> (repeat' split) <;> first | rfl | omega | grind
    · simp only [upsertWinner]
      (repeat' split) <;> simp only [upsertWinner] <;> (repeat' split) <;> first | rfl | omega | grind

private theorem unique_slot {rows : List ScopedRow} (valid : (rows.map slot).Nodup)
    {a b : ScopedRow} (ha : a ∈ rows) (hb : b ∈ rows) (eq : slot a = slot b) : a = b := by
  induction rows with
  | nil => cases ha
  | cons x xs ih =>
    simp only [List.map_cons, List.nodup_cons] at valid
    rcases List.mem_cons.mp ha with rfl | hax <;> rcases List.mem_cons.mp hb with rfl | hbx
    · rfl
    · exact False.elim (valid.1 (by rw [eq]; exact List.mem_map_of_mem hbx))
    · exact False.elim (valid.1 (by rw [← eq]; exact List.mem_map_of_mem hax))
    · exact ih valid.2 hax hbx

theorem resolveWinners_perm {xs ys : List ScopedRow} (perm : xs.Perm ys)
    (valid : (xs.map slot).Nodup) : resolveWinners xs = resolveWinners ys := by
  unfold resolveWinners
  apply (perm.filter _).foldl_eq'
  intro x hx y hy acc
  by_cases h : slot y = slot x
  · rw [unique_slot valid (List.mem_filter.mp hy).1 (List.mem_filter.mp hx).1 h]
  · exact upsert_swap y x h acc

private theorem appended_noise
    (rows noise : List ScopedRow)
    (hNoise : ∀ n, n ∈ noise →
      n.projectVisible = false ∨ n.active = false ∨
      ∃ w, w ∈ resolveWinners rows ∧ w.skillId = n.skillId ∧ winnerBetter n w = false)
    : resolveWinners (rows ++ noise) = resolveWinners rows := by
    unfold resolveWinners
    rw [List.filter_append, List.foldl_append]
    apply foldl_upsert_shadowed_eq _ _ (resolveWinners_sorted rows)
    intro r hr
    have hmem := List.mem_filter.mp hr
    rcases hNoise r hmem.1 with hvis | hact | hshad
    · simp [hvis] at hmem
    · simp [hact] at hmem
    · exact hshad

def evidence (v : List ScopedRow) (concepts : List Nat) (r : ScopedRow) : List (Nat × Nat) :=
  (concepts.map (fun c => (weightedTf r c, scopedDf v c))).filter (fun e => decide (0 < e.1))

/-- Only the logarithm and request-specific structural bonus are parameters.
    The rational kernel uses the same length floors, saturation and half-up
    normalization as Stage 1. Z3 bounds log values on the Rust fixtures. -/
structure ScoreModel where
  log : Rat → Rat
  bonus : Nat × Nat → Rat

def rawScore (model : ScoreModel) (v : List ScopedRow) (cs : List Nat) (r : ScopedRow) : Rat :=
  let n : Rat := scopedDocCount v
  let avg := max 1 ((scopedTotalTokens v : Rat) / n)
  let norm := (6 / 5 : Rat) * (1 / 4 + 3 / 4 * max 1 (r.tokenLen : Rat) / avg)
  let contribution := fun p : Nat × Nat =>
    let tf : Rat := p.1
    let df : Rat := p.2
    let idf := model.log (1 + (n - df + 1 / 2) / (df + 1 / 2))
    idf * (tf * (11 / 5) / (tf + norm))
  model.bonus (slot r) + ((evidence v cs r).map contribution).sum

def candidates (model : ScoreModel) (v : List ScopedRow) (cs : List Nat)
    (online includeDelivered : Bool) : List Stage1Candidate :=
  let rows := v.filter (eligible online includeDelivered)
  let passThrough := online && decide (rows.length ≤ defaultShortlistMax)
  let score := fun r => if passThrough then 0 else rawScore model v cs r
  let base := (rows.map score).foldl max 1
  rows.map fun r =>
    let ratio := score r / base
    let bps := quantizeRationalBps ratio.num ratio.den
    ⟨⟨r.scopeRootId, r.skillId, bps⟩, decide (0 < score r)⟩

private theorem projected_keys (model : ScoreModel) (v : List ScopedRow) (cs : List Nat)
    (online d : Bool) :
    (candidates model v cs online d).map candKeyOf =
      (v.filter (eligible online d)).map slot := by
  simp [candidates, List.map_map, Function.comp_def, candKeyOf, keyOf, slot]

private theorem projected_modes (rows : List ScopedRow) (model : ScoreModel)
    (cs : List Nat) (online d terms : Bool) (k : Nat) :
    let xs := candidates model (resolveWinners rows) cs online d
    (xs.map candKeyOf).Nodup ∧ ModeGuarantees terms xs k := by
  intro xs
  have uniq : (xs.map candKeyOf).Nodup := by
    unfold xs
    rw [projected_keys, List.nodup_iff_pairwise_ne, List.pairwise_map]
    apply ((resolveWinners_sorted rows).sublist List.filter_sublist).imp
    intro a b h contra
    have eq := congrArg Prod.snd contra
    exact Nat.ne_of_lt h eq
  exact ⟨uniq, THM_RANK_03_MODES terms xs k uniq⟩

/-- THM-RANK-05. Arbitrary interleaving of distinct slots preserves winners,
    per-concept evidence, controlled candidates, and both exact mode contracts. -/
theorem THM_RANK_05_SCOPE_ISOLATION
    (rows noise : List ScopedRow)
    (hNoise : ∀ n, n ∈ noise →
      n.projectVisible = false ∨ n.active = false ∨
      ∃ w, w ∈ resolveWinners rows ∧ w.skillId = n.skillId ∧ winnerBetter n w = false)
    (mixed : List ScopedRow) (perm : mixed.Perm (rows ++ noise))
    (valid : (mixed.map slot).Nodup)
    (model : ScoreModel) (cs : List Nat) (d hasTerms : Bool) (k limit : Nat) :
    let v0 := resolveWinners rows
    let v1 := resolveWinners mixed
    let project := fun v online => candidates model v cs online d
    v1 = v0 ∧
    scopedDocCount v1 = scopedDocCount v0 ∧
    scopedTotalTokens v1 = scopedTotalTokens v0 ∧
    (∀ c, scopedDf v1 c = scopedDf v0 c) ∧
    v1.map (evidence v1 cs) = v0.map (evidence v0 cs) ∧
    (∀ online, v1.filter (eligible online d) = v0.filter (eligible online d) ∧
      project v1 online = project v0 online ∧
      (project v1 online).map candKeyOf = (v0.filter (eligible online d)).map slot ∧
      ((project v1 online).map candKeyOf).Nodup ∧
      ModeGuarantees hasTerms (project v1 online) k) ∧
    selectShortlistOutcome hasTerms (project v1 true) k .onlineSemantic =
      selectShortlistOutcome hasTerms (project v0 true) k .onlineSemantic ∧
    selectShortlistOutcome hasTerms (project v1 false) k (.lexicalPull limit) =
      selectShortlistOutcome hasTerms (project v0 false) k (.lexicalPull limit) ∧
    (∀ w s, w ∈ v0 → w.recommendable = false → s.skillId = w.skillId → s.priority < w.priority →
      resolveWinners (rows ++ [s]) = v0) := by
  intro v0 v1 project
  have hv : v1 = v0 := (resolveWinners_perm perm valid).trans (appended_noise rows noise hNoise)
  rw [hv]
  refine ⟨rfl, rfl, rfl, fun _ => rfl, rfl, ?_, rfl, rfl, ?_⟩
  · intro online
    exact ⟨rfl, rfl, projected_keys model v0 cs online d,
      projected_modes rows model cs online d hasTerms k⟩
  · intro w s hw _ hId hPri
    have hNotBetter : winnerBetter s w = false := by
      unfold winnerBetter
      have h1 : ¬ (s.priority > w.priority) := by omega
      have h2 : s.priority < w.priority := hPri
      simp [h1, h2]
    have hOne : resolveWinners (rows ++ [s]) = resolveWinners rows := by
      unfold resolveWinners
      rw [List.filter_append, List.foldl_append]
      apply foldl_upsert_shadowed_eq _ _ (resolveWinners_sorted rows)
      intro r hr
      have hmem := List.mem_filter.mp hr
      simp at hmem
      rcases hmem with ⟨rfl, _⟩
      exact ⟨w, hw, hId.symm, hNotBetter⟩
    exact hOne

end SkillIssueFormal.Activation
