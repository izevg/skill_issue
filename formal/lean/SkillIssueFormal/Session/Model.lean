import SkillIssueFormal.Activation.Policy

/-! State and trust boundaries for the session delivery state machine. -/

namespace SkillIssueFormal.Session

abbrev SkillId := String
abbrev Fingerprint := Nat
abbrev Digest := Nat
abbrev TurnSeq := Nat

def pruneHorizonMs : Int := 604800000
def futureSkewMs : Int := 60000
def defaultCooldownTurns : Nat := 2

def cutoffMs (nowMs : Int) : Int := nowMs - pruneHorizonMs

def nonEmptyStr (s : String) : Bool := !s.isEmpty

inductive HostIdentity where
  | root (id : String)
  | child (id : String)
deriving DecidableEq, Repr

def HostIdentity.valid : HostIdentity → Bool
  | .root id | .child id => nonEmptyStr id

structure SessionKey where
  harnessId : String
  host : HostIdentity
deriving DecidableEq, Repr

structure ProjectScope where
  project : String
  worktree : String
deriving DecidableEq, Repr

def ProjectScope.valid (p : ProjectScope) : Bool :=
  nonEmptyStr p.project && nonEmptyStr p.worktree

structure SessionRef where
  key : SessionKey
  scope : ProjectScope
deriving DecidableEq, Repr

def SessionRef.valid (s : SessionRef) : Bool :=
  nonEmptyStr s.key.harnessId && s.key.host.valid && s.scope.valid

structure ScopedKey where
  scopeRootId : String
  skillId : SkillId
deriving DecidableEq, Repr

def ScopedKey.valid (k : ScopedKey) : Bool :=
  nonEmptyStr k.scopeRootId && nonEmptyStr k.skillId

structure ChildIdentity where
  identity : SessionRef
  parent : SessionRef
deriving DecidableEq, Repr

def ChildIdentity.validFor (c : ChildIdentity) (parent : SessionRef) : Bool :=
  match c.identity.key.host with
  | .root _ => false
  | .child _ =>
      c.identity.valid &&
      decide (c.parent = parent ∧
        c.identity.scope = parent.scope ∧
        c.identity.key.harnessId = parent.key.harnessId ∧ c.identity.key ≠ parent.key)

inductive DeliveryChannel where
  | mcp
  | cli
  | nativeRead
deriving DecidableEq, Repr

inductive DeliveryState where
  | discovered
  | eligible
  | recommended
  | loadRequested
  | delivered
  | unknown
  | stale
deriving DecidableEq, Repr

inductive Phase where
  | idle
  | active
deriving DecidableEq, Repr

inductive SessionRole where
  | root
  | child (parent : SessionKey)
deriving DecidableEq, Repr

structure Controls where
  sessionPinned : Bool := false
  pinnedKeys : List ScopedKey := []
  mutedKeys : List ScopedKey := []
deriving DecidableEq, Repr

def Controls.valid (c : Controls) : Bool :=
  c.pinnedKeys.all ScopedKey.valid && c.mutedKeys.all ScopedKey.valid

/-- Canonical staged identity shared by the request, terminal report and display receipt. -/
structure LoadTuple where
  target : SessionRef
  scopedKey : ScopedKey
  channel : DeliveryChannel
  invocation : Nat
  fp : Fingerprint
  gen : Nat
  digest : Digest
  bytes : Nat
  toolId : String
deriving DecidableEq, Repr

def LoadTuple.valid (t : LoadTuple) : Bool :=
  t.target.valid && t.scopedKey.valid && decide (t.invocation ≠ 0) &&
  (t.channel != .nativeRead || nonEmptyStr t.toolId)

structure PendingLoad where
  tuple : LoadTuple
  deadlineMs : Int
  wholeFile : Bool
deriving DecidableEq, Repr

structure DeliveryEvidence where
  channel : DeliveryChannel
  receiptTsMs : Int
  digest : Digest
  bytes : Nat
deriving DecidableEq, Repr

structure BindingState where
  key : ScopedKey
  fp : Fingerprint
  gen : Nat
  state : DeliveryState := .discovered
  emaBps : Nat := 0
  priorTier : Activation.Tier := .none
  recCount : Nat := 0
  reentryArmed : Bool := false
  lastRecTurnSeq : Option TurnSeq := none
  lastAppliedTurnSeq : TurnSeq := 0
  pending : Option PendingLoad := none
  evidence : Option DeliveryEvidence := none
deriving DecidableEq, Repr

def discoveredBinding (key : ScopedKey) (fp : Fingerprint) (gen : Nat) : BindingState :=
  { key := key, fp := fp, gen := gen }

structure SessionState where
  identity : SessionRef
  role : SessionRole
  gen : Nat := 1
  phase : Phase := .idle
  topicSig : Option Nat := none
  resetPending : Bool := true
  controls : Controls := {}
  watermarkMs : Int := -1
  latestPromptTsMs : Int := -1
  nextTurnSeq : TurnSeq := 1
  lastAppliedTurnSeq : TurnSeq := 0
  seenInvocations : List Nat := []
  bindings : ScopedKey → Option BindingState := fun _ => none

def initSession (identity : SessionRef) (role : SessionRole) : SessionState :=
  { identity := identity, role := role }

structure CatalogEntry where
  activeKey : ScopedKey
  fp : Fingerprint
  digest : Digest
  bytes : Nat
  available : Bool
  name : String
  workflowOnly : Bool := false
  requires : List ScopedKey := []
  conflictsWith : List ScopedKey := []
deriving DecidableEq, Repr

structure CatalogSnapshot where
  revision : Nat := 0
  activeRows : List (SkillId × CatalogEntry) := []
deriving DecidableEq, Repr

def CatalogSnapshot.activeBySkill (snap : CatalogSnapshot) (id : SkillId) : Option CatalogEntry :=
  (snap.activeRows.find? (fun row => decide (row.1 = id))).map Prod.snd

def CatalogSnapshot.valid (snap : CatalogSnapshot) : Bool :=
  decide ((snap.activeRows.map Prod.fst).Nodup) &&
  snap.activeRows.all (fun (id, entry) => entry.activeKey.valid &&
    entry.requires.all ScopedKey.valid && entry.conflictsWith.all ScopedKey.valid &&
    decide (id = entry.activeKey.skillId))

def entryMeta (e : Option CatalogEntry) : Option (ScopedKey × Bool × Fingerprint) :=
  e.map (fun x => (x.activeKey, x.available, x.fp))

def entryInvalidates (oldE newE : Option CatalogEntry) : Bool :=
  decide (entryMeta oldE ≠ entryMeta newE)

def updateFn {α β : Type} [DecidableEq α] (f : α → β) (k : α) (v : β) : α → β :=
  fun x => if x = k then v else f x

@[simp]
theorem updateFn_self {α β : Type} [DecidableEq α] (f : α → β) (k : α) (v : β) :
    updateFn f k v k = v := by
  simp [updateFn]

@[simp]
theorem updateFn_ne {α β : Type} [DecidableEq α] (f : α → β) (k x : α) (v : β)
    (h : x ≠ k) : updateFn f k v x = f x := by
  simp [updateFn, h]

structure HostVisibleReceipt where
  tuple : LoadTuple
  wholeFile : Bool
  untransformed : Bool
  receiptTsMs : Int
deriving DecidableEq, Repr

inductive TerminalOutcome where
  | fullSuccess (receipt : HostVisibleReceipt)
  | partialResult (reason : String)
  | failed (reason : String)
  | timedOut
deriving DecidableEq, Repr

inductive TerminalClass where
  | fullSuccess | partialResult | failed | timedOut
deriving DecidableEq, Repr

def TerminalOutcome.kind : TerminalOutcome → TerminalClass
  | .fullSuccess _ => .fullSuccess
  | .partialResult _ => .partialResult
  | .failed _ => .failed
  | .timedOut => .timedOut

structure TerminalReport where
  tuple : LoadTuple
  outcome : TerminalOutcome
deriving DecidableEq, Repr

structure NativeReadReport where
  target : SessionRef
  scopedKey : ScopedKey
  fp : Fingerprint
  gen : Nat
  toolUseId : String
  wholeFile : Bool
  untransformed : Bool
  digest : Digest
  bytes : Nat
  receiptTsMs : Int
deriving DecidableEq, Repr

structure PromptIdentity where
  immutableId : String
  digest : Digest
deriving DecidableEq, Repr

structure ScoreObs where
  key : ScopedKey
  fp : Fingerprint
  emaBps : Nat
  rawBps : Nat
  provenance : Activation.ScoreProvenance
  explicitReask : Bool
deriving DecidableEq, Repr

def ScoreObs.valid (o : ScoreObs) : Bool :=
  o.key.valid && decide (o.emaBps ≤ 10000 ∧ o.rawBps ≤ 10000) &&
  match o.provenance with
  | .noul => true
  | .choice noneBps => decide (noneBps ≤ 10000)

structure ScoreCompletion where
  prompt : PromptIdentity
  seq : TurnSeq
  topicSig : Nat
  driftReset : Bool
  batch : List ScoreObs
deriving DecidableEq, Repr

structure TurnVerdict where
  required : List ScopedKey
  optional : List ScopedKey
  frame : String
  reason : Activation.PackReason
  observations : List ScoreObs
deriving DecidableEq, Repr

structure TurnReservation where
  stampMs : Int
  seq : TurnSeq
  snapshot : CatalogSnapshot
  verdict : Option TurnVerdict := none
deriving DecidableEq, Repr

structure ReservationKey where
  session : SessionKey
  gen : Nat
  prompt : PromptIdentity
deriving DecidableEq, Repr

structure CatalogBatch where
  scope : ProjectScope
  expected : CatalogSnapshot
  replacement : CatalogSnapshot
deriving DecidableEq, Repr

inductive Payload where
  | start (target : SessionRef)
  | fork (parent : SessionRef) (gen : Nat) (child : ChildIdentity)
  | trackWinner (target : SessionRef) (gen : Nat) (key : ScopedKey)
  | contextInvalidated (target : SessionRef) (gen : Nat)
  | catalogChanged (batch : CatalogBatch)
  | reserveTurn (target : SessionRef) (gen : Nat) (prompt : PromptIdentity)
  | turnScored (target : SessionRef) (gen : Nat) (completion : ScoreCompletion)
  | requestLoad (pending : PendingLoad)
  | loadTerminal (report : TerminalReport)
  | nativeReadObserved (report : NativeReadReport)
  | setControl (target : SessionRef) (gen : Nat) (sequence : Nat) (controls : Controls)
  | retire (target : SessionRef) (gen : Nat)
  | prune
deriving DecidableEq, Repr

inductive Authority where
  | hostSession | localCatalogWriter | controlChannel | scheduler
deriving DecidableEq, Repr

inductive SourceScope where
  | session (target : SessionRef) (channel : Option DeliveryChannel := none)
  | catalog (scope : ProjectScope)
  | maintenance
deriving DecidableEq, Repr

structure SourceIdentity where
  authority : Authority
  issuerId : String
  immutableId : String
deriving DecidableEq, Repr

structure SourceEnvelope where
  identity : SourceIdentity
  scope : SourceScope
  stampMs : Int
  payload : Payload
deriving DecidableEq, Repr

/-- Trusted adapter inputs. The verifier returns the originally verified envelope for
an issuer-scoped identity. The clock is sampled outside the event envelope. -/
structure TrustedInputs where
  verified : SourceIdentity → Option SourceEnvelope
  nowMs : Int
  policy : Activation.PolicyParams

/-- Receipt namespaces are disjoint, including the invocation's terminal class. -/
inductive EventId where
  | initialStart (source : SourceIdentity)
  | forkOp (gen : Nat) (child : SessionKey)
  | trackWinner (gen : Nat) (source : SourceIdentity)
  | contextInvalidated (gen : Nat) (source : SourceIdentity)
  | reserveTurn (gen : Nat) (prompt : PromptIdentity)
  | turnScored (gen : Nat) (seq : TurnSeq)
  | requestLoad (gen : Nat) (invocation : Nat)
  | loadTerminal (gen : Nat) (invocation : Nat) (kind : TerminalClass)
  | nativeRead (gen : Nat) (toolUseId : String)
  | setControl (gen sequence : Nat)
  | retire (gen : Nat) (source : SourceIdentity)
deriving DecidableEq, Repr

structure ReceiptKey where
  session : SessionKey
  eventId : EventId
deriving DecidableEq, Repr

structure NativeOriginKey where
  session : SessionRef
  generation : Nat
  toolId : String
deriving DecidableEq, Repr

def LoadTuple.nativeOriginKey (t : LoadTuple) : NativeOriginKey :=
  ⟨t.target, t.gen, t.toolId⟩

structure PendingNativeOrigin where
  tuple : LoadTuple
  terminal : Option TerminalClass := none
deriving DecidableEq, Repr

structure Registry where
  sessions : SessionKey → Option SessionState := fun _ => none
  catalog : ProjectScope → CatalogSnapshot := fun _ => {}
  receipts : ReceiptKey → Option Int := fun _ => none
  reservations : ReservationKey → Option TurnReservation := fun _ => none
  retired : SessionKey → Bool := fun _ => false
  activity : SessionKey → Option Int := fun _ => none
  pendingNativeOrigins : NativeOriginKey → Option PendingNativeOrigin := fun _ => none

def activeEntry (r : Registry) (s : SessionState) (skill : SkillId) : Option CatalogEntry :=
  (r.catalog s.identity.scope).activeBySkill skill

def activeFpOf (r : Registry) (s : SessionState) (key : ScopedKey) : Option Fingerprint :=
  match activeEntry r s key.skillId with
  | some e => if e.activeKey = key ∧ e.available then some e.fp else none
  | none => none

def isPresentInContext (r : Registry) (s : SessionState) (b : BindingState) : Prop :=
  b.state = .delivered ∧ b.gen = s.gen ∧ activeFpOf r s b.key = some b.fp

def cooldownElapsed (b : BindingState) (seq : TurnSeq) : Bool :=
  match b.lastRecTurnSeq with
  | none => true
  | some lastSeq => decide (seq - lastSeq ≥ defaultCooldownTurns)

end SkillIssueFormal.Session
