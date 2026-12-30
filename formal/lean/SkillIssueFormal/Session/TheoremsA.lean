import SkillIssueFormal.Session.Step
import SkillIssueFormal.Activation.PolicyTheorems

namespace SkillIssueFormal.Session

theorem liveSession_row {r : Registry} {t : SessionRef} {gen : Nat} {stamp : Int}
    {s : SessionState} (h : liveSession r t gen stamp = some s) :
    r.sessions t.key = some s ∧ s.identity = t ∧ s.gen = gen ∧ writable r t.key s stamp = true := by
  simpa [liveSession, Option.filter_eq_some_iff, Bool.and_eq_true, and_assoc] using h

theorem admittedSession_row {r : Registry} {t : SessionRef} {gen : Nat} {stamp : Int}
    {id : EventId} {s : SessionState} (h : admittedSession r t gen stamp id = some s) :
    r.sessions t.key = some s ∧ s.identity = t ∧ s.gen = gen ∧ writable r t.key s stamp = true := by
  exact liveSession_row (Option.filter_eq_some_iff.mp h).1

theorem prepare_preserves_delivery (input : ScoreInputs) (obs : ScoreObs) (b : BindingState)
    (hd : b.state = .delivered) : input.prepare obs b = none := by
  simp [ScoreInputs.prepare, currentObservation, hd]

theorem updatedBinding_preserves_delivery (input : ScoreInputs) (v : TurnVerdict) (k : ScopedKey)
    (b : BindingState) (hd : b.state = .delivered) :
    input.updatedBinding v k b = b := by
  unfold ScoreInputs.updatedBinding
  simp only
  cases List.find? (fun obs : ScoreObs => decide (obs.key = k)) input.completion.batch <;>
    simp [prepare_preserves_delivery, expireRecommendation, hd]

private theorem expire_no_delivery (b : BindingState) (h : b.state ≠ .delivered) :
    (expireRecommendation b).state ≠ .delivered := by
  unfold expireRecommendation
  split <;> simp_all

private theorem observation_no_delivery (p : Activation.PolicyParams) (reset : Bool)
    (seq : TurnSeq) (c : Activation.Candidate) (b : BindingState) (h : b.state ≠ .delivered) :
    (applyObservation p reset seq c b).state ≠ .delivered := by
  unfold applyObservation
  dsimp only
  split <;> simp_all
  split <;> simp_all
  split <;> simp_all

private theorem prepared_no_delivery (input : ScoreInputs) (obs : ScoreObs) (b : BindingState)
    (h : b.state ≠ .delivered) (pair : Activation.Candidate × BindingState)
    (hp : input.prepare obs b = some pair) : pair.2.state ≠ .delivered := by
  by_cases hcur : currentObservation input.registry input.session input.completion.seq obs b = true
  · cases hr : activeEntry input.registry input.session obs.key.skillId with
    | none => simp [ScoreInputs.prepare, hr] at hp
    | some row =>
        simp [ScoreInputs.prepare, hr, hcur] at hp
        rw [← hp]
        apply observation_no_delivery
        split
        · exact expire_no_delivery b h
        · exact h
  · have hf := Bool.eq_false_iff.mpr hcur
    simp [ScoreInputs.prepare, hf] at hp

theorem updatedBinding_no_delivery (input : ScoreInputs) (v : TurnVerdict) (k : ScopedKey)
    (b : BindingState) (hd : b.state ≠ .delivered) :
    (input.updatedBinding v k b).state ≠ .delivered := by
  have hbase : (if input.reset then expireRecommendation b else b).state ≠ .delivered := by
    split
    · exact expire_no_delivery b hd
    · exact hd
  unfold ScoreInputs.updatedBinding
  cases input.completion.batch.find? (fun obs => decide (obs.key = k)) with
  | none => exact hbase
  | some obs =>
      simp only [Option.bind_some]
      cases hp : input.prepare obs b with
      | none => exact hbase
      | some pair =>
          have hscore := prepared_no_delivery input obs b hd pair hp
          rcases pair with ⟨candidate, scored⟩
          by_cases hreq : k ∈ v.required <;> by_cases hopt : k ∈ v.optional <;>
            simp_all

/-- THM-SM-01: A scoring transition cannot create delivery evidence. -/
theorem THM_SM_01 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (t : SessionRef) (gen : Nat) (c : ScoreCompletion) (s : SessionState)
    (k : ScopedKey) (b : BindingState) (he : ev.payload = .turnScored t gen c)
    (hs : r.sessions t.key = some s) (hb : s.bindings k = some b)
    (hd : b.state ≠ .delivered) :
    ∀ s' b', (step trusted r ev).1.sessions t.key = some s' →
      s'.bindings k = some b' → b'.state ≠ .delivered := by
  have unchanged : ∀ s' b', r.sessions t.key = some s' →
      s'.bindings k = some b' → b'.state ≠ .delivered := by
    simp only [hs, Option.some.injEq]
    rintro _ _ rfl h
    rw [hb] at h
    cases h
    exact hd
  simp only [step, he, completeTurn, withAdmittedSession]
  split
  · exact unchanged
  · split
    · exact unchanged
    · rename_i cur hc
      have hcur := (admittedSession_row hc).1
      rw [hs] at hcur
      cases hcur
      split
      · exact unchanged
      · split
        · exact unchanged
        · intro s' b' h bEq
          simp only [storeSession, updateFn_self, Option.some.injEq] at h
          subst s'
          simp only [ScoreInputs.updatedSession, hb, Option.map_some, Option.some.injEq] at bEq
          subst b'
          exact updatedBinding_no_delivery _ _ _ _ hd

/-- THM-SM-02: Requesting a load only stages an invocation. -/
theorem THM_SM_02 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (p : PendingLoad) (s : SessionState) (b : BindingState)
    (he : ev.payload = .requestLoad p)
    (hs : r.sessions p.tuple.target.key = some s) (hb : s.bindings p.tuple.scopedKey = some b)
    (hd : b.state ≠ .delivered) :
    ∀ s' b', (step trusted r ev).1.sessions p.tuple.target.key = some s' →
      s'.bindings p.tuple.scopedKey = some b' → b'.state ≠ .delivered := by
  have unchanged : ∀ s' b', r.sessions p.tuple.target.key = some s' →
      s'.bindings p.tuple.scopedKey = some b' → b'.state ≠ .delivered := by
    simp only [hs, Option.some.injEq]
    rintro _ _ rfl h
    rw [hb] at h
    cases h
    exact hd
  simp only [step, he, stageLoad, withAdmittedSession]
  split
  · exact unchanged
  · split
    · exact unchanged
    · rename_i cur hc
      have hcur := (admittedSession_row hc).1
      rw [hs] at hcur
      cases hcur
      simp only [hb]
      split
      · exact unchanged
      · intro s' b' h bEq
        simp only [storeSession, updateFn_self, Option.some.injEq] at h
        subst s'
        simp [setBinding] at bEq
        subst b'
        simp

private theorem prepare_candidate_key {input : ScoreInputs} {obs : ScoreObs} {b : BindingState}
    {pair : Activation.Candidate × BindingState} (h : input.prepare obs b = some pair) :
    activationScopedKey pair.1 = obs.key := by
  by_cases hc : currentObservation input.registry input.session input.completion.seq obs b = true
  · cases hr : activeEntry input.registry input.session obs.key.skillId with
    | none => simp [ScoreInputs.prepare, hr] at h
    | some row =>
        simp [ScoreInputs.prepare, hr, hc] at h
        rw [← h]
        simp [activationScopedKey, candidateFor]
  · have hf := Bool.eq_false_iff.mpr hc
    simp [ScoreInputs.prepare, hf] at h

private theorem activation_key_not_selected (p : Activation.PolicyParams) (reset : Bool)
    (cands : List Activation.Candidate) (k : ScopedKey)
    (h : ∀ c ∈ cands, activationScopedKey c ≠ k) :
    k ∉ (Activation.evaluatePush p reset cands).required.map activationScopedKey ++
      (Activation.evaluatePush p reset cands).optional.map activationScopedKey := by
  simp only [List.mem_append, List.mem_map, not_or]
  exact ⟨by rintro ⟨c, hc, rfl⟩; exact h c (Activation.evaluatePush_required_mem hc) rfl,
    by rintro ⟨c, hc, rfl⟩; exact h c (Activation.evaluatePush_optional_mem hc) rfl⟩

/-- THM-SM-03: A verified, currently delivered binding cannot be packed for push. -/
theorem THM_SM_03 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (t : SessionRef) (gen : Nat) (c : ScoreCompletion) (s : SessionState)
    (b : BindingState) (he : ev.payload = .turnScored t gen c)
    (hs : r.sessions t.key = some s) (hb : s.bindings b.key = some b)
    (hd : isPresentInContext r s b) :
    ∀ key keys seq frame, (step trusted r ev).2 = .pushRec key keys seq frame → b.key ∉ keys := by
  simp only [step, he, completeTurn, withAdmittedSession]
  split
  · simp
  · split
    · simp
    · rename_i cur hc
      have hcur := (admittedSession_row hc).1
      rw [hs] at hcur
      cases hcur
      split
      · simp
      · split
        · simp
        · split
          · simp
          · intro key keys seq frame hp
            simp only [Effect.pushRec.injEq] at hp
            rcases hp with ⟨_, rfl, _, _⟩
            apply activation_key_not_selected
            intro cand hmem hk
            rcases List.mem_filterMap.mp hmem with ⟨obs, _, hobs⟩
            change (do
              let b0 ← s.bindings obs.key
              let pair ← (ScoreInputs.mk r s c trusted.policy).prepare obs b0
              some pair.1) = some cand at hobs
            cases hrow : s.bindings obs.key with
            | none => simp [hrow] at hobs
            | some row =>
                cases hprep : (ScoreInputs.mk r s c trusted.policy).prepare obs row with
                | none => simp [hrow, hprep] at hobs
                | some pair =>
                    simp [hrow, hprep] at hobs
                    subst cand
                    have hkey : activationScopedKey pair.1 = obs.key :=
                      prepare_candidate_key hprep
                    rw [hk] at hkey
                    rw [← hkey, hb] at hrow
                    cases hrow
                    rw [prepare_preserves_delivery _ _ _ hd.1] at hprep
                    cases hprep

def SessionProgress (r r' : Registry) : Prop :=
  ∀ key s s', r.sessions key = some s → r'.sessions key = some s' →
    s.gen ≤ s'.gen ∧
    (s.gen = s'.gen → ∀ k b, s.bindings k = some b → b.state = .delivered →
      entryMeta (activeEntry r s k.skillId) = entryMeta (activeEntry r' s' k.skillId) →
      s'.bindings k = some b)

private theorem progress_same (r : Registry) : SessionProgress r r := by
  intro key s s' hs hs'
  rw [hs] at hs'
  cases hs'
  exact ⟨Nat.le_refl _, fun _ _ _ hb _ _ => hb⟩

private theorem progress_insert {r r' : Registry} {key : SessionKey} {s : SessionState}
    (absent : r.sessions key = none)
    (rows : r'.sessions = updateFn r.sessions key (some s)) : SessionProgress r r' := by
  intro k old new ho hn
  rw [rows] at hn
  by_cases h : k = key
  · subst k
    simp [absent] at ho
  · rw [updateFn_ne _ _ _ _ h, ho] at hn
    cases hn
    exact ⟨Nat.le_refl _, fun _ _ _ hb _ _ => hb⟩

private theorem progress_write {r : Registry} {w : SessionWrite} {old new : SessionState}
    (existing : r.sessions w.key = some old) (hg : old.gen ≤ new.gen)
    (keep : old.gen = new.gen → ∀ k b, old.bindings k = some b → b.state = .delivered →
      new.bindings k = some b) : SessionProgress r (storeSession r w new) := by
  intro key s s' hs hs'
  by_cases hkey : key = w.key
  · subst key
    rw [existing] at hs
    cases hs
    simp only [storeSession, updateFn_self, Option.some.injEq] at hs'
    subst s'
    exact ⟨hg, fun he k b hb hd _ => keep he k b hb hd⟩
  · simp only [storeSession, updateFn_ne _ _ _ _ hkey, hs, Option.some.injEq] at hs'
    subst s'
    exact ⟨Nat.le_refl _, fun _ _ _ hb _ _ => hb⟩

private theorem progress_binding {s : SessionState} {k : ScopedKey} {new : BindingState}
    (h : ∀ b, s.bindings k = some b → b.state ≠ .delivered) :
    ∀ k' b, s.bindings k' = some b → b.state = .delivered →
      (setBinding s k new).bindings k' = some b := by
  intro k' b hb hd
  by_cases he : k' = k
  · subst k'
    exact False.elim (h b hb hd)
  · simp [setBinding, he, hb]

private theorem progress_catalog {r : Registry} {batch : CatalogBatch}
    (h : allowedCatalogChange r batch = true) :
    SessionProgress r { r with
      catalog := updateFn r.catalog batch.scope batch.replacement
      sessions := fun k => (r.sessions k).map
        (updateSessionForCatalog batch.scope batch.expected batch.replacement) } := by
  intro key s s' hs hs'
  simp only [hs, Option.map_some, Option.some.injEq] at hs'
  subst s'
  unfold updateSessionForCatalog
  by_cases hscope : s.identity.scope = batch.scope
  · simp only [hscope, ne_eq, not_true_eq_false, ↓reduceIte]
    refine ⟨Nat.le_refl _, fun _ k b hb _ hm => ?_⟩
    have hpre : r.catalog batch.scope = batch.expected := by
      simp [allowedCatalogChange] at h
      exact h.1
    have hmeta : entryMeta (batch.expected.activeBySkill k.skillId) =
        entryMeta (batch.replacement.activeBySkill k.skillId) := by
      simpa [activeEntry, hscope, hpre] using hm
    simp [entryInvalidates, hmeta, hb]
  · simp only [hscope, ne_eq, not_false_eq_true, ↓reduceIte]
    exact ⟨Nat.le_refl _, fun _ _ _ hb _ _ => hb⟩

private theorem progress_retire (r : Registry) (key : SessionKey) :
    SessionProgress r (retireSession r key) := by
  intro k s s' hs hs'
  by_cases h : k = key
  · subst k
    simp [retireSession] at hs'
  · simp only [retireSession, updateFn_ne _ _ _ _ h, hs, Option.some.injEq] at hs'
    subst s'
    exact ⟨Nat.le_refl _, fun _ _ _ hb _ _ => hb⟩

private theorem progress_prune (r : Registry) (time : Int) :
    SessionProgress r (pruneRegistry r time) := by
  intro k s s' hs hs'
  simp only [pruneRegistry, hs, Option.map_some, Option.some.injEq] at hs'
  subst s'
  exact ⟨Nat.le_refl _, fun _ _ _ hb _ _ => hb⟩

private theorem requested_not_delivered {r : Registry} {s : SessionState} {b : BindingState}
    {p : PendingLoad} {stamp time : Int} (h : ¬(!loadRequestOk r s b p stamp time) = true) :
    b.state ≠ .delivered := by
  intro hd
  simp [loadRequestOk, hd] at h

private theorem terminal_not_delivered {r : Registry} {s : SessionState} {b : BindingState}
    {rep : TerminalReport} {time : Int} (h : ¬(!terminalOk r s b rep time) = true) :
    b.state ≠ .delivered := by
  intro hd
  cases hp : b.pending <;> cases hr : activeEntry r s b.key.skillId <;>
    simp [terminalOk, hp, hr, hd] at h

theorem step_progress (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope) :
    SessionProgress r (step trusted r ev).1 := by
  unfold step
  split
  · exact progress_same r
  split <;> simp only [reserveTurn, completeTurn, stageLoad, finishLoad, observeNativeRead, withAdmittedSession]
  all_goals
    repeat' first
      | exact progress_same r
      | exact progress_prune r _
      | exact progress_retire r _
      | solve
        | apply progress_catalog
          rename_i h
          simpa using h
      | solve
        | apply progress_insert (rows := rfl)
          rename_i h
          simp only [Bool.or_eq_true, not_or] at h
          first
          | exact Option.not_isSome_iff_eq_none.mp h.1.2
          | exact Option.not_isSome_iff_eq_none.mp h.2
      | solve
        | apply progress_write
          · first
            | exact (admittedSession_row ‹admittedSession r _ _ _ _ = some _›).1
            | exact (liveSession_row ‹liveSession r _ _ _ = some _›).1
          · first | exact Nat.le_refl _ | exact Nat.le_succ _
          · first
            | exact fun _ _ _ hb _ => hb
            | solve | intro he; change _ = _ + 1 at he; omega
            | intro _ k b hb hd
              simp [ScoreInputs.updatedSession, hb, updatedBinding_preserves_delivery _ _ _ _ hd]
      | split
  all_goals
    apply progress_write
    · exact (admittedSession_row ‹admittedSession r _ _ _ _ = some _›).1
    · exact Nat.le_refl _
    · intro _sameGeneration
      refine progress_binding ?_
      intro b hb hd
      first
      | solve
        | rename_i hmissing
          rw [hmissing] at hb
          cases hb
      | solve
        | rename_i hbinding hcheck
          rw [hbinding] at hb
          cases hb
          exact requested_not_delivered hcheck hd
      | solve
        | rename_i hbinding hcheck
          rw [hbinding] at hb
          cases hb
          exact terminal_not_delivered hcheck hd
      | rename_i hbinding _ hstate
        rw [hbinding] at hb
        cases hb
        exact hstate hd

/-- THM-SM-04: No event can discard current verified delivery while generation and
active catalog identity, availability and fingerprint are unchanged. -/
theorem THM_SM_04 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (s s' : SessionState) (b : BindingState)
    (hs : r.sessions s.identity.key = some s) (hb : s.bindings b.key = some b)
    (hp : isPresentInContext r s b)
    (hs' : (step trusted r ev).1.sessions s.identity.key = some s')
    (hg : s.gen = s'.gen)
    (hm : entryMeta (activeEntry r s b.key.skillId) =
      entryMeta (activeEntry (step trusted r ev).1 s' b.key.skillId)) :
    s'.bindings b.key = some b ∧ isPresentInContext (step trusted r ev).1 s' b := by
  rcases hp with ⟨hd, hgen, hf⟩
  refine ⟨(step_progress trusted r ev _ _ _ hs hs').2 hg _ _ hb hd hm, hd, hgen.trans hg, ?_⟩
  unfold activeFpOf at hf ⊢
  cases hOld : activeEntry r s b.key.skillId <;>
    cases hNew : activeEntry (step trusted r ev).1 s' b.key.skillId <;>
    simp [hOld, hNew, entryMeta] at hm hf ⊢
  simpa [← hm.1, ← hm.2.1, ← hm.2.2] using hf

/-- THM-SM-05: Full catalog pre-image matching precedes targeted invalidation. -/
theorem THM_SM_05 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (batch : CatalogBatch) (s : SessionState) (b : BindingState) (old new : CatalogEntry)
    (he : ev.payload = .catalogChanged batch)
    (ha : authorized trusted ev = true)
    (hs : r.sessions s.identity.key = some s) (hb : s.bindings b.key = some b)
    (hscope : s.identity.scope = batch.scope)
    (hold : batch.expected.activeBySkill b.key.skillId = some old)
    (hnew : batch.replacement.activeBySkill b.key.skillId = some new)
    (hfp : old.fp ≠ new.fp) :
    (allowedCatalogChange r batch = false → step trusted r ev = (r, .noOp)) ∧
    (allowedCatalogChange r batch = true →
      let res := step trusted r ev
      res.2 = .catalogUiDelta batch.scope batch.replacement.revision ∧
      ∃ s' b', res.1.sessions s.identity.key = some s' ∧ s'.bindings b.key = some b' ∧
        b'.state ≠ .delivered ∧ b'.evidence = none ∧ b'.pending = none ∧
        ¬ isPresentInContext res.1 s' b' ∧
        (∀ k b0, s.bindings k = some b0 →
          entryMeta (batch.expected.activeBySkill k.skillId) =
            entryMeta (batch.replacement.activeBySkill k.skillId) → s'.bindings k = some b0)) := by
  constructor
  · intro h
    simp [step, he, ha, h]
  · intro h
    simp only [step, he, ha, h, Bool.not_true, Bool.false_eq_true, ↓reduceIte, hs, Option.map_some,
      Option.some.injEq, true_and]
    have hinv : entryInvalidates (some old) (some new) = true := by
      simp [entryInvalidates, entryMeta, hfp]
    let b' := invalidateBindingForCatalog b (some new)
    have hnd : b'.state ≠ .delivered := by
      dsimp [b', invalidateBindingForCatalog, invalidateBindingForGen]
      split <;> simp
    refine ⟨_, b', rfl, ?_, hnd, rfl, rfl, (fun hpre => hnd hpre.1), ?_⟩
    · simp [updateSessionForCatalog, hscope, hold, hnew, hinv, hb, b']
    · intro k b0 hb0 hmeta
      simp [updateSessionForCatalog, hscope, entryInvalidates, hmeta, hb0]

/-- THM-SM-06: Only the invalidated session advances, clearing each binding's evidence. -/
theorem THM_SM_06 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (t : SessionRef) (gen : Nat) (s : SessionState)
    (he : ev.payload = .contextInvalidated t gen)
    (ha : authorized trusted ev = true)
    (hadm : admittedSession r t gen ev.stampMs (.contextInvalidated gen ev.identity) = some s) :
    let r' := (step trusted r ev).1
    (∀ other, other ≠ t.key → r'.sessions other = r.sessions other) ∧
    (∃ s', r'.sessions t.key = some s' ∧ s'.gen = s.gen + 1 ∧
      ∀ k b, s.bindings k = some b → ∃ b', s'.bindings k = some b' ∧ b'.gen = s.gen + 1 ∧
        (b.state = .discovered → b'.state = .discovered) ∧
        (b.state ≠ .discovered → b'.state = .stale) ∧ b'.pending = none ∧ b'.evidence = none) := by
  simp only [step, he, ha, withAdmittedSession, hadm, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
  constructor
  · intro other h
    simp [storeSession, h]
  · refine ⟨invalidateSession s ev.stampMs, by simp [storeSession], rfl, ?_⟩
    intro k b hb
    refine ⟨invalidateBindingForGen (s.gen + 1) b, by simp [invalidateSession, hb], rfl, ?_, ?_, rfl, rfl⟩
    · intro h; simp [invalidateBindingForGen, h]
    · intro h; simp [invalidateBindingForGen, h]

end SkillIssueFormal.Session
