import SkillIssueFormal.Session.Transitions.Scoring
import SkillIssueFormal.Session.Transitions.Delivery

/-! Verified dispatch and atomic session updates. -/

namespace SkillIssueFormal.Session

inductive Effect where
  | noOp
  | reserved (seq : TurnSeq) (previousVerdict : Option TurnVerdict)
  | pushRec (session : SessionKey) (keys : List ScopedKey) (seq : TurnSeq) (frame : String)
  | notifyUi (session : SessionKey)
  | catalogUiDelta (scope : ProjectScope) (revision : Nat)
  | retireDelta (session : SessionKey)
deriving DecidableEq, Repr

def validEventTime (stamp nowMs : Int) : Bool :=
  decide (0 ≤ stamp ∧ stamp ≤ nowMs + futureSkewMs ∧ stamp > cutoffMs nowMs)

def expectedAuthority : Payload → Authority
  | .catalogChanged _ | .prune => .localCatalogWriter
  | .setControl .. => .controlChannel
  | .retire .. => .scheduler
  | .loadTerminal ⟨_, .timedOut⟩ => .scheduler
  | _ => .hostSession

def expectedScope : Payload → SourceScope
  | .start t | .fork t .. | .trackWinner t .. | .contextInvalidated t ..
  | .reserveTurn t .. | .turnScored t .. | .setControl t .. | .retire t .. => .session t
  | .catalogChanged b => .catalog b.scope
  | .requestLoad p => .session p.tuple.target (some p.tuple.channel)
  | .loadTerminal rep => .session rep.tuple.target (some rep.tuple.channel)
  | .nativeReadObserved rep => .session rep.target (some .nativeRead)
  | .prune => .maintenance

def SourceScope.valid : SourceScope → Bool
  | .session t _ => t.valid
  | .catalog p => p.valid
  | .maintenance => true

def validPayloadIds : Payload → Bool
  | .start t => match t.key.host with
      | .root _ => true
      | .child _ => false
  | .fork parent _ child => child.validFor parent
  | .trackWinner _ _ k => k.valid
  | .catalogChanged batch => batch.expected.valid && batch.replacement.valid
  | .reserveTurn _ _ prompt => nonEmptyStr prompt.immutableId
  | .turnScored _ _ c => nonEmptyStr c.prompt.immutableId && c.batch.all (·.key.valid)
  | .requestLoad p => p.tuple.valid
  | .loadTerminal rep =>
      rep.tuple.valid && match rep.outcome with
      | .fullSuccess receipt => receipt.tuple.valid
      | _ => true
  | .nativeReadObserved rep => rep.scopedKey.valid && nonEmptyStr rep.toolUseId
  | .setControl _ _ seq c => decide (seq ≠ 0) && c.valid
  | _ => true

def authorized (trusted : TrustedInputs) (ev : SourceEnvelope) : Bool :=
  nonEmptyStr ev.identity.issuerId &&
  nonEmptyStr ev.identity.immutableId &&
  ev.scope.valid &&
  decide (ev.identity.authority = expectedAuthority ev.payload ∧ ev.scope = expectedScope ev.payload) &&
  validPayloadIds ev.payload &&
  decide (trusted.verified ev.identity = some ev) &&
  validEventTime ev.stampMs trusted.nowMs

def writable (r : Registry) (key : SessionKey) (s : SessionState) (stamp : Int) : Bool :=
  !r.retired key && decide (stamp > s.watermarkMs)

def unseen (r : Registry) (key : SessionKey) (id : EventId) : Bool :=
  (r.receipts ⟨key, id⟩).isNone

def touch (r : Registry) (key : SessionKey) (nowMs : Int) : SessionKey → Option Int :=
  updateFn r.activity key (some (max nowMs ((r.activity key).getD nowMs)))

def record (r : Registry) (key : SessionKey) (id : EventId) (stamp nowMs : Int) : Registry :=
  { r with receipts := updateFn r.receipts ⟨key, id⟩ (some stamp), activity := touch r key nowMs }

structure SessionWrite where
  key : SessionKey
  id : EventId
  stampMs : Int
  nowMs : Int

def storeSession (r : Registry) (w : SessionWrite) (s : SessionState) : Registry :=
  { record r w.key w.id w.stampMs w.nowMs with
      sessions := updateFn r.sessions w.key (some s) }

def liveSession (r : Registry) (target : SessionRef) (gen : Nat) (stamp : Int) :
    Option SessionState :=
  (r.sessions target.key).filter (fun s =>
    decide (s.identity = target ∧ s.gen = gen) && writable r target.key s stamp)

def admittedSession (r : Registry) (target : SessionRef) (gen : Nat) (stamp : Int)
    (id : EventId) : Option SessionState :=
  (liveSession r target gen stamp).filter (fun _ => unseen r target.key id)

def setBinding (s : SessionState) (k : ScopedKey) (b : BindingState) : SessionState :=
  { s with bindings := updateFn s.bindings k (some b) }

def invalidateBindingForGen (gen : Nat) (b : BindingState) : BindingState :=
  { discoveredBinding b.key b.fp gen with
      state := if b.state = .discovered then .discovered else .stale }

def invalidateSession (s : SessionState) : SessionState :=
  { initSession s.identity s.role with
      gen := s.gen + 1
      controls := s.controls
      watermarkMs := s.watermarkMs
      bindings := fun k => (s.bindings k).map (invalidateBindingForGen (s.gen + 1)) }

def invalidateBindingForCatalog (b : BindingState) (newEntry : Option CatalogEntry) : BindingState :=
  let nextFp := match newEntry with
    | some e => if e.activeKey = b.key ∧ e.available then e.fp else b.fp
    | none => b.fp
  { invalidateBindingForGen b.gen b with fp := nextFp, lastAppliedTurnSeq := b.lastAppliedTurnSeq }

def updateSessionForCatalog (scope : ProjectScope) (oldSnap newSnap : CatalogSnapshot)
    (s : SessionState) : SessionState :=
  if s.identity.scope ≠ scope then s
  else { s with bindings := fun k =>
    let oldE := oldSnap.activeBySkill k.skillId
    let newE := newSnap.activeBySkill k.skillId
    if entryInvalidates oldE newE then
      match s.bindings k, newE with
      | some b, _ => some (invalidateBindingForCatalog b newE)
      | none, some e =>
          if e.activeKey = k ∧ e.available then some (discoveredBinding k e.fp s.gen) else none
      | none, none => none
    else s.bindings k }

def allowedCatalogChange (r : Registry) (b : CatalogBatch) : Bool :=
  decide (r.catalog b.scope = b.expected ∧ b.replacement.revision = b.expected.revision + 1)

def pruneRegistry (r : Registry) (nowMs : Int) : Registry :=
  let cut := cutoffMs nowMs
  let watermark := fun k => max cut (((r.sessions k).map (·.watermarkMs)).getD cut)
  { r with
      sessions := fun k => (r.sessions k).map (fun s => { s with watermarkMs := watermark k })
      receipts := fun k => (r.receipts k).filter (fun ts => decide (ts > watermark k.session))
      reservations := fun k =>
        (r.reservations k).filter (fun res => decide (res.stampMs > watermark k.session)) }

def isExpired (r : Registry) (key : SessionKey) (nowMs : Int) : Bool :=
  match r.activity key with
  | none => false
  | some last => decide (last ≤ cutoffMs nowMs)

def retireSession (r : Registry) (key : SessionKey) : Registry :=
  { r with
      sessions := updateFn r.sessions key none
      retired := updateFn r.retired key true
      activity := updateFn r.activity key none
      receipts := fun k => if k.session = key then none else r.receipts k
      reservations := fun k => if k.session = key then none else r.reservations k }

def withAdmittedSession (r : Registry) (w : SessionWrite) (target : SessionRef)
    (gen : Nat) (apply : SessionState → Registry × Effect) : Registry × Effect :=
  match admittedSession r target gen w.stampMs w.id with
  | none => (r, .noOp)
  | some s => apply s

def reserveTurn (r : Registry) (w : SessionWrite) (target : SessionRef)
    (gen : Nat) (prompt : PromptIdentity) : Registry × Effect :=
  match liveSession r target gen w.stampMs with
  | none => (r, .noOp)
  | some s =>
      let key : ReservationKey := ⟨target.key, gen, prompt⟩
      match r.reservations key with
      | some res => (r, .reserved res.seq res.verdict)
      | none =>
          if w.stampMs ≤ s.latestPromptTsMs || !unseen r target.key w.id then (r, .noOp)
          else
            let res : TurnReservation := ⟨w.stampMs, s.nextTurnSeq, r.catalog target.scope, none⟩
            let s' := { s with nextTurnSeq := s.nextTurnSeq + 1, latestPromptTsMs := w.stampMs }
            ({ storeSession r w s' with
                reservations := updateFn r.reservations key (some res) }, .reserved res.seq none)

def completeTurn (r : Registry) (w : SessionWrite) (target : SessionRef)
    (gen : Nat) (completion : ScoreCompletion) (policy : Activation.PolicyParams) : Registry × Effect :=
  withAdmittedSession r w target gen fun s =>
    let key : ReservationKey := ⟨target.key, gen, completion.prompt⟩
    match r.reservations key with
    | none => (r, .noOp)
    | some res =>
        if !scoreAdmitted r s res completion w.stampMs then (r, .noOp)
        else
          let input := ScoreInputs.mk r s completion policy
          let verdict := input.verdict
          let s' := input.updatedSession verdict
          let r' := { storeSession r w s' with
            reservations := updateFn r.reservations key (some { res with verdict := some verdict }) }
          let keys := verdict.required ++ verdict.optional
          (r', if keys.isEmpty then .noOp else .pushRec target.key keys completion.seq verdict.frame)

def setPendingNativeOrigin (r : Registry) (t : LoadTuple)
    (terminal : Option TerminalClass) : Registry :=
  { r with pendingNativeOrigins :=
    if t.channel = .nativeRead then
      updateFn r.pendingNativeOrigins t.nativeOriginKey (some ⟨t, terminal⟩)
    else r.pendingNativeOrigins }

def stageLoad (r : Registry) (w : SessionWrite) (pending : PendingLoad) : Registry × Effect :=
  let t := pending.tuple
  withAdmittedSession r w t.target t.gen fun s =>
    match s.bindings t.scopedKey with
    | none => (r, .noOp)
    | some b =>
        if !loadRequestOk r s b pending w.nowMs then (r, .noOp)
        else
          let s' := setBinding s t.scopedKey { b with state := .loadRequested, pending := some pending }
          (storeSession (setPendingNativeOrigin r t none) w
            { s' with seenInvocations := t.invocation :: s.seenInvocations },
            .noOp)

def finishLoad (r : Registry) (w : SessionWrite) (rep : TerminalReport) : Registry × Effect :=
  let t := rep.tuple
  withAdmittedSession r w t.target t.gen fun s =>
    match s.bindings t.scopedKey with
    | none => (r, .noOp)
    | some b =>
        if !terminalOk r s b rep w.nowMs then (r, .noOp)
        else (storeSession (setPendingNativeOrigin r t (some rep.outcome.kind)) w
          (setBinding s t.scopedKey (applyTerminalOutcome b rep)),
          .notifyUi t.target.key)

def observeNativeRead (r : Registry) (w : SessionWrite) (rep : NativeReadReport) : Registry × Effect :=
  withAdmittedSession r w rep.target rep.gen fun s =>
    match s.bindings rep.scopedKey with
    | none => (r, .noOp)
    | some b =>
        if !nativeReadOk r s b rep w.nowMs then (r, .noOp)
        else if b.state = .delivered then (storeSession r w s, .noOp)
        else
          let b' := { b with
            state := .delivered
            evidence := some ⟨.nativeRead, rep.receiptTsMs, rep.digest, rep.bytes⟩ }
          (storeSession r w (setBinding s rep.scopedKey b'), .notifyUi rep.target.key)

def step (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope) : Registry × Effect :=
  if !authorized trusted ev then (r, .noOp)
  else
    let now := trusted.nowMs
    let stamp := ev.stampMs
    let write := fun (target : SessionRef) id => SessionWrite.mk target.key id stamp now
    match ev.payload with
    | .start target =>
        let id := EventId.initialStart ev.identity
        if r.retired target.key || (r.sessions target.key).isSome || !unseen r target.key id then
          (r, .noOp)
        else (storeSession r (write target id) (initSession target .root), .noOp)
    | .fork parent gen child =>
        let id := EventId.forkOp gen child.identity.key
        withAdmittedSession r (write parent id) parent gen fun _ =>
          let key := child.identity.key
          if r.retired key || (r.sessions key).isSome then (r, .noOp)
          else
            let r' := record r parent.key id stamp now
            ({ r' with
                sessions := updateFn r.sessions key (some (initSession child.identity (.child parent.key)))
                activity := touch r' key now }, .noOp)
    | .trackWinner target gen key =>
        let id := EventId.trackWinner gen ev.identity
        withAdmittedSession r (write target id) target gen fun s =>
          match activeFpOf r s key, s.bindings key with
          | some fp, none =>
              (storeSession r (write target id) (setBinding s key (discoveredBinding key fp gen)), .noOp)
          | _, _ => (r, .noOp)
    | .contextInvalidated target gen =>
        let id := EventId.contextInvalidated gen ev.identity
        withAdmittedSession r (write target id) target gen fun s =>
          (storeSession r (write target id) (invalidateSession s), .notifyUi target.key)
    | .catalogChanged batch =>
        if !allowedCatalogChange r batch then (r, .noOp)
        else
          ({ r with
              catalog := updateFn r.catalog batch.scope batch.replacement
              sessions := fun k => (r.sessions k).map
                (updateSessionForCatalog batch.scope batch.expected batch.replacement) },
            .catalogUiDelta batch.scope batch.replacement.revision)
    | .reserveTurn target gen prompt =>
        reserveTurn r (write target (.reserveTurn gen prompt)) target gen prompt
    | .turnScored target gen completion =>
        completeTurn r (write target (.turnScored gen completion.seq)) target gen completion trusted.policy
    | .requestLoad pending =>
        let t := pending.tuple
        stageLoad r (write t.target (.requestLoad t.gen t.invocation)) pending
    | .loadTerminal rep =>
        let t := rep.tuple
        finishLoad r (write t.target (.loadTerminal t.gen t.invocation rep.outcome.kind)) rep
    | .nativeReadObserved rep =>
        observeNativeRead r (write rep.target (.nativeRead rep.gen rep.toolUseId)) rep
    | .setControl target gen seq controls =>
        let id := EventId.setControl gen seq
        withAdmittedSession r (write target id) target gen fun s =>
          (storeSession r (write target id) { s with controls }, .notifyUi target.key)
    | .retire target gen =>
        let id := EventId.retire gen ev.identity
        withAdmittedSession r (write target id) target gen fun s =>
          if s.controls.sessionPinned || !isExpired r target.key now then (r, .noOp)
          else (retireSession r target.key, .retireDelta target.key)
    | .prune => (pruneRegistry r now, .noOp)

inductive TxOutcome where
  | preCommitCrash
  | committedOmitted
  | committedEmitted

def runTransaction (trusted : TrustedInputs) (r : Registry) (ev : SourceEnvelope)
    (outcome : TxOutcome) : Registry × Effect :=
  match outcome with
  | .preCommitCrash => (r, .noOp)
  | .committedOmitted => ((step trusted r ev).1, .noOp)
  | .committedEmitted => step trusted r ev

end SkillIssueFormal.Session
