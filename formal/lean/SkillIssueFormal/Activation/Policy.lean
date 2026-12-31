/-!
Activation policy, hysteresis, score provenance (`noul` vs `choice`), symmetric conflicts,
canonical prerequisite promotion, visible control escaping, and exact frame packing.
Matches docs/specs/core/activation-and-formal-invariants.md section 1.
-/

namespace SkillIssueFormal.Activation

inductive Tier where
  | none
  | optional
  | required
deriving BEq, DecidableEq, Repr

/-- Online score provenance: `noul` scores skip the choice sentinel gate,
while `choice` scores must strictly beat their group's `__none__` sentinel. -/
inductive ScoreProvenance where
  | noul
  | choice (groupNoneBps : Nat)
deriving BEq, DecidableEq, Repr

structure PolicyParams where
  reqExitBps : Nat
  reqEnterBps : Nat
  optExitBps : Nat
  optEnterBps : Nat
  maxRequired : Nat
  maxOptional : Nat
  maxRecommendationTokens : Nat
  hReq : reqExitBps ≤ reqEnterBps
  hReqMax : reqEnterBps ≤ 10000
  hOpt : optExitBps ≤ optEnterBps
  hOptMax : optEnterBps ≤ 10000
  hOptReqEnter : optEnterBps ≤ reqEnterBps
  hOptReqExit : optExitBps ≤ reqExitBps

structure Candidate where
  scopeRootId : String
  skillId : String
  name : String
  emaBps : Nat
  rawBps : Nat
  scoreProv : Option ScoreProvenance
  prevTier : Tier
  eligibleBase : Bool
  workflowOnly : Bool
  pushEmissionEligible : Bool
  pinned : Bool
  muted : Bool
  requires : List (String × String)
  conflictsWith : List (String × String)
deriving BEq, DecidableEq, Repr

def candKey (c : Candidate) : String × String := (c.scopeRootId, c.skillId)

def utf8BytesLt : List UInt8 → List UInt8 → Bool
  | [], [] => false
  | [], _ :: _ => true
  | _ :: _, [] => false
  | a :: as, b :: bs =>
      if a < b then true
      else if b < a then false
      else utf8BytesLt as bs

def strByteLt (a b : String) : Bool :=
  utf8BytesLt a.toUTF8.toList b.toUTF8.toList

def candRankLt (a b : Candidate) : Bool :=
  if a.emaBps > b.emaBps then true
  else if a.emaBps < b.emaBps then false
  else if strByteLt a.scopeRootId b.scopeRootId then true
  else if strByteLt b.scopeRootId a.scopeRootId then false
  else strByteLt a.skillId b.skillId

def insertCand (c : Candidate) : List Candidate → List Candidate
  | [] => [c]
  | x :: xs =>
      if candRankLt c x then c :: x :: xs
      else x :: insertCand c xs

def sortCandidates : List Candidate → List Candidate
  | [] => []
  | c :: cs => insertCand c (sortCandidates cs)

def conflictsSym (a b : Candidate) : Bool :=
  a.conflictsWith.contains (candKey b) || b.conflictsWith.contains (candKey a)

theorem conflictsSym_comm (a b : Candidate) : conflictsSym a b = conflictsSym b a := by
  unfold conflictsSym
  exact Bool.or_comm _ _

def passesSentinel (c : Candidate) : Bool :=
  match c.scoreProv with
  | some ScoreProvenance.noul => true
  | some (ScoreProvenance.choice noneBps) => decide (c.rawBps > noneBps)
  | none => false

def effReqThreshold (p : PolicyParams) (reset : Bool) (c : Candidate) : Nat :=
  if !reset && decide (c.prevTier = Tier.required) then p.reqExitBps else p.reqEnterBps

def effOptThreshold (p : PolicyParams) (reset : Bool) (c : Candidate) : Nat :=
  if !reset && (decide (c.prevTier = Tier.required) || decide (c.prevTier = Tier.optional)) then
    p.optExitBps
  else p.optEnterBps

/-- Hard eligibility excludes muted, workflow-only, missing/failing sentinel, and
ineligible base items. Pins can never bypass hard gates. -/
def hardEligible (c : Candidate) : Bool :=
  c.eligibleBase && !c.muted && !c.workflowOnly && passesSentinel c

/-- Push eligibility additionally requires the FSM's emission gate after thresholding. -/
def pushEligible (c : Candidate) : Bool :=
  hardEligible c && c.pushEmissionEligible

def meetsRequired (p : PolicyParams) (reset : Bool) (c : Candidate) : Bool :=
  pushEligible c && (c.pinned || decide (c.emaBps ≥ effReqThreshold p reset c))

def meetsOptional (p : PolicyParams) (reset : Bool) (c : Candidate) : Bool :=
  pushEligible c && decide (c.emaBps ≥ effOptThreshold p reset c)

def noConflictWith (acc : List Candidate) (c : Candidate) : Bool :=
  !conflictsSym c c && acc.all (fun a => !conflictsSym a c && decide (candKey a ≠ candKey c))

def selectRequiredAux (maxReq : Nat) (p : PolicyParams) (reset : Bool)
    (acc : List Candidate) : List Candidate → List Candidate
  | [] => acc
  | c :: rest =>
      if acc.length < maxReq && meetsRequired p reset c && noConflictWith acc c then
        selectRequiredAux maxReq p reset (c :: acc) rest
      else
        selectRequiredAux maxReq p reset acc rest

def selectRequired (p : PolicyParams) (reset : Bool) (ranked : List Candidate) : List Candidate :=
  (selectRequiredAux p.maxRequired p reset [] ranked).reverse

def conflictsAnyReq (req : List Candidate) (c : Candidate) : Bool :=
  req.any (fun r => conflictsSym r c)

/-- Visit direct prerequisites by Required winner rank, then by candidate rank.
The ordinary Optional pool follows the prerequisite visits. -/
def optionalVisits (req pool : List Candidate) : List Candidate :=
  req.flatMap (fun winner => pool.filter (fun c =>
    winner.requires.contains (candKey c) && !conflictsAnyReq req c)) ++ pool

/-- Keep the first visit of each scoped key, before consuming any Optional slots. -/
def promotePrereqs (req pool : List Candidate) : List Candidate :=
  (optionalVisits req pool).eraseDupsBy (fun a b => decide (candKey a = candKey b))

def optionalPool (p : PolicyParams) (reset : Bool)
    (req ranked : List Candidate) : List Candidate :=
  ranked.filter (fun c => !(req.map candKey).contains (candKey c) && meetsOptional p reset c)

def selectOptional (p : PolicyParams) (reset : Bool)
    (req ranked : List Candidate) : List Candidate :=
  (promotePrereqs req (optionalPool p reset req ranked)).take p.maxOptional

def isControlChar (ch : Char) : Bool :=
  let n := ch.toNat
  decide (n ≤ 0x1F) || decide (n = 0x7F) || decide (0x80 ≤ n ∧ n ≤ 0x9F)

def hexDigit (n : Nat) : Char :=
  if n < 10 then Char.ofNat (0x30 + n) else Char.ofNat (0x57 + n)

def escapeControlChar (ch : Char) : String :=
  if ch = '\n' then "\\n"
  else if ch = '\r' then "\\r"
  else if ch = '\t' then "\\t"
  else if ch = '\\' then "\\\\"
  else if isControlChar ch then
    let n := ch.toNat
    "\\u{" ++ String.ofList [hexDigit (n / 16), hexDigit (n % 16)] ++ "}"
  else
    String.singleton ch

def escapeName (s : String) : String :=
  String.join (s.toList.map escapeControlChar)

def ceilDiv4 (n : Nat) : Nat := (n + 3) / 4

def renderItemLine (label : String) (c : Candidate) : String :=
  "- " ++ label ++ ": " ++ c.skillId ++ " — " ++ escapeName c.name ++ "\n"

def renderFullFrame (req opt : List Candidate) : String :=
  match req, opt with
  | [], [] => ""
  | _, _ =>
      let reqLines := String.join (req.map (renderItemLine "Required"))
      let optLines := String.join (opt.map (renderItemLine "Optional"))
      "Relevant skills:\n" ++ reqLines ++ optLines ++ "Load with load_skill(skill_id).\n"

def renderCompactFrame (c : Candidate) : String :=
  "Load with load_skill(\"" ++ c.skillId ++ "\").\n"

def frameTokens (s : String) : Nat := ceilDiv4 s.utf8ByteSize

inductive PackReason where
  | abstention
  | packedFull
  | packedCompact
  | budgetExceeded
deriving BEq, DecidableEq, Repr

structure PackResult where
  required : List Candidate
  optional : List Candidate
  frame : String
  reason : PackReason
deriving BEq, DecidableEq, Repr

/-- Pack a non-empty pre-budget partition; exhausting all items yields `budgetExceeded`. -/
def packFrameNonEmpty (maxTokens : Nat) (req opt : List Candidate) : PackResult :=
  match req, opt with
  | [], [] => { required := [], optional := [], frame := "", reason := PackReason.budgetExceeded }
  | r0 :: rs, o0 :: os =>
      let full := renderFullFrame (r0 :: rs) (o0 :: os)
      if frameTokens full ≤ maxTokens then
        { required := r0 :: rs, optional := o0 :: os, frame := full, reason := PackReason.packedFull }
      else
        packFrameNonEmpty maxTokens (r0 :: rs) (o0 :: os).dropLast
  | [], o0 :: os =>
      let full := renderFullFrame [] (o0 :: os)
      if frameTokens full ≤ maxTokens then
        { required := [], optional := o0 :: os, frame := full, reason := PackReason.packedFull }
      else
        packFrameNonEmpty maxTokens [] (o0 :: os).dropLast
  | [c], [] =>
      let full := renderFullFrame [c] []
      if frameTokens full ≤ maxTokens then
        { required := [c], optional := [], frame := full, reason := PackReason.packedFull }
      else
        let compact := renderCompactFrame c
        if frameTokens compact ≤ maxTokens then
          { required := [c], optional := [], frame := compact, reason := PackReason.packedCompact }
        else
          { required := [], optional := [], frame := "", reason := PackReason.budgetExceeded }
  | r0 :: r1 :: rs, [] =>
      let full := renderFullFrame (r0 :: r1 :: rs) []
      if frameTokens full ≤ maxTokens then
        { required := r0 :: r1 :: rs, optional := [], frame := full, reason := PackReason.packedFull }
      else
        packFrameNonEmpty maxTokens (r0 :: r1 :: rs).dropLast []
termination_by req.length + opt.length
decreasing_by
  · simp [List.length_dropLast]
  · simp [List.length_dropLast]
  · simp [List.length_dropLast]

def packFrame (maxTokens : Nat) (req opt : List Candidate) : PackResult :=
  match req, opt with
  | [], [] => { required := [], optional := [], frame := "", reason := PackReason.abstention }
  | _, _ => packFrameNonEmpty maxTokens req opt

inductive ActivationStatus where
  | scored
  | noSkillNeeded
deriving BEq, DecidableEq, Repr

structure ActivationResult where
  status : ActivationStatus
  required : List Candidate
  optional : List Candidate
  frame : String
  reason : PackReason
deriving BEq, DecidableEq, Repr

def evaluatePush (p : PolicyParams) (reset : Bool) (cands : List Candidate) : ActivationResult :=
  let ranked := sortCandidates cands
  let req := selectRequired p reset ranked
  let opt := selectOptional p reset req ranked
  let packed := packFrame p.maxRecommendationTokens req opt
  let status :=
    if packed.required.isEmpty && packed.optional.isEmpty then ActivationStatus.noSkillNeeded
    else ActivationStatus.scored
  { status := status
    required := packed.required
    optional := packed.optional
    frame := packed.frame
    reason := packed.reason }

end SkillIssueFormal.Activation
