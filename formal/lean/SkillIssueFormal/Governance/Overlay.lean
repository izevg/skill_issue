import SkillIssueFormal.Activation.Ranking

namespace SkillIssueFormal.Governance

open SkillIssueFormal.Activation

/-- Two-tier persisted local operator approval evidence status. -/
inductive EvidenceStatus where
  | operatorReviewedUntested
  | localReplayVerified
deriving BEq, DecidableEq, Repr

/-- Evaluated runtime evidence status after validating pinned digests. -/
inductive EffectiveEvidence where
  | operatorReviewedUntested
  | localReplayVerified
  | staleUnverified
deriving BEq, DecidableEq, Repr

/-- Pinned verification digests required to keep `localReplayVerified` valid. -/
structure EvidencePins where
  corpusDigest : Nat
  rulesDigest : Nat
  aliasDigest : Nat
  testSetDigest : Nat
deriving BEq, DecidableEq, Repr

/-- Portable alias overlay entry keyed by `(namespaceId, skillId)` plus `expectedTextDigest`. -/
structure OverlayEntry where
  namespaceId : Nat
  skillId : Nat
  expectedTextDigest : Nat
  aliases : List Nat
  approvedAtMs : Nat
  evidence : EvidenceStatus
  pins : EvidencePins
deriving BEq, DecidableEq, Repr

/-- Compilation outcome: either active compiled aliases or strictly quarantined. -/
inductive OverlayOutcome where
  | active (aliases : List Nat) (evidence : EffectiveEvidence)
  | quarantined
deriving BEq, DecidableEq, Repr

def evaluateEvidence (status : EvidenceStatus) (pins live : EvidencePins) : EffectiveEvidence :=
  match status with
  | .operatorReviewedUntested => .operatorReviewedUntested
  | .localReplayVerified =>
      if pins = live then .localReplayVerified else .staleUnverified

/-- Compiles one overlay entry under unique namespace, non-duplicate key, matching text digest,
    positive approval timestamp, and non-empty alias bounds. -/
def compileOverlayEntry (entry : OverlayEntry) (nsRootCount : Nat) (duplicateKey : Bool)
    (liveTextDigest : Option Nat) (livePins : EvidencePins) : OverlayOutcome :=
  if nsRootCount != 1 || duplicateKey || entry.approvedAtMs == 0 || entry.aliases.isEmpty then
    .quarantined
  else
    match liveTextDigest with
    | none => .quarantined
    | some liveDigest =>
        if entry.expectedTextDigest == liveDigest then
          .active entry.aliases (evaluateEvidence entry.evidence entry.pins livePins)
        else
          .quarantined

/-- Active lexical aliases contributed to FTS5 `keywords` (always empty when quarantined). -/
def activeAliasesOf : OverlayOutcome → List Nat
  | .active aliases _ => aliases
  | .quarantined => []

/-- Catalog skill row separating delivery identity (`contentFingerprint`) from overlay aliases. -/
structure GovernedCatalogEntry where
  scopeRootId : Nat
  skillId : Nat
  textDigest : Nat
  resourceDigest : Nat
  contentFingerprint : Nat
  effectiveAliases : List Nat
deriving BEq, DecidableEq, Repr

/-- Per-session delivered binding tied strictly to `(scopeRootId, skillId, contentFingerprint)`. -/
structure DeliveredBinding where
  scopeRootId : Nat
  skillId : Nat
  deliveredFingerprint : Nat
  delivered : Bool
deriving BEq, DecidableEq, Repr

/-- Whether an active session binding remains delivered and suppressed under a catalog row. -/
def bindingRemainsDelivered (b : DeliveredBinding) (row : GovernedCatalogEntry) : Bool :=
  b.delivered && b.scopeRootId == row.scopeRootId && b.skillId == row.skillId &&
    b.deliveredFingerprint == row.contentFingerprint

/-- Applies an alias-only overlay update: updates `effectiveAliases`, leaves `contentFingerprint`
    (`delivery_identity`), `textDigest`, and `resourceDigest` strictly invariant. -/
def applyAliasOnlyUpdate (row : GovernedCatalogEntry) (newAliases : List Nat) :
    GovernedCatalogEntry :=
  { row with effectiveAliases := newAliases }

/-- Updates a session binding after catalog publication, invalidating only when
    `contentFingerprint` (`delivery_identity`) changes. -/
def reconcileBinding (b : DeliveredBinding) (nextRow : GovernedCatalogEntry) : DeliveredBinding :=
  if bindingRemainsDelivered b nextRow then b else { b with delivered := false }

/-- Advisory facets carried alongside a Stage 1 `ScopedRow` (strictly descriptive). -/
structure AdvisoryFacets where
  roles : List Nat
  domain : Option Nat
  scopeTier : Nat
deriving BEq, DecidableEq, Repr

/-- Stage 1 row paired with non-evicting advisory facets. -/
structure FacetedRow where
  base : ScopedRow
  facets : AdvisoryFacets
deriving BEq, DecidableEq, Repr

def stripFacets (rows : List FacetedRow) : List ScopedRow :=
  rows.map (·.base)

def replaceFacets (rows : List FacetedRow) (f : AdvisoryFacets → AdvisoryFacets) :
    List FacetedRow :=
  rows.map (fun r => { r with facets := f r.facets })

/-- THM-GOV-OVERLAY-01: Alias-only overlay updates preserve `delivery_identity`
    (`contentFingerprint`) and keep already-delivered `(skillId, version)` bindings delivered. -/
theorem THM_GOV_OVERLAY_01_DELIVERY_IDENTITY_PRESERVED
    (row : GovernedCatalogEntry) (b : DeliveredBinding) (newAliases : List Nat)
    (hDeliv : bindingRemainsDelivered b row = true) :
    let updated := applyAliasOnlyUpdate row newAliases
    updated.contentFingerprint = row.contentFingerprint ∧
    updated.textDigest = row.textDigest ∧
    updated.resourceDigest = row.resourceDigest ∧
    bindingRemainsDelivered b updated = true ∧
    reconcileBinding b updated = b := by
  intro updated
  refine ⟨rfl, rfl, rfl, ?_, ?_⟩
  · simpa [updated, applyAliasOnlyUpdate, bindingRemainsDelivered] using hDeliv
  · simp [updated, applyAliasOnlyUpdate, reconcileBinding, bindingRemainsDelivered] at hDeliv ⊢
    simp [hDeliv]

/-- THM-GOV-OVERLAY-02: Any overlay entry with stale `expectedTextDigest`, unmapped or ambiguous
    namespace (`nsRootCount ≠ 1`), duplicate key, missing skill, zero approval, or empty aliases
    is quarantined and contributes zero tokens to active FTS5 lexical aliases. -/
theorem THM_GOV_OVERLAY_02_QUARANTINE_EXCLUSION
    (entry : OverlayEntry) (nsRootCount : Nat) (duplicateKey : Bool)
    (liveTextDigest : Option Nat) (livePins : EvidencePins)
    (hBad : nsRootCount ≠ 1 ∨ duplicateKey = true ∨ entry.approvedAtMs = 0 ∨
      entry.aliases = [] ∨ liveTextDigest = none ∨
      (∃ d, liveTextDigest = some d ∧ entry.expectedTextDigest ≠ d)) :
    compileOverlayEntry entry nsRootCount duplicateKey liveTextDigest livePins = .quarantined ∧
    activeAliasesOf (compileOverlayEntry entry nsRootCount duplicateKey liveTextDigest livePins) = [] := by
  have hQ : compileOverlayEntry entry nsRootCount duplicateKey liveTextDigest livePins = .quarantined := by
    unfold compileOverlayEntry
    rcases hBad with hNs | hDup | hApp | hEmpty | hNone | ⟨d, hSome, hNe⟩
    · have h1 : (nsRootCount != 1) = true := by simp [bne_iff_ne, hNs]
      simp [h1]
    · simp [hDup]
    · simp [hApp]
    · simp [hEmpty]
    · split
      · rfl
      · simp [hNone]
    · split
      · rfl
      · simp [hSome, hNe]
  exact ⟨hQ, by simp [hQ, activeAliasesOf]⟩

/-- THM-GOV-OVERLAY-03: Whenever any pinned digest (`corpus`, `rules`, `alias`, or `testSet`)
    differs from live digests, `localReplayVerified` is automatically invalidated to `staleUnverified`. -/
theorem THM_GOV_OVERLAY_03_EVIDENCE_PIN_INVALIDATION
    (pins live : EvidencePins) (hDiff : pins ≠ live) :
    evaluateEvidence .localReplayVerified pins live = .staleUnverified := by
  simp [evaluateEvidence, hDiff]

/-- THM-GOV-FACET-04: Mutating advisory facets (`roles`, `domain`, `scopeTier`) leaves Stage 1
    visible winners, eligibility, evidence, candidate scores, and both shortlist outcomes strictly
    invariant. -/
theorem THM_GOV_FACET_04_STAGE1_INVARIANCE
    (rows : List FacetedRow) (f : AdvisoryFacets → AdvisoryFacets)
    (model : ScoreModel) (cs : List Nat) (online includeDelivered hasTerms : Bool)
    (k limit : Nat) :
    let before := stripFacets rows
    let after := stripFacets (replaceFacets rows f)
    let v0 := resolveWinners before
    let v1 := resolveWinners after
    v1 = v0 ∧
    v1.filter (eligible online includeDelivered) = v0.filter (eligible online includeDelivered) ∧
    v1.map (evidence v1 cs) = v0.map (evidence v0 cs) ∧
    candidates model v1 cs online includeDelivered = candidates model v0 cs online includeDelivered ∧
    selectShortlistOutcome hasTerms (candidates model v1 cs true includeDelivered) k .onlineSemantic =
      selectShortlistOutcome hasTerms (candidates model v0 cs true includeDelivered) k .onlineSemantic ∧
    selectShortlistOutcome hasTerms (candidates model v1 cs false includeDelivered) k (.lexicalPull limit) =
      selectShortlistOutcome hasTerms (candidates model v0 cs false includeDelivered) k (.lexicalPull limit) := by
  have hEq : stripFacets (replaceFacets rows f) = stripFacets rows := by
    simp [stripFacets, replaceFacets]
  simp [hEq]

end SkillIssueFormal.Governance
