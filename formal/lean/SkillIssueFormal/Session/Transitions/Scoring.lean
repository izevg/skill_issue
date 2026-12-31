import SkillIssueFormal.Session.Model

/-! Batch admission and live activation policy for a reserved turn. -/

namespace SkillIssueFormal.Session

def canEmitRecommendation (b : BindingState) (seq : TurnSeq) (explicitReask : Bool) : Bool :=
  match b.state with
  | .eligible => true
  | .recommended => explicitReask || (b.reentryArmed && cooldownElapsed b seq)
  | _ => false

def scoreCoverage (snap : CatalogSnapshot) : List (ScopedKey × Fingerprint) :=
  (snap.activeRows.filter (·.2.available)).map (fun (_, e) => (e.activeKey, e.fp))

def completeBatch (snap : CatalogSnapshot) (batch : List ScoreObs) : Bool :=
  let supplied := batch.map (fun o => (o.key, o.fp))
  snap.valid && !batch.isEmpty && batch.all ScoreObs.valid &&
  decide (supplied.length = (scoreCoverage snap).length ∧ (batch.map (·.key)).Nodup) &&
  (scoreCoverage snap).all (fun entry => supplied.any (fun obs => decide (obs = entry)))

def currentObservation (r : Registry) (s : SessionState) (seq : TurnSeq) (obs : ScoreObs)
    (b : BindingState) : Bool :=
  decide (b.key = obs.key ∧ b.fp = obs.fp ∧ b.gen = s.gen ∧ b.lastAppliedTurnSeq < seq ∧
    activeFpOf r s obs.key = some obs.fp ∧ b.state ≠ .delivered ∧ b.state ≠ .loadRequested)

def ScopedKey.activationKey (k : ScopedKey) : String × String := (k.scopeRootId, k.skillId)

def candidateFor (s : SessionState) (row : CatalogEntry) (obs : ScoreObs) (b : BindingState) :
    Activation.Candidate :=
  { scopeRootId := obs.key.scopeRootId
    skillId := obs.key.skillId
    name := row.name
    emaBps := obs.emaBps
    rawBps := obs.rawBps
    scoreProv := some obs.provenance
    prevTier := b.priorTier
    eligibleBase := true
    workflowOnly := row.workflowOnly
    pushEmissionEligible := false
    pinned := s.controls.pinnedKeys.any (fun key => decide (key = obs.key))
    muted := s.controls.mutedKeys.any (fun key => decide (key = obs.key))
    requires := row.requires.map ScopedKey.activationKey
    conflictsWith := row.conflictsWith.map ScopedKey.activationKey }

def expireRecommendation (b : BindingState) : BindingState :=
  if b.state = .recommended then
    { b with state := .stale, reentryArmed := false, lastRecTurnSeq := none, priorTier := .none }
  else b

def applyObservation (p : Activation.PolicyParams) (reset : Bool) (seq : TurnSeq)
    (c : Activation.Candidate) (b : BindingState) : BindingState :=
  let eligible := Activation.hardEligible c &&
    (c.pinned || decide (Activation.effOptThreshold p reset c ≤ c.emaBps))
  let state := if b.state = .recommended then .recommended
    else if eligible then .eligible
    else if b.state = .eligible then .discovered else b.state
  { b with
      state := state
      emaBps := c.emaBps
      lastAppliedTurnSeq := seq
      reentryArmed := b.reentryArmed ||
        decide (b.state = .recommended ∧ c.emaBps < p.reqExitBps) }

structure ScoreInputs where
  registry : Registry
  session : SessionState
  completion : ScoreCompletion
  policy : Activation.PolicyParams

def ScoreInputs.reset (input : ScoreInputs) : Bool :=
  input.session.resetPending || input.completion.driftReset

def ScoreInputs.prepare (input : ScoreInputs) (obs : ScoreObs) (b : BindingState) :
    Option (Activation.Candidate × BindingState) := do
  let row ← activeEntry input.registry input.session obs.key.skillId
  if !currentObservation input.registry input.session input.completion.seq obs b then none
  else
    let base := if input.reset then expireRecommendation b else b
    let cand := candidateFor input.session row obs base
    let scored := applyObservation input.policy input.reset input.completion.seq cand base
    some ({ cand with
      pushEmissionEligible := canEmitRecommendation scored input.completion.seq obs.explicitReask }, scored)

def activationScopedKey (c : Activation.Candidate) : ScopedKey := ⟨c.scopeRootId, c.skillId⟩

def ScoreInputs.verdict (input : ScoreInputs) : TurnVerdict :=
  let candidates := input.completion.batch.filterMap (fun obs => do
    let b ← input.session.bindings obs.key
    let (candidate, _) ← input.prepare obs b
    some candidate)
  let result := Activation.evaluatePush input.policy input.reset candidates
  { required := result.required.map activationScopedKey
    optional := result.optional.map activationScopedKey
    frame := result.frame
    reason := result.reason
    observations := input.completion.batch }

def ScoreInputs.updatedBinding (input : ScoreInputs) (v : TurnVerdict) (k : ScopedKey)
    (b : BindingState) : BindingState :=
  let base := if input.reset then expireRecommendation b else b
  let scored := (input.completion.batch.find? (fun (obs : ScoreObs) => decide (obs.key = k))).bind
    (fun obs => input.prepare obs b)
  match scored with
  | none => base
  | some (_, b') =>
      let tier : Activation.Tier := if v.required.any (fun key => decide (key = k)) then Activation.Tier.required
        else if v.optional.any (fun key => decide (key = k)) then .optional else .none
      if tier = .none then { b' with priorTier := tier }
      else { b' with
        state := .recommended
        reentryArmed := false
        recCount := b'.recCount + 1
        lastRecTurnSeq := some input.completion.seq
        priorTier := tier }

def ScoreInputs.updatedSession (input : ScoreInputs) (v : TurnVerdict) : SessionState :=
  { input.session with
      phase := .active
      topicSig := some input.completion.topicSig
      lastAppliedTurnSeq := input.completion.seq
      resetPending := false
      bindings := fun k => (input.session.bindings k).map (input.updatedBinding v k) }

def scoreAdmitted (r : Registry) (s : SessionState) (res : TurnReservation)
    (completion : ScoreCompletion) (stamp : Int) : Bool :=
  res.verdict.isNone &&
  decide (res.seq = completion.seq ∧ s.lastAppliedTurnSeq < completion.seq ∧
    res.stampMs ≤ stamp ∧
    res.snapshot = r.catalog s.identity.scope) &&
  completeBatch res.snapshot completion.batch

end SkillIssueFormal.Session
