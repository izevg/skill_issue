/-!
Atomic idempotent config patching with validated key uniqueness, parent-child container
ownership (only actually created containers recorded, removed only when empty via a
fixed-point pass), and exact Present/Absent guarded replacement transactions.
Covers THM-PATCH-01, THM-PATCH-02, THM-PATCH-03, THM-PATCH-04, THM-PATCH-05.
Matches docs/specs/core/activation-and-formal-invariants.md section 5.
-/

namespace SkillIssueFormal.Safety

abbrev ContainerPath := List String

structure Entry where
  key : String
  payload : String
deriving BEq, DecidableEq, Repr

structure ScopedEntry where
  container : ContainerPath
  entry : Entry
deriving BEq, DecidableEq, Repr

structure Doc where
  entries : List ScopedEntry
  existingContainers : List ContainerPath
deriving BEq, DecidableEq, Repr

structure Ownership where
  targetContainer : ContainerPath
  ownedKeys : List String
  createdContainers : List ContainerPath
deriving BEq, DecidableEq, Repr

/-- Validated patch specification: duplicate keys in the target container are rejected
during planning (`planPatch`), so `hNodup` holds for every constructed `PatchSpec`. -/
structure PatchSpec where
  targetContainer : ContainerPath
  entries : List Entry
  containers : List ContainerPath
  hNodup : (entries.map (·.key)).Nodup

def planPatch (targetContainer : ContainerPath) (rawEntries : List Entry)
    (containers : List ContainerPath) : Option PatchSpec :=
  if h : (rawEntries.map (·.key)).Nodup then
    some { targetContainer := targetContainer
           entries := rawEntries
           containers := containers
           hNodup := h }
  else
    none

def upsertScopedEntry (container : ContainerPath) (e : Entry) : List ScopedEntry → List ScopedEntry
  | [] => [{ container := container, entry := e }]
  | x :: xs =>
      if x.container = container ∧ x.entry.key = e.key then
        { container := container, entry := e } :: xs
      else
        x :: upsertScopedEntry container e xs

def applyEntries (container : ContainerPath) (patch : List Entry)
    (entries : List ScopedEntry) : List ScopedEntry :=
  patch.foldl (fun acc e => upsertScopedEntry container e acc) entries

def addContainerIfAbsent (c : ContainerPath) (cs : List ContainerPath) : List ContainerPath :=
  if cs.contains c then cs else cs ++ [c]

def applyContainers (add : List ContainerPath) (cs : List ContainerPath) : List ContainerPath :=
  add.foldl (fun acc c => addContainerIfAbsent c acc) cs

/-- Compute ONLY the containers actually newly created (not already present in `existing`). -/
def newlyCreatedContainers (requested existing : List ContainerPath) : List ContainerPath :=
  (requested.filter (fun c => !existing.contains c)).eraseDups

/-- Apply a validated patch, returning both the updated document AND the exact ownership
record listing only newly created containers (never reused pre-existing containers). -/
def applyPatch (spec : PatchSpec) (doc : Doc) : Doc × Ownership :=
  let created := newlyCreatedContainers spec.containers doc.existingContainers
  let doc' : Doc :=
    { entries := applyEntries spec.targetContainer spec.entries doc.entries
      existingContainers := applyContainers spec.containers doc.existingContainers }
  let own : Ownership :=
    { targetContainer := spec.targetContainer
      ownedKeys := spec.entries.map (·.key)
      createdContainers := created }
  (doc', own)

def isStrictPrefix (parent child : ContainerPath) : Bool :=
  parent.isPrefixOf child && decide (parent ≠ child)

/-- A container is empty iff no entry resides in it and no remaining container is a strict child. -/
def isContainerEmpty (entries : List ScopedEntry) (existing : List ContainerPath)
    (c : ContainerPath) : Bool :=
  entries.all (fun se => decide (se.container ≠ c)) &&
  existing.all (fun other => !isStrictPrefix c other)

/-- Remove created containers to a true fixed point (only empty containers are removed;
terminates strictly because each recursive step removes at least one element of `existing`). -/
def removeEmptyCreated (entries : List ScopedEntry) (created : List ContainerPath)
    (existing : List ContainerPath) : List ContainerPath :=
  match created.find? (fun c => existing.contains c && isContainerEmpty entries existing c) with
  | none => existing
  | some c =>
      if _h : c ∈ existing then
        removeEmptyCreated entries created (existing.erase c)
      else
        existing
termination_by existing.length
decreasing_by
  have hlen : (existing.erase c).length = existing.length - 1 := List.length_erase_of_mem _h
  have hpos : existing.length > 0 := List.length_pos_of_mem _h
  omega

/-- Unpatch owned entries in `own.targetContainer`, then remove recorded created containers
only when empty (preserving reused containers and any container with foreign contents). -/
def unpatch (own : Ownership) (doc : Doc) : Doc :=
  let entries' := doc.entries.filter (fun se =>
    !(se.container = own.targetContainer && own.ownedKeys.contains se.entry.key))
  let existing' := removeEmptyCreated entries' own.createdContainers doc.existingContainers
  { entries := entries', existingContainers := existing' }

private def isFirstScopedEntry (container : ContainerPath) (e : Entry) : List ScopedEntry → Prop
  | [] => False
  | x :: xs =>
      (x.container = container ∧ x.entry.key = e.key ∧ x = { container := container, entry := e }) ∨
      ((x.container ≠ container ∨ x.entry.key ≠ e.key) ∧ isFirstScopedEntry container e xs)

private theorem isFirst_upsert_self (c : ContainerPath) (e : Entry) (xs : List ScopedEntry) :
    isFirstScopedEntry c e (upsertScopedEntry c e xs) := by
  induction xs with
  | nil => exact Or.inl ⟨rfl, rfl, rfl⟩
  | cons x xs ih =>
      unfold upsertScopedEntry
      by_cases hm : x.container = c ∧ x.entry.key = e.key
      · simp only [hm]; exact Or.inl ⟨rfl, rfl, rfl⟩
      · simp only [hm, ↓reduceIte]
        have hor : x.container ≠ c ∨ x.entry.key ≠ e.key := by
          by_cases hc : x.container = c
          · exact Or.inr (fun hk => hm ⟨hc, hk⟩)
          · exact Or.inl hc
        exact Or.inr ⟨hor, ih⟩

private theorem isFirst_upsert_ne {c : ContainerPath} {e e' : Entry} (hne : e'.key ≠ e.key)
    {xs : List ScopedEntry} (hf : isFirstScopedEntry c e xs) :
    isFirstScopedEntry c e (upsertScopedEntry c e' xs) := by
  induction xs with
  | nil => exact False.elim hf
  | cons x xs ih =>
      unfold upsertScopedEntry
      rcases hf with ⟨hc, hk, rfl⟩ | ⟨hor, hrest⟩
      · have hne' : e.key ≠ e'.key := Ne.symm hne
        simp only [hne', and_false, ↓reduceIte]
        exact Or.inl ⟨rfl, rfl, rfl⟩
      · by_cases hm : x.container = c ∧ x.entry.key = e'.key
        · simp only [hm]
          exact Or.inr ⟨Or.inr (fun hk => hne hk), hrest⟩
        · simp only [hm, ↓reduceIte]
          exact Or.inr ⟨hor, ih hrest⟩

private theorem upsert_eq_self_of_isFirst {c : ContainerPath} {e : Entry} {xs : List ScopedEntry}
    (hf : isFirstScopedEntry c e xs) : upsertScopedEntry c e xs = xs := by
  induction xs with
  | nil => exact False.elim hf
  | cons x xs ih =>
      unfold upsertScopedEntry
      rcases hf with ⟨_, _, rfl⟩ | ⟨hor, hrest⟩
      · simp
      · have hnot : ¬ (x.container = c ∧ x.entry.key = e.key) := by
          intro ⟨hc, hk⟩
          rcases hor with h | h
          · exact h hc
          · exact h hk
        simp only [hnot, ↓reduceIte, ih hrest]

private theorem isFirst_applyEntries_of_mem (c : ContainerPath) {patch : List Entry}
    (hnodup : (patch.map (·.key)).Nodup) (xs : List ScopedEntry) :
    ∀ e ∈ patch, isFirstScopedEntry c e (applyEntries c patch xs) := by
  induction patch generalizing xs with
  | nil => intro e he; cases he
  | cons p ps ih =>
      simp only [List.map_cons, List.nodup_cons] at hnodup
      intro e he
      rcases List.mem_cons.mp he with rfl | he'
      · change isFirstScopedEntry c e (applyEntries c ps (upsertScopedEntry c e xs))
        have hpres : ∀ (qs : List Entry) (ys : List ScopedEntry),
            e.key ∉ qs.map (·.key) → isFirstScopedEntry c e ys →
            isFirstScopedEntry c e (applyEntries c qs ys) := by
          intro qs
          induction qs with
          | nil => intro ys _ h; exact h
          | cons q qs ihq =>
              intro ys hnot h
              simp only [List.map_cons, List.mem_cons, not_or] at hnot
              exact ihq (upsertScopedEntry c q ys) hnot.2 (isFirst_upsert_ne (Ne.symm hnot.1) h)
        exact hpres ps (upsertScopedEntry c e xs) hnodup.1 (isFirst_upsert_self c e xs)
      · exact ih hnodup.2 (upsertScopedEntry c p xs) e he'

private theorem applyEntries_eq_self (c : ContainerPath) (patch : List Entry) (xs : List ScopedEntry)
    (hall : ∀ e ∈ patch, isFirstScopedEntry c e xs) :
    applyEntries c patch xs = xs := by
  induction patch with
  | nil => rfl
  | cons p ps ih =>
      change applyEntries c ps (upsertScopedEntry c p xs) = xs
      rw [upsert_eq_self_of_isFirst (hall p (List.mem_cons_self ..))]
      exact ih (fun e he => hall e (List.mem_cons_of_mem p he))

private theorem applyEntries_idem (c : ContainerPath) {patch : List Entry}
    (hnodup : (patch.map (·.key)).Nodup) (xs : List ScopedEntry) :
    applyEntries c patch (applyEntries c patch xs) = applyEntries c patch xs :=
  applyEntries_eq_self c patch (applyEntries c patch xs) (isFirst_applyEntries_of_mem c hnodup xs)

private theorem mem_addContainer (c x : ContainerPath) (cs : List ContainerPath) :
    x ∈ cs ∨ x = c → x ∈ addContainerIfAbsent c cs := by
  unfold addContainerIfAbsent
  intro h
  by_cases hc : c ∈ cs
  · simp only [hc, List.contains_eq_mem, decide_true, ↓reduceIte]
    rcases h with hx | rfl <;> assumption
  · simp only [hc, List.contains_eq_mem, decide_false, Bool.false_eq_true, ↓reduceIte,
               List.mem_append, List.mem_singleton]
    exact h

private theorem addContainer_eq_self {c : ContainerPath} {cs : List ContainerPath} (hc : c ∈ cs) :
    addContainerIfAbsent c cs = cs := by
  unfold addContainerIfAbsent; simp [hc]

private theorem applyContainers_mem (add cs : List ContainerPath) :
    (∀ x ∈ cs, x ∈ applyContainers add cs) ∧ (∀ c ∈ add, c ∈ applyContainers add cs) := by
  induction add generalizing cs with
  | nil => exact ⟨fun _ hx => hx, fun _ hc => by cases hc⟩
  | cons a rest ih =>
      have hsub := ih (addContainerIfAbsent a cs)
      constructor
      · intro x hx
        exact hsub.1 x (mem_addContainer a x cs (Or.inl hx))
      · intro c hc
        rcases List.mem_cons.mp hc with rfl | hc'
        · exact hsub.1 c (mem_addContainer c c cs (Or.inr rfl))
        · exact hsub.2 c hc'

private theorem applyContainers_eq_self (add cs : List ContainerPath)
    (hall : ∀ c ∈ add, c ∈ cs) : applyContainers add cs = cs := by
  induction add with
  | nil => rfl
  | cons a rest ih =>
      change applyContainers rest (addContainerIfAbsent a cs) = cs
      rw [addContainer_eq_self (hall a (List.mem_cons_self ..))]
      exact ih (fun c hc => hall c (List.mem_cons_of_mem a hc))

private theorem applyContainers_idem (add cs : List ContainerPath) :
    applyContainers add (applyContainers add cs) = applyContainers add cs :=
  applyContainers_eq_self add (applyContainers add cs) (applyContainers_mem add cs).2

/--
THM-PATCH-01: Applying any accepted `PatchSpec` twice equals applying it once, with NO
extra uniqueness hypothesis required (guaranteed by `planPatch` / `PatchSpec.hNodup`).
-/
theorem THM_PATCH_01 (spec : PatchSpec) (doc : Doc) :
    (applyPatch spec (applyPatch spec doc).1).1 = (applyPatch spec doc).1 := by
  unfold applyPatch
  simp only [applyEntries_idem spec.targetContainer spec.hNodup, applyContainers_idem]

private theorem removeEmptyCreated_fixed (entries : List ScopedEntry)
    (created existing : List ContainerPath) :
    removeEmptyCreated entries created (removeEmptyCreated entries created existing) =
    removeEmptyCreated entries created existing := by
  have hstep : removeEmptyCreated entries created existing =
      match created.find? (fun c => existing.contains c && isContainerEmpty entries existing c) with
      | none => existing
      | some c =>
          if _h : c ∈ existing then removeEmptyCreated entries created (existing.erase c)
          else existing := by
    rw [removeEmptyCreated]
  cases hf : created.find? (fun c => existing.contains c && isContainerEmpty entries existing c) with
  | none =>
      rw [hstep, hf]
      dsimp only
      rw [removeEmptyCreated, hf]
  | some c =>
      have hmem : c ∈ existing := by
        have h := List.find?_some hf
        simp only [Bool.and_eq_true, List.contains_eq_mem, decide_eq_true_eq] at h
        exact h.1
      rw [hstep, hf]
      simp only [hmem, ↓reduceDIte]
      have _dec : (existing.erase c).length < existing.length := by
        rw [List.length_erase_of_mem hmem]
        have := List.length_pos_of_mem hmem
        omega
      exact removeEmptyCreated_fixed entries created (existing.erase c)
termination_by existing.length

/--
THM-PATCH-02: Unpatching twice with the same ownership record equals unpatching once.
-/
theorem THM_PATCH_02 (own : Ownership) (doc : Doc) :
    unpatch own (unpatch own doc) = unpatch own doc := by
  unfold unpatch
  simp only [List.filter_filter, Bool.and_self, removeEmptyCreated_fixed]

private theorem erase_preserves_ne {α : Type} [BEq α] [LawfulBEq α]
    {xs : List α} {c x : α} (hne : x ≠ c) (hmem : x ∈ xs) : x ∈ xs.erase c := by
  induction xs with
  | nil => cases hmem
  | cons y ys ih =>
      simp only [List.erase_cons]
      by_cases hy : y = c
      · subst hy
        rcases List.mem_cons.mp hmem with rfl | hrest
        · exact absurd rfl hne
        · simpa using hrest
      · have hbeq : (y == c) = false := by simp [hy]
        simp only [hbeq, Bool.false_eq_true, ↓reduceIte, List.mem_cons]
        rcases List.mem_cons.mp hmem with rfl | hrest
        · exact Or.inl rfl
        · exact Or.inr (ih hrest)

private theorem removeEmptyCreated_preserves_unlisted (entries : List ScopedEntry)
    (created existing : List ContainerPath) (x : ContainerPath)
    (hnot : x ∉ created) (hmem : x ∈ existing) :
    x ∈ removeEmptyCreated entries created existing := by
  rw [removeEmptyCreated]
  cases hf : created.find? (fun c => existing.contains c && isContainerEmpty entries existing c) with
  | none => exact hmem
  | some c =>
      have hcmem : c ∈ created := List.mem_of_find?_eq_some hf
      have hex : c ∈ existing := by
        have h := List.find?_some hf
        simp only [Bool.and_eq_true, List.contains_eq_mem, decide_eq_true_eq] at h
        exact h.1
      simp only [hex, ↓reduceDIte]
      have hne : x ≠ c := fun h => hnot (h ▸ hcmem)
      have _dec : (existing.erase c).length < existing.length := by
        rw [List.length_erase_of_mem hex]
        have := List.length_pos_of_mem hex
        omega
      exact removeEmptyCreated_preserves_unlisted entries created (existing.erase c) x hnot
        (erase_preserves_ne hne hmem)
termination_by existing.length

private theorem removeEmptyCreated_preserves_with_entry (entries : List ScopedEntry)
    (created existing : List ContainerPath) (x : ContainerPath)
    (hhas : ∃ se ∈ entries, se.container = x) (hmem : x ∈ existing) :
    x ∈ removeEmptyCreated entries created existing := by
  rw [removeEmptyCreated]
  cases hf : created.find? (fun c => existing.contains c && isContainerEmpty entries existing c) with
  | none => exact hmem
  | some c =>
      have hpred := List.find?_some hf
      simp only [Bool.and_eq_true, List.contains_eq_mem, decide_eq_true_eq] at hpred
      simp only [hpred.1, ↓reduceDIte]
      have hne : x ≠ c := by
        intro heq; subst heq
        rcases hhas with ⟨se, hse, hsc⟩
        unfold isContainerEmpty at hpred
        simp only [Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq] at hpred
        exact hpred.2.1 se hse hsc
      have _dec : (existing.erase c).length < existing.length := by
        rw [List.length_erase_of_mem hpred.1]
        have := List.length_pos_of_mem hpred.1
        omega
      exact removeEmptyCreated_preserves_with_entry entries created (existing.erase c) x hhas
        (erase_preserves_ne hne hmem)
termination_by existing.length

private theorem filter_upsert_foreign (target : ContainerPath) (e : Entry) (keys : List String)
    (hin : e.key ∈ keys) (xs : List ScopedEntry) :
    (upsertScopedEntry target e xs).filter
      (fun se => !(se.container = target && keys.contains se.entry.key)) =
    xs.filter
      (fun se => !(se.container = target && keys.contains se.entry.key)) := by
  induction xs with
  | nil => simp [upsertScopedEntry, hin]
  | cons x xs ih =>
      unfold upsertScopedEntry
      by_cases hm : x.container = target ∧ x.entry.key = e.key
      · simp [hm.1, hm.2, hin]
      · simp only [hm, ↓reduceIte, List.filter_cons, ih]

private theorem filter_applyEntries_foreign (target : ContainerPath) (patch : List Entry)
    (keys : List String) (hsub : ∀ e, e ∈ patch → e.key ∈ keys) (xs : List ScopedEntry) :
    (applyEntries target patch xs).filter
      (fun se => !(se.container = target && keys.contains se.entry.key)) =
    xs.filter
      (fun se => !(se.container = target && keys.contains se.entry.key)) := by
  induction patch generalizing xs with
  | nil => rfl
  | cons p ps ih =>
      change (applyEntries target ps (upsertScopedEntry target p xs)).filter _ = xs.filter _
      rw [ih (fun e he => hsub e (List.mem_cons_of_mem p he))]
      exact filter_upsert_foreign target p keys (hsub p (List.mem_cons_self ..)) xs

/--
THM-PATCH-03: Patch and unpatch preserve:
- all foreign entries, payloads, and relative order;
- all originally pre-existing (reused) containers (never added to `own.createdContainers`);
- all recorded created containers that still hold a foreign entry.
-/
theorem THM_PATCH_03 (spec : PatchSpec) (doc : Doc) :
    let (doc', own) := applyPatch spec doc
    let isForeign (se : ScopedEntry) : Bool :=
      !(se.container = own.targetContainer && own.ownedKeys.contains se.entry.key)
    doc'.entries.filter isForeign = doc.entries.filter isForeign ∧
    (unpatch own doc').entries.filter isForeign = doc.entries.filter isForeign ∧
    (∀ c ∈ doc.existingContainers, c ∉ own.createdContainers) ∧
    (∀ c ∈ doc.existingContainers, c ∈ (unpatch own doc').existingContainers) ∧
    (∀ c ∈ doc'.existingContainers,
      (∃ se ∈ doc'.entries, isForeign se = true ∧ se.container = c) →
      c ∈ (unpatch own doc').existingContainers) := by
  dsimp only [applyPatch]
  have hent := filter_applyEntries_foreign spec.targetContainer spec.entries
    (spec.entries.map (·.key)) (fun e he => List.mem_map_of_mem (f := (·.key)) he) doc.entries
  refine ⟨hent, ?_, ?_, ?_, ?_⟩
  · unfold unpatch
    simp only [List.filter_filter, Bool.and_self]
    exact hent
  · intro c hc hnew
    unfold newlyCreatedContainers at hnew
    have hmem : c ∈ spec.containers.filter (fun x => !doc.existingContainers.contains x) :=
      List.mem_eraseDups.mp hnew
    simp [hc] at hmem
  · intro c hc
    unfold unpatch
    have hnot : c ∉ newlyCreatedContainers spec.containers doc.existingContainers := by
      intro hnew
      unfold newlyCreatedContainers at hnew
      have hmem := List.mem_eraseDups.mp hnew
      simp [hc] at hmem
    have hmem' : c ∈ applyContainers spec.containers doc.existingContainers :=
      (applyContainers_mem spec.containers doc.existingContainers).1 c hc
    exact removeEmptyCreated_preserves_unlisted _ _ _ c hnot hmem'
  · intro c hc ⟨se, hse, hfor, hsc⟩
    unfold unpatch
    have hse' : se ∈ (applyEntries spec.targetContainer spec.entries doc.entries).filter
        (fun x => !(x.container = spec.targetContainer && (spec.entries.map (·.key)).contains x.entry.key)) := by
      exact List.mem_filter.mpr ⟨hse, hfor⟩
    exact removeEmptyCreated_preserves_with_entry _ _ _ c ⟨se, hse', hsc⟩ hc

private theorem isPrefixOf_strict_len {a b : ContainerPath}
    (hp : a.isPrefixOf b = true) (hne : a ≠ b) : a.length < b.length := by
  induction a generalizing b with
  | nil =>
      cases b with
      | nil => exact absurd rfl hne
      | cons _ _ => simp
  | cons x xs ih =>
      cases b with
      | nil => simp [List.isPrefixOf] at hp
      | cons y ys =>
          simp only [List.isPrefixOf, Bool.and_eq_true, beq_iff_eq] at hp
          have hrest : xs ≠ ys := fun h => hne (by rw [hp.1, h])
          have := ih hp.2 hrest
          simp; omega

private theorem removeEmptyCreated_subset (entries : List ScopedEntry)
    (created existing : List ContainerPath) :
    ∀ x, x ∈ removeEmptyCreated entries created existing → x ∈ existing := by
  rw [removeEmptyCreated]
  cases hf : created.find? (fun c => existing.contains c && isContainerEmpty entries existing c) with
  | none => intro x hx; exact hx
  | some c =>
      have hpred := List.find?_some hf
      simp only [Bool.and_eq_true, List.contains_eq_mem, decide_eq_true_eq] at hpred
      simp only [hpred.1, ↓reduceDIte]
      have _dec : (existing.erase c).length < existing.length := by
        rw [List.length_erase_of_mem hpred.1]
        have := List.length_pos_of_mem hpred.1
        omega
      intro x hx
      exact List.mem_of_mem_erase (removeEmptyCreated_subset entries created (existing.erase c) x hx)
termination_by existing.length

private theorem removeEmptyCreated_empty_no_created_left (entries : List ScopedEntry)
    (created existing : List ContainerPath) (c : ContainerPath)
    (hc : c ∈ created) (hrem : c ∈ removeEmptyCreated entries created existing) :
    isContainerEmpty entries (removeEmptyCreated entries created existing) c = false := by
  have hstep_eq : removeEmptyCreated entries created existing =
      match created.find? (fun x => existing.contains x && isContainerEmpty entries existing x) with
      | none => existing
      | some d =>
          if _h : d ∈ existing then removeEmptyCreated entries created (existing.erase d)
          else existing := by
    rw [removeEmptyCreated]
  cases hf : created.find? (fun x => existing.contains x && isContainerEmpty entries existing x) with
  | none =>
      rw [hstep_eq, hf] at hrem ⊢
      have hnone := List.find?_eq_none.mp hf c hc
      simp only [hrem, List.contains_eq_mem, decide_true, Bool.true_and,
                 Bool.not_eq_true] at hnone
      exact hnone
  | some d =>
      have hpred := List.find?_some hf
      simp only [Bool.and_eq_true, List.contains_eq_mem, decide_eq_true_eq] at hpred
      rw [hstep_eq, hf] at hrem ⊢
      simp only [hpred.1, ↓reduceDIte] at hrem ⊢
      have _dec : (existing.erase d).length < existing.length := by
        rw [List.length_erase_of_mem hpred.1]
        have := List.length_pos_of_mem hpred.1
        omega
      exact removeEmptyCreated_empty_no_created_left entries created (existing.erase d) c hc hrem
termination_by existing.length

private theorem erase_preserves_order_and_mem {α : Type} [BEq α] [LawfulBEq α]
    (a : α) (xs : List α) (hnot : a ∉ xs) : (xs ++ [a]).erase a = xs := by
  induction xs with
  | nil => simp
  | cons x xs ih =>
      simp only [List.mem_cons, not_or] at hnot
      have hbeq : (x == a) = false := by simp [Ne.symm hnot.1]
      simp [hbeq, ih hnot.2]

/--
THM-PATCH-04: Using the exact `own` returned by `applyPatch spec doc` (NO container
disjointness assumption needed — reused containers like `hooks` are automatically preserved),
when `doc` has no initially owned keys in `spec.targetContainer` and no newly created
container is a strict prefix of any originally existing container, `unpatch` restores `doc`'s
exact entries and container set (with every reused container kept intact!).
-/
theorem THM_PATCH_04 (spec : PatchSpec) (doc : Doc)
    (hkeys : ∀ se ∈ doc.entries, se.container = spec.targetContainer →
      se.entry.key ∉ spec.entries.map (·.key))
    (hnoNewParent : ∀ c ∈ newlyCreatedContainers spec.containers doc.existingContainers,
      ∀ e ∈ doc.existingContainers, isStrictPrefix c e = false)
    (hnoNewEntry : ∀ c ∈ newlyCreatedContainers spec.containers doc.existingContainers,
      ∀ se ∈ doc.entries, se.container ≠ c) :
    let (doc', own) := applyPatch spec doc
    let restored := unpatch own doc'
    restored.entries = doc.entries ∧
    (∀ c, c ∈ restored.existingContainers ↔ c ∈ doc.existingContainers) := by
  dsimp only [applyPatch, unpatch]
  have hent := filter_applyEntries_foreign spec.targetContainer spec.entries
    (spec.entries.map (·.key)) (fun e he => List.mem_map_of_mem (f := (·.key)) he) doc.entries
  have hent_id : doc.entries.filter
      (fun se => !(se.container = spec.targetContainer && (spec.entries.map (·.key)).contains se.entry.key)) =
      doc.entries := by
    apply List.filter_eq_self.mpr
    intro se hse
    by_cases hc : se.container = spec.targetContainer
    · simp [hc, hkeys se hse hc]
    · simp [hc]
  have hent_eq : (applyEntries spec.targetContainer spec.entries doc.entries).filter
      (fun se => !(se.container = spec.targetContainer && (spec.entries.map (·.key)).contains se.entry.key)) =
      doc.entries := by
    rw [hent, hent_id]
  rw [hent_eq]
  refine ⟨rfl, ?_⟩
  let created := newlyCreatedContainers spec.containers doc.existingContainers
  let after := removeEmptyCreated doc.entries created (applyContainers spec.containers doc.existingContainers)
  have hmem_add : ∀ x, x ∈ applyContainers spec.containers doc.existingContainers ↔
      x ∈ doc.existingContainers ∨ x ∈ created := by
    intro x
    have h1 := applyContainers_mem spec.containers doc.existingContainers
    constructor
    · intro hx
      have hfold : ∀ (add cs : List ContainerPath),
          x ∈ applyContainers add cs → x ∈ cs ∨ x ∈ add := by
        intro add
        induction add with
        | nil => intro cs h; exact Or.inl h
        | cons a rest ih =>
            intro cs h
            rcases ih (addContainerIfAbsent a cs) h with h' | hr
            · unfold addContainerIfAbsent at h'
              by_cases ha : a ∈ cs
              · simp [ha] at h'; exact Or.inl h'
              · simp [ha] at h'
                rcases h' with hcs | heq
                · exact Or.inl hcs
                · exact Or.inr (List.mem_cons.mpr (Or.inl heq))
            · exact Or.inr (List.mem_cons_of_mem a hr)
      rcases hfold spec.containers doc.existingContainers hx with hdoc | hspec
      · exact Or.inl hdoc
      · by_cases hdoc : x ∈ doc.existingContainers
        · exact Or.inl hdoc
        · right
          unfold created newlyCreatedContainers
          exact (List.mem_eraseDups.mpr (List.mem_filter.mpr ⟨hspec, by simp [hdoc]⟩))
    · rintro (hdoc | hnew)
      · exact h1.1 x hdoc
      · unfold created newlyCreatedContainers at hnew
        have hf := List.mem_filter.mp (List.mem_eraseDups.mp hnew)
        exact h1.2 x hf.1
  intro c
  constructor
  · intro hc
    have hsub := removeEmptyCreated_subset doc.entries created
      (applyContainers spec.containers doc.existingContainers) c hc
    rcases (hmem_add c).mp hsub with hdoc | hnew
    · exact hdoc
    · exfalso
      let remCreated := created.filter (fun x => after.contains x)
      have hrc_ne : remCreated ≠ [] := by
        intro hemp
        have hmem : c ∈ remCreated := List.mem_filter.mpr ⟨hnew, by simpa [List.contains_eq_mem] using hc⟩
        rw [hemp] at hmem; cases hmem
      have hmax : ∃ m ∈ remCreated, ∀ y ∈ remCreated, y.length ≤ m.length := by
        have haux : ∀ (xs : List ContainerPath), xs ≠ [] →
            ∃ m ∈ xs, ∀ y ∈ xs, y.length ≤ m.length := by
          intro xs
          induction xs with
          | nil => intro h; exact absurd rfl h
          | cons a as ih =>
              intro _
              cases as with
              | nil => exact ⟨a, List.mem_cons_self .., fun y hy => by simp at hy; subst hy; exact Nat.le_refl _⟩
              | cons b bs =>
                  rcases ih (by simp) with ⟨m, hm, hle⟩
                  by_cases hcmp : a.length ≤ m.length
                  · exact ⟨m, List.mem_cons_of_mem a hm, fun y hy => by
                      rcases List.mem_cons.mp hy with rfl | hy'
                      · exact hcmp
                      · exact hle y hy'⟩
                  · exact ⟨a, List.mem_cons_self .., fun y hy => by
                      rcases List.mem_cons.mp hy with rfl | hy'
                      · exact Nat.le_refl _
                      · exact Nat.le_trans (hle y hy') (by omega)⟩
        exact haux remCreated hrc_ne
      rcases hmax with ⟨m, hm, hmlen⟩
      have hm_pair := List.mem_filter.mp hm
      have hm_in_after : m ∈ after := by
        simpa [List.contains_eq_mem] using hm_pair.2
      have hnot_empty := removeEmptyCreated_empty_no_created_left doc.entries created
        (applyContainers spec.containers doc.existingContainers) m hm_pair.1 hm_in_after
      have his_empty : isContainerEmpty doc.entries after m = true := by
        unfold isContainerEmpty
        simp only [Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq, Bool.not_eq_true']
        refine ⟨fun se hse => hnoNewEntry m hm_pair.1 se hse, ?_⟩
        intro other hother
        have hsub_o := removeEmptyCreated_subset doc.entries created
          (applyContainers spec.containers doc.existingContainers) other hother
        rcases (hmem_add other).mp hsub_o with hdoc | honew
        · exact hnoNewParent m hm_pair.1 other hdoc
        · by_cases hsp : isStrictPrefix m other = true
          · unfold isStrictPrefix at hsp
            simp only [Bool.and_eq_true, decide_eq_true_eq] at hsp
            have hlt_len : m.length < other.length := isPrefixOf_strict_len hsp.1 hsp.2
            have hmem_o : other ∈ remCreated := List.mem_filter.mpr ⟨honew, by simp [hother]⟩
            have hmax_o := hmlen other hmem_o
            omega
          · cases hv : isStrictPrefix m other <;> simp_all
      rw [his_empty] at hnot_empty
      cases hnot_empty
  · intro hdoc
    have hnot : c ∉ created := by
      intro hnew
      unfold created newlyCreatedContainers at hnew
      have hf := List.mem_filter.mp (List.mem_eraseDups.mp hnew)
      simp [hdoc] at hf
    exact removeEmptyCreated_preserves_unlisted doc.entries created
      (applyContainers spec.containers doc.existingContainers) c hnot
      ((applyContainers_mem spec.containers doc.existingContainers).1 c hdoc)

/-! Exact Present/Absent guarded replacement transaction model for THM-PATCH-05. -/
inductive FileImage where
  | absent
  | present (identity : Nat) (hash : Nat) (doc : Doc)
deriving BEq, DecidableEq, Repr

structure GuardedSnapshot where
  parentId : Nat
  image : FileImage
deriving BEq, DecidableEq, Repr

structure PatchPlan where
  expectedParentId : Nat
  expectedPre : FileImage
  expectedPost : FileImage
  parseOk : Bool
deriving BEq, DecidableEq, Repr

inductive PatchOutcome where
  | applied (verified : GuardedSnapshot)
  | parseFailed
  | guardedWriteRequired
  | preImageMismatch
  | postImageMismatch
deriving BEq, DecidableEq, Repr

structure GuardedTrace where
  outcome : PatchOutcome
  didReplace : Bool
  replacedFrom : Option GuardedSnapshot
  replacedWith : Option GuardedSnapshot
  verifiedPost : Option GuardedSnapshot
deriving BEq, DecidableEq, Repr

def snapshotMatches (parentId : Nat) (expected : FileImage) (snap : GuardedSnapshot) : Bool :=
  decide (snap.parentId = parentId) && decide (snap.image = expected)

/-- Compare and replace in one transition consuming the live target state. -/
def conditionalReplace (plan : PatchPlan) (live : GuardedSnapshot) : Option GuardedSnapshot :=
  if snapshotMatches plan.expectedParentId plan.expectedPre live then
    some { live with image := plan.expectedPost }
  else none

inductive ReplacementCapability where
  | conditional
  | unavailable
deriving DecidableEq

def verifyReplacement (live replacement postRead : GuardedSnapshot) : GuardedTrace :=
  if postRead = replacement then
    ⟨.applied postRead, true, some live, some replacement, some postRead⟩
  else ⟨.postImageMismatch, true, some live, some replacement, none⟩

/-- The conditional primitive consumes the actual live target. The subsequent
read is independently verified. -/
def guardedApply (plan : PatchPlan) (capability : ReplacementCapability)
    (preCheck live postRead : GuardedSnapshot) : GuardedTrace :=
  if !plan.parseOk then ⟨.parseFailed, false, none, none, none⟩
  else if !snapshotMatches plan.expectedParentId plan.expectedPre preCheck then
    ⟨.preImageMismatch, false, none, none, none⟩
  else match capability with
    | .unavailable => ⟨.guardedWriteRequired, false, none, none, none⟩
    | .conditional =>
        match conditionalReplace plan live with
        | none => ⟨.preImageMismatch, false, none, none, none⟩
        | some replacement => verifyReplacement live replacement postRead

/-- THM-PATCH-05: A replacement consumes the exact planned pre-image and writes the
planned post-image in the same transition. Refusal and verification are explicit. -/
theorem THM_PATCH_05 (plan : PatchPlan) (capability : ReplacementCapability)
    (preCheck live postRead : GuardedSnapshot) :
    let tr := guardedApply plan capability preCheck live postRead
    (plan.parseOk = false → tr.didReplace = false ∧ tr.outcome = .parseFailed) ∧
    (plan.parseOk = true →
      snapshotMatches plan.expectedParentId plan.expectedPre preCheck = false →
      tr.didReplace = false ∧ tr.outcome = .preImageMismatch) ∧
    (plan.parseOk = true →
      snapshotMatches plan.expectedParentId plan.expectedPre preCheck = true →
      capability = .unavailable → tr.didReplace = false ∧ tr.outcome = .guardedWriteRequired) ∧
    (tr.didReplace = true →
      capability = .conditional ∧ tr.replacedFrom = some live ∧
      live = ⟨plan.expectedParentId, plan.expectedPre⟩ ∧
      conditionalReplace plan live = some ⟨plan.expectedParentId, plan.expectedPost⟩ ∧
      tr.replacedWith = some ⟨plan.expectedParentId, plan.expectedPost⟩) ∧
    (∀ nt, tr.outcome = .applied nt →
      tr.verifiedPost = some nt ∧ nt = ⟨plan.expectedParentId, plan.expectedPost⟩) ∧
    (capability = .conditional → plan.parseOk = true →
      snapshotMatches plan.expectedParentId plan.expectedPre preCheck = true →
      snapshotMatches plan.expectedParentId plan.expectedPre live = true →
      tr.didReplace = true ∧
      (snapshotMatches plan.expectedParentId plan.expectedPost postRead = false →
        tr.outcome = .postImageMismatch)) := by
  have matchedSnapshot (parent : Nat) (image : FileImage) (snap : GuardedSnapshot)
      (h : snapshotMatches parent image snap = true) : snap = ⟨parent, image⟩ := by
    cases snap
    simp [snapshotMatches] at h
    cases h.1
    cases h.2
    rfl
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro hp
    simp [guardedApply, hp]
  · intro hp hb
    simp [guardedApply, hp, hb]
  · intro hp hc hcap
    simp [guardedApply, hp, hc, hcap]
  · intro hw
    cases capability <;>
      cases hp : plan.parseOk <;>
      cases hc : snapshotMatches plan.expectedParentId plan.expectedPre preCheck <;>
      cases hl : snapshotMatches plan.expectedParentId plan.expectedPre live <;>
      simp [guardedApply, conditionalReplace, hp, hc, hl] at hw ⊢
    have h := matchedSnapshot _ _ _ hl
    by_cases hv : postRead = ⟨plan.expectedParentId, plan.expectedPost⟩ <;>
      simp [verifyReplacement, hv, h]
  · intro nt ha
    cases capability <;>
      cases hp : plan.parseOk <;>
      cases hc : snapshotMatches plan.expectedParentId plan.expectedPre preCheck <;>
      cases hl : snapshotMatches plan.expectedParentId plan.expectedPre live <;>
      simp [guardedApply, conditionalReplace, hp, hc, hl] at ha ⊢
    have h := matchedSnapshot _ _ _ hl
    by_cases hv : postRead = ⟨plan.expectedParentId, plan.expectedPost⟩
    · simp [verifyReplacement, h, hv] at ha ⊢
      subst nt
      exact ⟨rfl, rfl⟩
    · simp [verifyReplacement, h, hv] at ha
  · intro hcap hp hc hl
    have hreplace : conditionalReplace plan live = some ⟨plan.expectedParentId, plan.expectedPost⟩ := by
      simp only [conditionalReplace, hl, ↓reduceIte]
      rw [matchedSnapshot _ _ _ hl]
    simp only [guardedApply, hp, hc, hcap, hreplace, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
    by_cases hv : postRead = ⟨plan.expectedParentId, plan.expectedPost⟩
    · simp [verifyReplacement, hv, snapshotMatches]
    · simp [verifyReplacement, hv]

end SkillIssueFormal.Safety
