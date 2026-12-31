import SkillIssueFormal.Session.TheoremsA

namespace SkillIssueFormal.Session

theorem rejected_envelope (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (h : trusted.verified ev.identity ≠ some ev) : step trusted r ev = (r, .noOp) := by
  simp [step, authorized, h]

theorem start_identity_cannot_control (trusted : TrustedInputs) (r : Registry)
    (startEv controlEv : SourceEnvelope) (t : SessionRef) (gen seq : Nat) (controls : Controls)
    (hs : startEv.payload = .start t)
    (hc : controlEv.payload = .setControl t gen seq controls)
    (hi : controlEv.identity = startEv.identity)
    (hv : trusted.verified startEv.identity = some startEv) :
    step trusted r controlEv = (r, .noOp) := by
  apply rejected_envelope
  rw [hi, hv]
  intro h
  have hp := congrArg SourceEnvelope.payload (Option.some.inj h)
  rw [hs, hc] at hp
  cases hp

theorem empty_catalog_source_rejected (trusted : TrustedInputs) (r : Registry)
    (ev : SourceEnvelope) (h : ev.identity.immutableId = "") :
    step trusted r ev = (r, .noOp) := by
  simp [step, authorized, h, nonEmptyStr]

theorem liveSession_of_retired (r : Registry) (t : SessionRef) (gen : Nat) (stamp : Int)
    (h : r.retired t.key = true) : liveSession r t gen stamp = none := by
  cases hs : r.sessions t.key <;> simp [liveSession, writable, h, hs]

theorem admitted_of_receipt (r : Registry) (t : SessionRef) (gen : Nat) (stamp : Int)
    (id : EventId) (h : (r.receipts ⟨t.key, id⟩).isSome = true) :
    admittedSession r t gen stamp id = none := by
  cases hh : r.receipts ⟨t.key, id⟩ <;> simp_all [admittedSession, unseen]

theorem score_replay_rejected (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (t : SessionRef) (gen : Nat) (c : ScoreCompletion) (he : ev.payload = .turnScored t gen c)
    (h : (r.receipts ⟨t.key, .turnScored gen c.seq⟩).isSome = true ∨
      ev.stampMs ≤ cutoffMs trusted.nowMs ∨ r.retired t.key = true) :
    step trusted r ev = (r, .noOp) := by
  rcases h with hr | ht | hd
  · simp only [step, he, completeTurn, withAdmittedSession, admitted_of_receipt _ _ _ _ _ hr]
    split <;> rfl
  · have ht' : ¬ev.stampMs > cutoffMs trusted.nowMs := by omega
    simp [step, authorized, validEventTime, ht']
  · simp only [step, he, completeTurn, withAdmittedSession, admittedSession, liveSession_of_retired _ _ _ _ hd]
    split <;> rfl

theorem score_replay_below_watermark (trusted : TrustedInputs) (r : Registry)
    (ev : SourceEnvelope) (t : SessionRef) (gen : Nat) (c : ScoreCompletion) (s : SessionState)
    (he : ev.payload = .turnScored t gen c) (hs : r.sessions t.key = some s)
    (h : ev.stampMs ≤ s.watermarkMs) : step trusted r ev = (r, .noOp) := by
  have hwrite : writable r t.key s ev.stampMs = false := by
    have hg : ¬ ev.stampMs > s.watermarkMs := by omega
    simp [writable, hg]
  have hadm : admittedSession r t gen ev.stampMs (.turnScored gen c.seq) = none := by
    simp [admittedSession, liveSession, hs, hwrite]
  simp only [step, he, completeTurn, withAdmittedSession, hadm]
  split <;> rfl

theorem premature_retirement_rejected (trusted : TrustedInputs) (r : Registry)
    (ev : SourceEnvelope) (t : SessionRef) (gen : Nat)
    (he : ev.payload = .retire t gen) (h : isExpired r t.key trusted.nowMs = false) :
    step trusted r ev = (r, .noOp) := by
  simp only [step, he, withAdmittedSession]
  split
  · rfl
  · split <;> simp [h]

theorem reserve_reuses (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (t : SessionRef) (gen : Nat) (prompt : PromptIdentity) (s : SessionState) (res : TurnReservation)
    (he : ev.payload = .reserveTurn t gen prompt) (ha : authorized trusted ev = true)
    (hs : liveSession r t gen ev.stampMs = some s)
    (hr : r.reservations ⟨t.key, gen, prompt⟩ = some res) :
    step trusted r ev = (r, .reserved res.seq res.verdict) := by
  simp [step, he, reserveTurn, ha, hs, hr]

theorem reserve_floor (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (t : SessionRef) (gen : Nat) (prompt : PromptIdentity) (s : SessionState)
    (he : ev.payload = .reserveTurn t gen prompt)
    (hs : r.sessions t.key = some s)
    (hr : r.reservations ⟨t.key, gen, prompt⟩ = none)
    (ht : ev.stampMs ≤ s.latestPromptTsMs) :
    step trusted r ev = (r, .noOp) := by
  simp only [step, he, reserveTurn]
  split
  · rfl
  · split
    · rfl
    · rename_i cur hc
      have hcur := (liveSession_row hc).1
      rw [hs] at hcur
      cases hcur
      simp [hr, ht]

/-- The events and separately sampled times of one replay scenario. -/
structure ReplayRun where
  target : SessionRef
  gen : Nat
  completion : ScoreCompletion
  reserve : TrustedInputs × SourceEnvelope
  score : TrustedInputs × SourceEnvelope
  prune : TrustedInputs × SourceEnvelope
  retire : TrustedInputs × SourceEnvelope

def ReplayRun.key (run : ReplayRun) : ReservationKey :=
  ⟨run.target.key, run.gen, run.completion.prompt⟩

def ReplayRun.receipt (run : ReplayRun) : ReceiptKey :=
  ⟨run.target.key, .turnScored run.gen run.completion.seq⟩

/-- THM-SM-07: Every guard is checked against the state produced by the preceding
transition. Each replay is dispatched against that actual state. -/
theorem THM_SM_07 (run : ReplayRun) (r : Registry) (initial : SessionState)
    (hr : run.reserve.2.payload = .reserveTurn run.target run.gen run.completion.prompt)
    (har : authorized run.reserve.1 run.reserve.2 = true)
    (hlive : liveSession r run.target run.gen run.reserve.2.stampMs = some initial)
    (hfresh : r.reservations run.key = none)
    (hfloor : initial.latestPromptTsMs < run.reserve.2.stampMs)
    (hunseen : unseen r run.target.key (.reserveTurn run.gen run.completion.prompt) = true)
    (hc : run.score.2.payload = .turnScored run.target run.gen run.completion)
    (hac : authorized run.score.1 run.score.2 = true)
    (hp : run.prune.2.payload = .prune)
    (hap : authorized run.prune.1 run.prune.2 = true)
    (hcut : run.score.2.stampMs ≤ cutoffMs run.prune.1.nowMs)
    (ht : run.retire.2.payload = .retire run.target run.gen)
    (hat : authorized run.retire.1 run.retire.2 = true) :
    let reserved := step run.reserve.1 r run.reserve.2
    let crash := runTransaction run.score.1 reserved.1 run.score.2 .preCommitCrash
    let committed := runTransaction run.score.1 crash.1 run.score.2 .committedOmitted
    let pruned := step run.prune.1 committed.1 run.prune.2
    let retired := step run.retire.1 pruned.1 run.retire.2
    let reservation : TurnReservation :=
      ⟨run.reserve.2.stampMs, initial.nextTurnSeq, r.catalog run.target.scope, none⟩
    (∀ scoringSession, admittedSession crash.1 run.target run.gen run.score.2.stampMs
      run.receipt.eventId = some scoringSession →
      scoreAdmitted crash.1 scoringSession reservation run.completion run.score.2.stampMs = true →
      ∀ retiringSession, admittedSession pruned.1 run.target run.gen run.retire.2.stampMs
        (.retire run.gen run.retire.2.identity) = some retiringSession →
      retiringSession.controls.sessionPinned = false →
      isExpired pruned.1 run.target.key run.retire.1.nowMs = true →
      reserved.2 = .reserved initial.nextTurnSeq none ∧
      crash = (reserved.1, .noOp) ∧
      committed.2 = .noOp ∧
      committed.1.receipts run.receipt = some run.score.2.stampMs ∧
      step run.score.1 committed.1 run.score.2 = (committed.1, .noOp) ∧
      pruned.1.receipts run.receipt = none ∧
      step run.prune.1 pruned.1 run.score.2 = (pruned.1, .noOp) ∧
      retired.2 = .retireDelta run.target.key ∧
      step run.score.1 retired.1 run.score.2 = (retired.1, .noOp)) := by
  intro reserved crash committed pruned retired reservation cur hadm hscore old hadmRetire hunp hexp
  have hnf : ¬run.reserve.2.stampMs ≤ initial.latestPromptTsMs := by omega
  simp only [ReplayRun.key] at hfresh
  have hreserve : reserved.2 = .reserved initial.nextTurnSeq none ∧
      reserved.1.reservations run.key = some reservation := by
    simp [reserved, step, har, hr, reserveTurn, hlive, ReplayRun.key, hfresh, hunseen, hnf,
      reservation]
  have hfound : crash.1.reservations run.key = some reservation := hreserve.2
  simp only [ReplayRun.receipt] at hadm
  simp only [ReplayRun.key] at hfound
  have hreceipt : committed.1.receipts run.receipt = some run.score.2.stampMs := by
    simp [committed, runTransaction, step, hac, hc, completeTurn, withAdmittedSession,
      ReplayRun.receipt, hadm, hfound, hscore, storeSession, record]
  have hprune : pruned.1 = pruneRegistry committed.1 run.prune.1.nowMs := by
    simp [pruned, step, hap, hp]
  have hpruned : pruned.1.receipts run.receipt = none := by
    rw [hprune]
    have hf : run.score.2.stampMs ≤ max (cutoffMs run.prune.1.nowMs)
        (((committed.1.sessions run.receipt.session).map (·.watermarkMs)).getD
          (cutoffMs run.prune.1.nowMs)) := by omega
    simp [pruneRegistry, hreceipt, hf]
  have hretire : retired = (retireSession pruned.1 run.target.key, .retireDelta run.target.key) := by
    simp [retired, step, hat, ht, withAdmittedSession, hadmRetire, hunp, hexp]
  refine ⟨hreserve.1, rfl, rfl, hreceipt, ?_, hpruned, ?_, congrArg Prod.snd hretire, ?_⟩
  · apply score_replay_rejected _ _ _ _ _ _ hc
    left
    change (committed.1.receipts run.receipt).isSome = true
    simp [hreceipt]
  · exact score_replay_rejected _ _ _ _ _ _ hc (.inr (.inl hcut))
  · exact score_replay_rejected _ _ _ _ _ _ hc (.inr (.inr (by simp [hretire, retireSession])))

private def replayTarget : SessionRef := ⟨⟨"host", .root "session"⟩, ⟨"project", "worktree"⟩⟩
private def replayKey : ScopedKey := ⟨"root", "skill"⟩
private def replayRow : CatalogEntry := {
  activeKey := replayKey, fp := 2, digest := 3, bytes := 4, available := true, name := "Skill" }
private def replayCatalog : CatalogSnapshot := ⟨1, [("skill", replayRow)]⟩
private def replayPrompt : PromptIdentity := ⟨"prompt", 22⟩
private def replayReservationKey : ReservationKey := ⟨replayTarget.key, 1, replayPrompt⟩
private def replayScore : ScoreCompletion := {
  prompt := replayPrompt, seq := 1, topicSig := 33, driftReset := false,
  batch := [⟨replayKey, 2, 7600, 7600, .noul, false⟩] }

private def replayPolicy : Activation.PolicyParams :=
  ⟨6000, 7000, 3000, 5000, 2, 2, 128, by decide, by decide, by decide, by decide, by decide, by decide⟩

private def issued (authority : Authority) (id : String) (stamp : Int) (payload : Payload) :
    SourceEnvelope :=
  ⟨⟨authority, "issuer", id⟩, expectedScope payload, stamp, payload⟩

private def replayFrame := "Relevant skills:\n- Required: skill — Skill\nLoad with load_skill(skill_id).\n"

private def replayStart := issued .hostSession "start" 0 (.start replayTarget)
private def replayTrack := issued .hostSession "track" 1 (.trackWinner replayTarget 1 replayKey)
private def replayReserve := issued .hostSession "reserve" 3 (.reserveTurn replayTarget 1 replayPrompt)
private def replayComplete := issued .hostSession "score" 3 (.turnScored replayTarget 1 replayScore)
private def replayPrune := issued .localCatalogWriter "prune" (3 + pruneHorizonMs) .prune
private def replayRetire := issued .scheduler "retire" (3 + pruneHorizonMs) (.retire replayTarget 1)

private def replayTrust (nowMs : Int) : TrustedInputs :=
  { verified := fun id => [replayStart, replayTrack, replayReserve, replayComplete, replayPrune,
      replayRetire].find? (fun ev => decide (ev.identity = id))
    nowMs := nowMs
    policy := replayPolicy }

private def preparedSession : Registry :=
  let empty : Registry := { catalog := updateFn (fun _ => {}) replayTarget.scope replayCatalog }
  let started := (step (replayTrust 0) empty replayStart).1
  (step (replayTrust 1) started replayTrack).1

private def replayReserved := (step (replayTrust 2) preparedSession replayReserve).1

private def replayObserved := discoveredBinding replayKey 2 1
private def replayReservedSession : SessionState :=
  { setBinding (initSession replayTarget .root) replayKey replayObserved with
      latestPromptTsMs := 3
      nextTurnSeq := 2 }

private def replayInput : ScoreInputs :=
  ⟨replayReserved, replayReservedSession, replayScore, replayPolicy⟩

private def replayVerdict : TurnVerdict :=
  ⟨[replayKey], [], replayFrame, .packedFull, replayScore.batch⟩

private theorem replay_packing : replayInput.verdict = replayVerdict := by
  let obs : ScoreObs := ⟨replayKey, 2, 7600, 7600, .noul, false⟩
  let cand := { candidateFor replayReservedSession replayRow obs replayObserved with
    pushEmissionEligible := true }
  have hc : (replayScore.batch.filterMap (fun o => do
      let b ← replayInput.session.bindings o.key
      let (candidate, _) ← replayInput.prepare o b
      some candidate)) = [cand] := rfl
  have hr : Activation.selectRequired replayPolicy true [cand] = [cand] := rfl
  have ho : Activation.selectOptional replayPolicy true [cand] [cand] = [] := rfl
  have hf : Activation.frameTokens (Activation.renderFullFrame [cand] []) ≤
      replayPolicy.maxRecommendationTokens := by decide +revert
  unfold ScoreInputs.verdict
  change _ = replayVerdict
  simp only [show replayInput.completion = replayScore from rfl, hc, Activation.evaluatePush,
    show replayInput.policy = replayPolicy from rfl, show replayInput.reset = true from rfl,
    Activation.sortCandidates, Activation.insertCand, hr, ho, Activation.packFrame]
  rw [Activation.packFrameNonEmpty]
  simp only [hf, ↓reduceIte]
  rfl

private def replayCommitted (v : TurnVerdict) : Registry :=
  let write : SessionWrite := ⟨replayTarget.key, .turnScored 1 1, 3, 3⟩
  let res : TurnReservation := ⟨3, 1, replayCatalog, some v⟩
  { storeSession replayReserved write (replayInput.updatedSession v) with
      reservations := updateFn replayReserved.reservations replayReservationKey (some res) }

private theorem replay_scored :
    step (replayTrust 3) replayReserved replayComplete =
      (replayCommitted replayVerdict, .pushRec replayTarget.key [replayKey] 1 replayFrame) := by
  change (replayCommitted replayInput.verdict,
    if (replayInput.verdict.required ++ replayInput.verdict.optional).isEmpty then Effect.noOp
    else Effect.pushRec replayTarget.key (replayInput.verdict.required ++ replayInput.verdict.optional)
      1 replayInput.verdict.frame) = _
  rw [replay_packing]
  rfl

/-- A non-vacuous replay trace that packs a frame and prunes at the inclusive cutoff. -/
private theorem replay_trace_witness :
    let reserved := step (replayTrust 2) preparedSession replayReserve
    let duplicate := step (replayTrust 2) reserved.1 replayReserve
    let crash := runTransaction (replayTrust 3) duplicate.1 replayComplete .preCommitCrash
    let retry := runTransaction (replayTrust 3) crash.1 replayComplete .committedEmitted
    let omitted := runTransaction (replayTrust 3) crash.1 replayComplete .committedOmitted
    let atCutoff := replayTrust (3 + pruneHorizonMs)
    let pruned := step atCutoff omitted.1 replayPrune
    let retired := step atCutoff pruned.1 replayRetire
    let receipt : ReceiptKey := ⟨replayTarget.key, .turnScored 1 1⟩
    reserved.2 = .reserved 1 none ∧
    duplicate = (reserved.1, .reserved 1 none) ∧
    crash = (duplicate.1, .noOp) ∧
    (∃ frame, retry.2 = .pushRec replayTarget.key [replayKey] 1 frame ∧
      (retry.1.reservations replayReservationKey).map
        (fun res => res.verdict.map (·.frame)) = some (some frame)) ∧
    retry.1 = omitted.1 ∧ omitted.2 = .noOp ∧
    omitted.1.receipts receipt = some 3 ∧
    step (replayTrust 3) omitted.1 replayComplete = (omitted.1, .noOp) ∧
    pruned.1.receipts receipt = none ∧ pruned.1.reservations replayReservationKey = none ∧
    (pruned.1.sessions replayTarget.key).map (·.watermarkMs) = some 3 ∧
    step atCutoff pruned.1 replayComplete = (pruned.1, .noOp) ∧
    step (replayTrust 3) pruned.1 replayComplete = (pruned.1, .noOp) ∧
    retired.2 = .retireDelta replayTarget.key ∧ retired.1.retired replayTarget.key = true ∧
    (retired.1.sessions replayTarget.key).isNone = true ∧
    step (replayTrust 3) retired.1 replayComplete = (retired.1, .noOp) ∧
    (∀ trusted r ev t gen c, ev.payload = .turnScored t gen c →
      (r.receipts ⟨t.key, .turnScored gen c.seq⟩).isSome = true ∨
        ev.stampMs ≤ cutoffMs trusted.nowMs ∨ r.retired t.key = true →
      step trusted r ev = (r, .noOp)) := by
  refine ⟨rfl, rfl, rfl, ?_, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl,
    score_replay_rejected⟩
  change ∃ frame, (step (replayTrust 3) replayReserved replayComplete).2 =
      .pushRec replayTarget.key [replayKey] 1 frame ∧
    ((step (replayTrust 3) replayReserved replayComplete).1.reservations replayReservationKey).map
      (fun res => res.verdict.map (·.frame)) = some (some frame)
  rw [replay_scored]
  exact ⟨replayFrame, rfl, rfl⟩

/-- THM-SM-08: An accepted fork binds the child identity to the parent and initializes
exact Start defaults. Only the child row and the parent's receipt/activity are added. -/
theorem THM_SM_08 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (parent : SessionRef) (gen : Nat) (child : ChildIdentity) (s : SessionState)
    (he : ev.payload = .fork parent gen child) (ha : authorized trusted ev = true)
    (hp : admittedSession r parent gen ev.stampMs (.forkOp gen child.identity.key) = some s)
    (hf : r.retired child.identity.key = false) (hc : r.sessions child.identity.key = none) :
    let out := step trusted r ev
    child.parent = parent ∧ child.identity.scope = parent.scope ∧
    child.identity.key.harnessId = parent.key.harnessId ∧
    out.1.sessions child.identity.key = some (initSession child.identity (.child parent.key) ev.stampMs) ∧
    (∀ k, (initSession child.identity (.child parent.key) ev.stampMs).bindings k = none) ∧
    out.1.sessions parent.key = some s ∧
    (∀ k, k ≠ child.identity.key → out.1.sessions k = r.sessions k) ∧
    out.1.receipts ⟨parent.key, .forkOp gen child.identity.key⟩ = some ev.stampMs ∧
    step trusted out.1 ev = (out.1, .noOp) := by
  have hv : child.validFor parent = true := by
    unfold authorized at ha
    simp only [Bool.and_eq_true] at ha
    simpa [he, validPayloadIds] using ha.1.1.2
  have facts : child.parent = parent ∧ child.identity.scope = parent.scope ∧
      child.identity.key.harnessId = parent.key.harnessId ∧ child.identity.key ≠ parent.key := by
    unfold ChildIdentity.validFor at hv
    split at hv
    · cases hv
    · exact (Bool.and_eq_true _ _ |>.mp hv).2 |> of_decide_eq_true
  simp only [step, he, ha, withAdmittedSession, hp, hf, hc, Option.isSome_none,
    Bool.false_or, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
  refine ⟨facts.1, facts.2.1, facts.2.2.1, by simp, (fun _ => rfl), ?_, ?_, by simp [record], ?_⟩
  · rw [updateFn_ne _ _ _ _ (Ne.symm facts.2.2.2)]
    exact (admittedSession_row hp).1
  · intro k hk
    exact updateFn_ne _ _ _ _ hk
  · have hreceipt : ∀ r' : Registry,
        r'.receipts ⟨parent.key, .forkOp gen child.identity.key⟩ = some ev.stampMs →
        admittedSession r' parent gen ev.stampMs (.forkOp gen child.identity.key) = none := by
      intro r' h
      apply admitted_of_receipt
      simp [h]
    rw [hreceipt _ (by simp [record])]

private theorem terminal_rejected (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (rep : TerminalReport) (s : SessionState) (b : BindingState)
    (he : ev.payload = .loadTerminal rep) (hs : r.sessions rep.tuple.target.key = some s)
    (hb : s.bindings rep.tuple.scopedKey = some b)
    (hr : terminalOk r s b rep trusted.nowMs = false) :
    step trusted r ev = (r, .noOp) := by
  simp only [step, he, finishLoad, withAdmittedSession]
  split
  · rfl
  · split
    · rfl
    · rename_i cur hc
      have hcur := (admittedSession_row hc).1
      rw [hs] at hcur
      cases hcur
      simp [hb, hr]

private theorem terminal_checks (r : Registry) (s : SessionState) (b : BindingState)
    (rep : TerminalReport) (time : Int) (h : terminalOk r s b rep time = true) :
    b.gen = s.gen ∧ rep.tuple.scopedKey = b.key ∧ activeFpOf r s b.key = some b.fp := by
  cases hp : b.pending <;> cases he : activeEntry r s b.key.skillId <;> simp [terminalOk, hp, he] at h
  rcases h with ⟨⟨⟨_, _, hk, ha, hg, _, _, hf, _, _⟩, hav⟩, _⟩
  exact ⟨hg, hk, by simp [activeFpOf, he, ha, hav, hf]⟩

private theorem native_read_establishes_presence (trusted : TrustedInputs) (r : Registry)
    (ev : SourceEnvelope) (rep : NativeReadReport) (s : SessionState) (b : BindingState)
    (he : ev.payload = .nativeReadObserved rep) (ha : authorized trusted ev = true)
    (hadm : admittedSession r rep.target rep.gen ev.stampMs (.nativeRead rep.gen rep.toolUseId) = some s)
    (hb : s.bindings rep.scopedKey = some b) (hNative : nativeReadOk r s b rep trusted.nowMs = true) :
    let r' := (step trusted r ev).1
    ∃ s' b', r'.sessions rep.target.key = some s' ∧
      s'.bindings b.key = some b' ∧ b'.pending = none ∧ isPresentInContext r' s' b' := by
  have facts : rep.scopedKey = b.key ∧ b.gen = s.gen ∧ b.pending = none ∧
      activeFpOf r s b.key = some b.fp := by
    cases hc : activeEntry r s b.key.skillId with
    | none => simp [nativeReadOk, hc] at hNative
    | some row =>
        simp [nativeReadOk, hc] at hNative
        have hrow : row.activeKey = b.key ∧ row.available = true ∧ b.fp = row.fp := by grind
        exact ⟨by grind, by grind, by grind, by simp [activeFpOf, hc, hrow.1, hrow.2.1, hrow.2.2]⟩
  obtain ⟨hk, hg, hp, hf⟩ := facts
  simp only [step, he, ha, observeNativeRead, withAdmittedSession, hadm, hb, hNative,
    Bool.not_true, Bool.false_eq_true, ↓reduceIte]
  split
  · rename_i h
    exact ⟨s, b, by simp [storeSession], hk ▸ hb, hp, h, hg, hf⟩
  · let delivered := { b with
      state := .delivered
      evidence := some ⟨.nativeRead, rep.receiptTsMs, rep.digest, rep.bytes⟩ }
    refine ⟨setBinding s rep.scopedKey delivered, delivered, by simp [storeSession, delivered],
      by simp [setBinding, hk], hp, rfl, hg, hf⟩

/-- THM-SM-09: A successful full terminal transition establishes current delivery.
Independent display evidence for a different invocation cannot complete a new invocation. -/
theorem THM_SM_09 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (rep : TerminalReport) (rec : HostVisibleReceipt) (s : SessionState) (b : BindingState)
    (he : ev.payload = .loadTerminal rep) (ho : rep.outcome = .fullSuccess rec)
    (hs : r.sessions rep.tuple.target.key = some s) (hb : s.bindings rep.tuple.scopedKey = some b) :
    (authorized trusted ev = true →
      admittedSession r rep.tuple.target rep.tuple.gen ev.stampMs
        (.loadTerminal rep.tuple.gen rep.tuple.invocation rep.outcome.kind) = some s →
      terminalOk r s b rep trusted.nowMs = true →
      let out := step trusted r ev
      ∃ s' b', out.2 = .notifyUi rep.tuple.target.key ∧
        out.1.sessions rep.tuple.target.key = some s' ∧ s'.bindings b.key = some b' ∧
        b'.pending = none ∧ isPresentInContext out.1 s' b') ∧
    (∀ p, b.pending = some p → rec.tuple.invocation ≠ p.tuple.invocation →
      step trusted r ev = (r, .noOp)) ∧
    (∀ nativeEv native nativeSession nativeBinding,
      nativeEv.payload = .nativeReadObserved native → authorized trusted nativeEv = true →
      admittedSession r native.target native.gen nativeEv.stampMs
        (.nativeRead native.gen native.toolUseId) = some nativeSession →
      nativeSession.bindings native.scopedKey = some nativeBinding →
      nativeReadOk r nativeSession nativeBinding native trusted.nowMs = true →
      let r' := (step trusted r nativeEv).1
      ∃ s' b', r'.sessions native.target.key = some s' ∧
        s'.bindings nativeBinding.key = some b' ∧ b'.pending = none ∧ isPresentInContext r' s' b') := by
  refine ⟨?_, ?_, native_read_establishes_presence trusted r⟩
  · intro ha hadm ht
    have ⟨hg, hk, hf⟩ := terminal_checks r s b rep trusted.nowMs ht
    simp only [step, he, ha, finishLoad, withAdmittedSession, hadm, hb, ht, Bool.not_true, Bool.false_eq_true,
      ↓reduceIte, storeSession, updateFn_self, Option.some.injEq, true_and]
    refine ⟨_, applyTerminalOutcome b rep, rfl, ?_, by simp [applyTerminalOutcome, ho], ?_⟩
    · simp [setBinding, hk]
    · exact ⟨by simp [applyTerminalOutcome, ho], by simpa [applyTerminalOutcome, ho, setBinding] using hg,
        by simpa [applyTerminalOutcome, ho, setBinding, activeFpOf, activeEntry, record,
          setPendingNativeOrigin] using hf⟩
  · intro p hp hi
    apply terminal_rejected trusted r ev rep s b he hs hb
    have hdiff : rec.tuple ≠ p.tuple := fun h => hi (congrArg LoadTuple.invocation h)
    cases hc : activeEntry r s b.key.skillId <;> simp [terminalOk, hp, hc, validTerminalEvidence, ho, hdiff]

/-- THM-SM-10: Timeout requires the trusted scheduler and strictly elapsed deadline.
Terminal reports with mismatched evidence and rejected native reads leave the registry unchanged. -/
theorem THM_SM_10 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (s : SessionState) (b : BindingState) :
    (∀ rep, ev.payload = .loadTerminal rep →
      r.sessions rep.tuple.target.key = some s → s.bindings rep.tuple.scopedKey = some b →
      terminalOk r s b rep trusted.nowMs = false → step trusted r ev = (r, .noOp)) ∧
    (∀ rep, ev.payload = .loadTerminal rep → rep.outcome = .timedOut →
      ev.identity.authority ≠ .scheduler → step trusted r ev = (r, .noOp)) ∧
    (∀ rep p, ev.payload = .loadTerminal rep → rep.outcome = .timedOut →
      r.sessions rep.tuple.target.key = some s → s.bindings rep.tuple.scopedKey = some b →
      b.pending = some p → trusted.nowMs ≤ p.deadlineMs → step trusted r ev = (r, .noOp)) ∧
    (∀ rep, ev.payload = .nativeReadObserved rep →
      r.sessions rep.target.key = some s → s.bindings rep.scopedKey = some b →
      nativeReadOk r s b rep trusted.nowMs = false → step trusted r ev = (r, .noOp)) ∧
    (∀ rep, (∀ rec, rep.outcome ≠ .fullSuccess rec) →
      (applyTerminalOutcome b rep).state = .unknown ∧ (applyTerminalOutcome b rep).pending = none) := by
  refine ⟨fun rep => terminal_rejected trusted r ev rep s b, ?_, ?_, ?_, ?_⟩
  · intro rep he ho ha
    cases rep
    simp_all [step, authorized, expectedAuthority]
  · intro rep p he ho hs hb hp ht
    apply terminal_rejected trusted r ev rep s b he hs hb
    have h : ¬p.deadlineMs < trusted.nowMs := by omega
    cases hc : activeEntry r s b.key.skillId <;> simp [terminalOk, validTerminalEvidence, hp, hc, ho, h]
  · intro rep he hs hb hr
    simp only [step, he, observeNativeRead, withAdmittedSession]
    split
    · rfl
    · split
      · rfl
      · rename_i cur hc
        have hcur := (admittedSession_row hc).1
        rw [hs] at hcur
        cases hcur
        simp [hb, hr]
  · intro rep hn
    cases h : rep.outcome <;> simp_all [applyTerminalOutcome]

/-- THM-SM-11: A recommendation cannot recur without a same-turn re-ask or armed cooldown. -/
theorem THM_SM_11 (b : BindingState) (seq : TurnSeq) (reask : Bool)
    (hrec : b.state = .recommended) (hno : reask = false)
    (hcool : ¬ (b.reentryArmed = true ∧ cooldownElapsed b seq = true)) :
    canEmitRecommendation b seq reask = false := by
  cases ha : b.reentryArmed <;> cases hc : cooldownElapsed b seq <;>
    simp_all [canEmitRecommendation]

/-- THM-SM-12: Every transition preserves or advances the generation of surviving sessions. -/
theorem THM_SM_12 (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (key : SessionKey) (s s' : SessionState)
    (hs : r.sessions key = some s) (hs' : (step trusted r ev).1.sessions key = some s') :
    s.gen ≤ s'.gen :=
  (step_progress trusted r ev key s s' hs hs').1

private def replayTuple : LoadTuple := ⟨replayTarget, replayKey, .mcp, 11, 2, 1, 3, 4, ""⟩
private def replayRequest := issued .hostSession "load" 4 (.requestLoad ⟨replayTuple, 9, true⟩)
private def replayTerminal := issued .hostSession "terminal" 5
  (.loadTerminal ⟨replayTuple, .fullSuccess ⟨replayTuple, true, true, 5⟩⟩)

theorem session_reachability_fresh_to_delivered :
    let reserved := (step (replayTrust 2) preparedSession replayReserve).1
    let scored := step (replayTrust 3) reserved replayComplete
    let trusted := fun now => { replayTrust now with
      verified := fun id => [replayRequest, replayTerminal].find? (fun ev => decide (ev.identity = id)) }
    let staged := step (trusted 4) scored.1 replayRequest
    let delivered := step (trusted 5) staged.1 replayTerminal
    (∃ frame, scored.2 = .pushRec replayTarget.key [replayKey] 1 frame) ∧
    ((scored.1.sessions replayTarget.key).bind (·.bindings replayKey)).map (·.state) = some .recommended ∧
    ((staged.1.sessions replayTarget.key).bind (·.bindings replayKey)).map (·.state) = some .loadRequested ∧
    delivered.2 = .notifyUi replayTarget.key ∧
    ∃ s b, delivered.1.sessions replayTarget.key = some s ∧ s.bindings replayKey = some b ∧
      isPresentInContext delivered.1 s b := by
  dsimp only
  change _ ∧ _ ∧ _ ∧ _ ∧ _
  have hscore := replay_scored
  unfold replayReserved at hscore
  rw [hscore]
  refine ⟨⟨replayFrame, rfl⟩, rfl, rfl, rfl, _, _, rfl, rfl, rfl, rfl, rfl⟩

/-- An authenticated first arrival retains its source generation through invalidation.
A retained request identity blocks any generation until the inclusive prune boundary. -/
theorem gateway_request_replay (r : Registry) (t : SessionRef) (s : SessionState)
    (inv gen : Nat) (stamp now : Int) (hs : r.sessions t.key = some s)
    (hr : r.receipts ⟨t.key, .requestLoad inv⟩ = some stamp)
    (cut : stamp ≤ cutoffMs now) :
    let advanced := {r with sessions := updateFn r.sessions t.key ((r.sessions t.key).map (fun state => invalidateSession state now))}
    let pruned := pruneRegistry advanced now
    admittedSession advanced t s.gen stamp (.requestLoad (inv + 1)) = none ∧
    admittedSession advanced t gen stamp (.requestLoad inv) = none ∧
    pruned.receipts ⟨t.key, .requestLoad inv⟩ = none ∧
    admittedSession pruned t gen stamp (.requestLoad inv) = none := by
  dsimp only
  rw [hs, Option.map_some]
  have floor : stamp ≤ max (cutoffMs now) s.watermarkMs := by omega
  refine ⟨?_, ?_, ?_, ?_⟩
  · simp [admittedSession, liveSession, invalidateSession]
  · simp [admittedSession, unseen, hr]
  · simp [pruneRegistry, hr, invalidateSession, floor]
  · simp [admittedSession, liveSession, pruneRegistry, writable, invalidateSession]
    intro _ _ _ h
    omega

end SkillIssueFormal.Session
