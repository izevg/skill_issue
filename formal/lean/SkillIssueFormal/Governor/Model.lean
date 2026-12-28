import SkillIssueFormal.Session.Model
import SkillIssueFormal.Session.Step
import SkillIssueFormal.Session.Transitions.Delivery
import SkillIssueFormal.Safety.PathWalk
import SkillIssueFormal.Breaker.Model

/-!
Typed Shape B models for ReadGuard, deferred workspace touch focus, and InvocationGovernor.
Composes directly with SkillIssueFormal.Session, SkillIssueFormal.Safety.PathWalk,
and SkillIssueFormal.Breaker.Model.
-/

namespace SkillIssueFormal.Governor

/-! ## ReadGuard and verified artifact containment -/

inductive ReadSyntaxClass where
  | fullCandidate
  | partialOrFiltered
  | unverifiable
deriving DecidableEq, Repr

/-- Independent flags classifying partial, filtered, redirected, truncated,
transformed, or unverifiable read observations. -/
structure ReadFlags where
  hasRange : Bool := false
  hasFilter : Bool := false
  hasPipe : Bool := false
  hasRedirection : Bool := false
  truncated : Bool := false
  transformed : Bool := false
  unverifiableSuccess : Bool := false
deriving DecidableEq, Repr

def ReadFlags.hasPartialOrFilter (f : ReadFlags) : Bool :=
  f.hasRange || f.hasFilter || f.hasPipe || f.hasRedirection || f.truncated || f.transformed

def ReadFlags.anyDisqualifying (f : ReadFlags) : Bool :=
  f.hasPartialOrFilter || f.unverifiableSuccess

inductive Visibility where
  | unknown
  | truncated
  | transformed
  | complete
deriving DecidableEq, Repr

/-- Canonical file identity in an active scoped catalog snapshot. -/
structure TrustedArtifact where
  rootId : Safety.ObjId
  rootName : String
  fileHandle : Safety.ObjId
  relativePath : List Safety.Comp
  displayPath : List String
  catalogRevision : Nat
  fp : Session.Fingerprint
  canonicalUtf8Bytes : Nat
  digest : Session.Digest
deriving DecidableEq, Repr

/-- Proof-carrying wrapper linking a read handle to Safety.PathWalk containment (THM_PATH_01). -/
structure PathContainment where
  roots : Safety.RegisteredRoots
  fs : Safety.ObjId → String → Safety.StepResponse
  proveRooted : Safety.ObjId → Bool
  blobStore : Safety.ObjId → Option String
  dir : Safety.VerifiedSkillDir roots fs proveRooted
  resRel : List Safety.Comp
  fileHandle : Safety.ObjId
  resourceDisplay : List String
  resolved : Safety.walkRooted fs proveRooted dir.handle "skill" resRel false =
    .ok fileHandle ("skill" :: resourceDisplay)
  bytesText : String
  readOk : Safety.openAndReadResource blobStore dir resRel = some (fileHandle, bytesText)

/-- Immutable claims authenticated by the host after model-context insertion. -/
structure ReceiptClaims where
  session : Session.SessionRef
  scopedKey : Session.ScopedKey
  gen : Nat
  channel : Session.DeliveryChannel
  toolId : String
  invocation : Nat
  activeWinner : Bool
  fp : Session.Fingerprint
  rootId : Safety.ObjId
  rootName : String
  fileHandle : Safety.ObjId
  relativePath : List Safety.Comp
  displayPath : List String
  catalogRevision : Nat
  canonicalUtf8Bytes : Nat
  digest : Session.Digest
  wholeFile : Bool
  untransformed : Bool
  untruncated : Bool
  receiptTsMs : Int
deriving DecidableEq, Repr

structure HostReceipt extends ReceiptClaims where
  containment : PathContainment

structure ReadTrust where
  session : Session.TrustedInputs
  digestOf : String → Session.Digest
  artifactOf : Session.ProjectScope → Session.ScopedKey → Option TrustedArtifact
  verifiedReceipt : Session.SourceIdentity → Option ReceiptClaims

inductive ReadOrigin where
  | pendingNative (pending : Session.PendingLoad)
  | unsolicited
deriving DecidableEq, Repr

structure ReadObservation where
  syntaxClass : ReadSyntaxClass
  flags : ReadFlags
  visible : Visibility
  origin : ReadOrigin
  receipt : Option HostReceipt
  source : Session.SourceIdentity
  stampMs : Int

def classifyRead (obs : ReadObservation) : ReadSyntaxClass :=
  if obs.flags.unverifiableSuccess then .unverifiable
  else if obs.flags.hasPartialOrFilter then .partialOrFiltered
  else
    match obs.visible with
    | .complete => obs.syntaxClass
    | _ => .unverifiable

def ArtifactIdentityMatches (rec : HostReceipt) (art : TrustedArtifact) : Prop :=
  let c := rec.containment
  (c.dir.rootId = art.rootId ∧ c.dir.rootName = art.rootName ∧ c.fileHandle = art.fileHandle) ∧
  (rec.rootId = art.rootId ∧ rec.rootName = art.rootName ∧ rec.fileHandle = art.fileHandle) ∧
  (c.dir.relative ++ c.resRel = art.relativePath ∧
    c.dir.display ++ c.resourceDisplay = art.displayPath) ∧
  (rec.relativePath = art.relativePath ∧ rec.displayPath = art.displayPath) ∧
  (rec.catalogRevision = art.catalogRevision ∧ rec.fp = art.fp) ∧
  (rec.canonicalUtf8Bytes = art.canonicalUtf8Bytes ∧ rec.digest = art.digest)

def ArtifactIdentityMatches.decidable (rec : HostReceipt) (art : TrustedArtifact) :
    Decidable (ArtifactIdentityMatches rec art) := by
  unfold ArtifactIdentityMatches
  infer_instance

def artifactActive (snap : Session.CatalogSnapshot) (key : Session.ScopedKey)
    (art : TrustedArtifact) : Bool :=
  match snap.activeBySkill key.skillId with
  | some row => row.available && decide (row.activeKey = key ∧ snap.revision = art.catalogRevision ∧
      row.fp = art.fp ∧ row.bytes = art.canonicalUtf8Bytes ∧ row.digest = art.digest)
  | none => false

/-- Compares the resolved path, receipt claims, and the currently active catalog artifact. -/
def containmentMatchesArtifact (rt : ReadTrust) (r : Session.Registry) (rec : HostReceipt) : Bool :=
  match rt.artifactOf rec.session.scope rec.scopedKey with
  | some art => artifactActive (r.catalog rec.session.scope) rec.scopedKey art &&
      @decide _ (ArtifactIdentityMatches.decidable rec art) &&
      decide (rec.containment.bytesText.utf8ByteSize = art.canonicalUtf8Bytes ∧
        rt.digestOf rec.containment.bytesText = art.digest)
  | none => false

/-- Matches a pending native read strictly on `DeliveryChannel.nativeRead`, exact
staged tuple identity, pinned containment artifact, and authenticated pending origin. -/
def receiptMatchesPending (rt : ReadTrust) (r : Session.Registry) (source : Session.SourceIdentity)
    (p : Session.PendingLoad) (rec : HostReceipt) : Bool :=
  decide (p.tuple.channel = .nativeRead ∧
    rec.channel = .nativeRead ∧
    rec.invocation = p.tuple.invocation ∧
    rec.session = p.tuple.target ∧
    rec.scopedKey = p.tuple.scopedKey ∧
    rec.gen = p.tuple.gen ∧
    rec.fp = p.tuple.fp ∧
    rec.digest = p.tuple.digest ∧
    rec.canonicalUtf8Bytes = p.tuple.bytes ∧
    rec.toolId = p.tuple.toolId ∧
    r.pendingNativeOrigins p.tuple.nativeOriginKey = some ⟨p.tuple, none⟩ ∧
    rt.verifiedReceipt source = some rec.toReceiptClaims) &&
  rec.activeWinner && rec.wholeFile && rec.untransformed && rec.untruncated &&
  containmentMatchesArtifact rt r rec

/-- Matches an unsolicited native read strictly on `DeliveryChannel.nativeRead`, zero
pending invocation, no retained pending tool conflict, authenticated unsolicited origin,
and pinned containment artifact. -/
def receiptMatchesUnsolicited (rt : ReadTrust) (r : Session.Registry)
    (source : Session.SourceIdentity) (rec : HostReceipt) : Bool :=
  decide (rec.invocation = 0 ∧
    rec.channel = .nativeRead ∧
    r.pendingNativeOrigins ⟨rec.session, rec.gen, rec.toolId⟩ = none ∧
    rt.verifiedReceipt source = some rec.toReceiptClaims) &&
  rec.activeWinner && rec.wholeFile && rec.untransformed && rec.untruncated &&
  containmentMatchesArtifact rt r rec

def buildDeliveryPayload (rt : ReadTrust) (r : Session.Registry)
    (obs : ReadObservation) (rec : HostReceipt) :
    Option Session.Payload :=
  match obs.origin with
  | .pendingNative p =>
      if receiptMatchesPending rt r obs.source p rec then
        some (.loadTerminal ⟨p.tuple, .fullSuccess ⟨p.tuple, rec.wholeFile, rec.untransformed, rec.receiptTsMs⟩⟩)
      else
        none
  | .unsolicited =>
      if receiptMatchesUnsolicited rt r obs.source rec then
        some (.nativeReadObserved ⟨rec.session, rec.scopedKey, rec.fp, rec.gen, rec.toolId,
          rec.wholeFile, rec.untransformed, rec.digest, rec.canonicalUtf8Bytes, rec.receiptTsMs⟩)
      else
        none

structure ReadDispatchResult where
  registry : Session.Registry
  effect : Session.Effect
  emittedFullSuccess : Bool
  firedPending : Bool
  firedUnsolicited : Bool

def unchangedDispatch (r : Session.Registry) : ReadDispatchResult :=
  { registry := r
    effect := .noOp
    emittedFullSuccess := false
    firedPending := false
    firedUnsolicited := false }

def dispatchRead (rt : ReadTrust) (r : Session.Registry)
    (obs : ReadObservation) : ReadDispatchResult :=
  if classifyRead obs != .fullCandidate then
    unchangedDispatch r
  else
    match obs.receipt with
    | none => unchangedDispatch r
    | some rec =>
        match buildDeliveryPayload rt r obs rec with
        | none => unchangedDispatch r
        | some payload =>
            let ev : Session.SourceEnvelope :=
              ⟨obs.source, Session.expectedScope payload, obs.stampMs, payload⟩
            let out := Session.step rt.session r ev
            match out.2 with
            | .notifyUi _ =>
                match obs.origin with
                | .pendingNative _ =>
                    { registry := out.1
                      effect := out.2
                      emittedFullSuccess := true
                      firedPending := true
                      firedUnsolicited := false }
                | .unsolicited =>
                    { registry := out.1
                      effect := out.2
                      emittedFullSuccess := true
                      firedPending := false
                      firedUnsolicited := true }
            | _ =>
                { registry := out.1
                  effect := out.2
                  emittedFullSuccess := false
                  firedPending := false
                  firedUnsolicited := false }

/-- Presence strictly matches full `SessionRef` (including `scope`, `harnessId`,
root/child host identity, and current generation). -/
def present (r : Session.Registry) (target : Session.SessionRef)
    (key : Session.ScopedKey) : Prop :=
  ∃ s b, r.sessions target.key = some s ∧
    s.identity = target ∧
    s.bindings key = some b ∧
    Session.isPresentInContext r s b

def newPresent (r r' : Session.Registry) (target : Session.SessionRef)
    (key : Session.ScopedKey) : Prop :=
  ¬ present r target key ∧ present r' target key

/-! ## Deferred workspace touch focus composed with Session -/

structure TouchSet where
  strong : BitVec 64
  weak : BitVec 64
deriving DecidableEq, Repr

def TouchSet.empty : TouchSet := ⟨0, 0⟩

def TouchSet.union (a b : TouchSet) : TouchSet :=
  ⟨a.strong ||| b.strong, a.weak ||| b.weak⟩

structure Focus where
  pending : TouchSet
  covered : BitVec 64
  revision : Nat
  expiresMs : Nat
deriving DecidableEq, Repr

def Focus.empty (revision : Nat := 0) (expiresMs : Nat := 0) : Focus :=
  ⟨TouchSet.empty, 0, revision, expiresMs⟩

structure TouchEvent where
  touch : TouchSet
  eventMs : Nat
  isWorkspaceVerified : Bool
  isSkillPath : Bool
deriving DecidableEq, Repr

def touchWindowMs : Nat := 300000

/-- Ordinary touch updates OR bits into pending without changing `revision`. -/
def observeTouch (f : Focus) (e : TouchEvent) : Focus :=
  if !e.isWorkspaceVerified || e.isSkillPath then f
  else
    let nextPending := f.pending.union e.touch
    let nextExpires :=
      if f.pending = TouchSet.empty then e.eventMs + touchWindowMs else f.expiresMs
    { f with pending := nextPending, expiresMs := nextExpires }

def consumeSnapshot (f : Focus) (snapshotStrong : BitVec 64)
    (expectedRevision : Nat) : Focus :=
  if f.revision ≠ expectedRevision then f
  else
    { f with
        pending := { f.pending with strong := f.pending.strong &&& ~~~snapshotStrong }
        covered := f.covered ||| snapshotStrong }

/-- Replacing a focus window clears pending and covered masks and increments `revision`. -/
def invalidateFocus (f : Focus) : Focus :=
  Focus.empty (f.revision + 1) 0

def forkFocus (_parent : Focus) : Focus :=
  Focus.empty 0 0

structure TrackedSession where
  session : Session.SessionState
  focus : Focus
  emaBps : Nat
  outputCount : Nat
  postCount : Nat

def applyWorkspaceTouch (ts : TrackedSession) (e : TouchEvent) : TrackedSession :=
  { ts with focus := observeTouch ts.focus e }

structure TrackedRegistry where
  reg : Session.Registry
  focus : Session.SessionKey → Focus

/-- Couples authenticated Session generation invalidation and fork directly to
focus reset so neither pending nor covered bits transfer across generations or children. -/
def trackedStep (trusted : Session.TrustedInputs) (tr : TrackedRegistry)
    (ev : Session.SourceEnvelope) : TrackedRegistry × Session.Effect :=
  let out := Session.step trusted tr.reg ev
  match ev.payload with
  | .contextInvalidated target _ =>
      if out.2 = .notifyUi target.key then
        ({ reg := out.1
           focus := Session.updateFn tr.focus target.key
             (invalidateFocus (tr.focus target.key)) }, out.2)
      else
        ({ reg := out.1, focus := tr.focus }, out.2)
  | .fork _ _ child =>
      if (tr.reg.sessions child.identity.key).isNone &&
          (out.1.sessions child.identity.key).isSome then
        ({ reg := out.1
           focus := Session.updateFn tr.focus child.identity.key
             (forkFocus (tr.focus child.identity.key)) }, out.2)
      else
        ({ reg := out.1, focus := tr.focus }, out.2)
  | _ => ({ reg := out.1, focus := tr.focus }, out.2)

/-! ## Unified metered InvocationGovernor -/

inductive Profile where
  | adaptive
  | everyTurn
  | pullOnly
deriving DecidableEq, Repr

inductive Limit where
  | atMost (n : Nat)
  | unlimited
deriving DecidableEq, Repr

def Limit.allows (lim : Limit) (used : Nat) : Bool :=
  match lim with
  | .atMost n => decide (used < n)
  | .unlimited => true

structure Limits where
  turn : Limit
  session : Limit
  minute : Limit
deriving DecidableEq, Repr

structure Usage where
  turn : Nat
  session : Nat
  minute : Nat
deriving DecidableEq, Repr

def withinLimits (lim : Limits) (used : Usage) : Bool :=
  lim.turn.allows used.turn &&
  lim.session.allows used.session &&
  lim.minute.allows used.minute

inductive SkipReason where
  | observationOnly
  | duplicate
  | empty
  | stableAck
  | debounced
  | budget
  | retryAfter
  | breakerDenied
  | deadlineExpired
  | durableUnavailable
  | inFlight
deriving DecidableEq, Repr

def minuteWindowMs : Nat := 60000

/-- Membership in the rolling window `(nowMs - 60000, nowMs]` expressed without
natural-number subtraction underflow. -/
def inRollingMinute (nowMs tsMs : Nat) : Bool :=
  decide (tsMs ≤ nowMs ∧ nowMs < tsMs + minuteWindowMs)

/-- A committed, uniquely identified, single-use outbound HTTP send permit. -/
structure Permit where
  id : Nat
  sessionId : Nat
  turnSeq : Nat
  chargedMs : Nat
  consumed : Bool := false
deriving DecidableEq, Repr

/-- Serialized durable governor ledger state. -/
structure GovernorState where
  log : List Permit
  nextPermitId : Nat
  lastClockMs : Nat
deriving DecidableEq, Repr

def GovernorState.empty : GovernorState :=
  { log := [], nextPermitId := 1, lastClockMs := 0 }

def Permit.markConsumed (permitId : Nat) (p : Permit) : Permit :=
  if p.id = permitId then { p with consumed := true } else p

def turnCount (gs : GovernorState) (sessionId turnSeq : Nat) : Nat :=
  gs.log.countP (fun p => decide (p.sessionId = sessionId ∧ p.turnSeq = turnSeq))

def sessionCount (gs : GovernorState) (sessionId : Nat) : Nat :=
  gs.log.countP (fun p => decide (p.sessionId = sessionId))

def rollingCount (gs : GovernorState) (nowMs : Nat) : Nat :=
  gs.log.countP (fun p => inRollingMinute nowMs p.chargedMs)

def usageAt (gs : GovernorState) (sessionId turnSeq nowMs : Nat) : Usage :=
  { turn := turnCount gs sessionId turnSeq
    session := sessionCount gs sessionId
    minute := rollingCount gs nowMs }

structure GrantRequest where
  sessionId : Nat
  turnSeq : Nat
  nowMs : Nat
  retryUntilMs : Nat
  breakerAllowed : Bool
  deadlineMs : Nat
  durableAvailable : Bool
  limits : Limits
deriving DecidableEq, Repr

def grantRequestFromBreaker (sessionId turnSeq : Nat) (br : Breaker.BreakerState)
    (nowMs retryUntilMs deadlineMs : Nat) (durableAvailable : Bool) (limits : Limits) :
    GrantRequest :=
  { sessionId := sessionId
    turnSeq := turnSeq
    nowMs := nowMs
    retryUntilMs := retryUntilMs
    breakerAllowed := Breaker.allowRequest br nowMs
    deadlineMs := deadlineMs
    durableAvailable := durableAvailable
    limits := limits }

inductive GrantOutcome where
  | granted (nextState : GovernorState) (permit : Permit)
  | denied (sameState : GovernorState) (reason : SkipReason)
deriving DecidableEq, Repr

/-- Single atomic grant transition checking every hard gate, updating the durable log
with one unique permit on grant, and leaving state completely unchanged on denial. -/
def tryGrant (gs : GovernorState) (req : GrantRequest) : GrantOutcome :=
  if !req.durableAvailable then .denied gs .durableUnavailable
  else if !req.breakerAllowed then .denied gs .breakerDenied
  else if req.nowMs < gs.lastClockMs then .denied gs .retryAfter
  else if req.nowMs < req.retryUntilMs then .denied gs .retryAfter
  else if req.nowMs > req.deadlineMs then .denied gs .deadlineExpired
  else
    let used := usageAt gs req.sessionId req.turnSeq req.nowMs
    if !withinLimits req.limits used then .denied gs .budget
    else
      let p : Permit :=
        { id := gs.nextPermitId
          sessionId := req.sessionId
          turnSeq := req.turnSeq
          chargedMs := req.nowMs
          consumed := false }
      let nextGs : GovernorState :=
        { log := gs.log ++ [p]
          nextPermitId := gs.nextPermitId + 1
          lastClockMs := req.nowMs }
      .granted nextGs p

def grantDebitDelta : GrantOutcome → Nat
  | .granted _ _ => 1
  | .denied _ _ => 0

def grantState : GrantOutcome → GovernorState
  | .granted gs _ => gs
  | .denied gs _ => gs

/-- Single-use permit consumption for an outbound HTTP send. Never refunds usage. -/
def consumePermit (gs : GovernorState) (permitId : Nat) : Option (GovernorState × Permit) :=
  match gs.log.find? (fun p => decide (p.id = permitId ∧ p.consumed = false)) with
  | none => none
  | some p =>
      let updated := gs.log.map (Permit.markConsumed permitId)
      some ({ gs with log := updated }, p)

def boundedLog (cap : Nat) (gs : GovernorState) : Prop :=
  ∀ t, rollingCount gs t ≤ cap

def orderedBefore (log : List Permit) (tsMs : Nat) : Prop :=
  ∀ p, p ∈ log → p.chargedMs ≤ tsMs

def idsUnique (gs : GovernorState) : Prop :=
  (gs.log.map (·.id)).Nodup ∧ ∀ p, p ∈ gs.log → p.id < gs.nextPermitId

/-- Consumption is recorded on the committed row itself. The unique ID identifies that row. -/
structure LedgerWf (gs : GovernorState) : Prop where
  ids : idsUnique gs
  ordered : gs.log.Pairwise (fun a b => a.chargedMs ≤ b.chargedMs)
  clock : orderedBefore gs.log gs.lastClockMs

def PermitSpent (gs : GovernorState) (id : Nat) : Prop :=
  (∃ p ∈ gs.log, p.id = id) ∧ ∀ p ∈ gs.log, p.id = id → p.consumed = true

inductive LedgerAction where
  | grant (request : GrantRequest)
  | consume (permitId : Nat)

def LedgerAction.apply (gs : GovernorState) : LedgerAction → GovernorState
  | .grant req => grantState (tryGrant gs req)
  | .consume id => ((consumePermit gs id).map Prod.fst).getD gs

def runLedger (gs : GovernorState) (actions : List LedgerAction) : GovernorState :=
  actions.foldl LedgerAction.apply gs

def sortedRequests : List GrantRequest → Prop
  | [] => True
  | [_] => True
  | a :: b :: rest => a.nowMs ≤ b.nowMs ∧ sortedRequests (b :: rest)

def foldGrants (gs : GovernorState) (reqs : List GrantRequest) : GovernorState :=
  reqs.foldl (fun acc r => grantState (tryGrant acc r)) gs

/-! ## Abstract typed CacheKey and concrete validated observation batch -/

structure OrderedCandidate where
  handle : Nat
  scopeRootId : String
  skillId : Session.SkillId
  fp : Session.Fingerprint
  approvedPrompt : String
deriving DecidableEq, Repr

structure ChoiceGroup where
  id : Nat
  handles : List Nat
deriving DecidableEq, Repr

/-- Abstract typed product key covering every cache identity field without
relying on finite hash injectivity. -/
structure CacheKey where
  schemaVersion : Nat
  endpointKey : String
  modelPin : String
  policyRevision : Nat
  scopeDigest : String
  catalogFingerprint : Nat
  mode : String
  templateRevision : Nat
  renderedState : String
  orderedCandidates : List OrderedCandidate
  authorizedRequestBodies : List (List String)
  choiceGroups : List ChoiceGroup := []
deriving DecidableEq, Repr

/-- Concrete cached numeric observation with optional choice-mode sentinel score. -/
structure CachedObservation where
  handle : Nat
  scoreBps : Nat
  groupId : Nat
  noneBps : Option Nat := none
deriving DecidableEq, Repr

def CachedObservation.valid (o : CachedObservation) : Bool :=
  decide (o.scoreBps ≤ 10000) &&
  match o.noneBps with
  | none => true
  | some nb => decide (nb ≤ 10000)

def isChoiceMode (mode : String) : Bool :=
  decide (mode = "choice") || decide ("choice-".toList.isPrefixOf mode.toList)

def ChoiceGroup.rows (group : ChoiceGroup) (observations : List CachedObservation) :
    List CachedObservation :=
  observations.filter (fun o => decide (o.groupId = group.id))

def ChoiceGroup.valid (group : ChoiceGroup) (observations : List CachedObservation) : Bool :=
  let rows := group.rows observations
  decide ((rows.map (·.handle)).Perm group.handles ∧
    (rows.filter (·.noneBps.isSome)).length = 1)

/-- Verifies exact handle coverage, handle uniqueness, group coverage, finite bounded
scores (`0 ≤ scoreBps ≤ 10000`), and sentinel completeness for choice mode. -/
def batchCompleteAndValid (observations : List CachedObservation) (key : CacheKey) : Bool :=
  let obsHandles : List Nat := observations.map (·.handle)
  let keyHandles : List Nat := key.orderedCandidates.map (·.handle)
  let expectedGroups : List Nat := List.range key.authorizedRequestBodies.length
  !observations.isEmpty &&
  observations.all CachedObservation.valid &&
  decide (obsHandles = keyHandles) &&
  decide obsHandles.Nodup &&
  expectedGroups.all (fun g => observations.any (fun o => decide (o.groupId = g))) &&
  observations.all (fun o => decide (o.groupId ∈ expectedGroups)) &&
  (!isChoiceMode key.mode ||
    (decide (key.choiceGroups.map (·.id) = expectedGroups) &&
      key.choiceGroups.all (fun group => group.valid observations)))

structure CacheEntry where
  key : CacheKey
  createdMs : Nat
  ttlMs : Nat
  observations : List CachedObservation
deriving DecidableEq, Repr

/-- Strict freshness check: `0 ≤ nowMs - createdMs < ttlMs`. -/
def cacheFresh (entry : CacheEntry) (nowMs : Nat) : Bool :=
  decide (entry.createdMs ≤ nowMs ∧ nowMs - entry.createdMs < entry.ttlMs)

def cacheValidHit (entry : CacheEntry) (reqKey : CacheKey)
    (preflightAuthorized : Bool) (nowMs : Nat) : Bool :=
  preflightAuthorized &&
  batchCompleteAndValid entry.observations reqKey &&
  cacheFresh entry nowMs &&
  decide (entry.key = reqKey)

inductive Decision where
  | skipLocal (reason : SkipReason)
  | serveCache (entry : CacheEntry)
  | callScorer (nextState : GovernorState) (permit : Permit)
deriving DecidableEq, Repr

def Decision.debitDelta : Decision → Nat
  | .skipLocal _ => 0
  | .serveCache _ => 0
  | .callScorer _ _ => 1

def Decision.establishesDelivery : Decision → Bool
  | .skipLocal _ => false
  | .serveCache _ => false
  | .callScorer _ _ => false

structure GovernorInput where
  profile : Profile
  isPush : Bool
  isDuplicate : Bool
  stableAck : Bool
  emptyCandidates : Bool
  debounced : Bool
  preflightAuthorized : Bool
  reqKey : CacheKey
  cached : Option CacheEntry
  govState : GovernorState
  grantReq : GrantRequest
deriving DecidableEq, Repr

def tryCallScorer (inp : GovernorInput) : Decision :=
  if inp.isPush && inp.profile = .adaptive && inp.debounced then
    .skipLocal .debounced
  else
    match tryGrant inp.govState inp.grantReq with
    | .granted nextState permit => .callScorer nextState permit
    | .denied _ reason => .skipLocal reason

def decideGovernor (inp : GovernorInput) : Decision :=
  if inp.isDuplicate then .skipLocal .duplicate
  else if inp.isPush && inp.profile = .pullOnly then .skipLocal .observationOnly
  else if inp.isPush && inp.profile = .adaptive && inp.stableAck then .skipLocal .stableAck
  else if inp.emptyCandidates then .skipLocal .empty
  else if !inp.preflightAuthorized then .skipLocal .observationOnly
  else
    match inp.cached with
    | some entry =>
        if cacheValidHit entry inp.reqKey inp.preflightAuthorized inp.grantReq.nowMs then
          .serveCache entry
        else
          tryCallScorer inp
    | none => tryCallScorer inp

/-- Applying a governor decision never mutates session delivery bindings directly. -/
def applyGovernorDecision (r : Session.Registry) (inp : GovernorInput) :
    Session.Registry × Decision :=
  (r, decideGovernor inp)

end SkillIssueFormal.Governor
