import SkillIssueFormal.Activation.Ranking
import SkillIssueFormal.Governance.Overlay

namespace SkillIssueFormal.Activation

open SkillIssueFormal.Governance

/-- Per-concept and total additive `concept_signal` caps matching Rust `lexical/mod.rs`. -/
def maxConceptWeightBps : Nat := 2500
def maxTotalConceptSignalBps : Nat := 7500

/-- Independent Phase 2 retrieval arm toggles matching Rust `RetrievalArmConfig`. -/
structure RetrievalArms where
  protectedLiterals : Bool
  morphology : Bool
  ahoCorasickConcepts : Bool
deriving BEq, DecidableEq, Repr

/-- Evidence provenance rank matching Rust `ConceptEvidenceKind` (`Literal > Alias > Stem > Concept`). -/
inductive EvidenceKind where
  | concept
  | stem
  | alias
  | literal
deriving BEq, DecidableEq, Repr

def evidenceRank : EvidenceKind → Nat
  | .concept => 1
  | .stem => 2
  | .alias => 3
  | .literal => 4

/-- Concept match with identifier, evidence provenance, and raw weight in basis points. -/
structure ConceptHitModel where
  conceptId : Nat
  evidenceKind : EvidenceKind
  weightBps : Nat
deriving BEq, DecidableEq, Repr

/-- Exact Rust `better_hit` precedence: higher `EvidenceKind` wins, then higher clamped weight. -/
def betterConceptHit (cand prev : ConceptHitModel) : Bool :=
  let cw := min cand.weightBps maxConceptWeightBps
  let pw := min prev.weightBps maxConceptWeightBps
  let cr := evidenceRank cand.evidenceKind
  let pr := evidenceRank prev.evidenceKind
  decide (cr > pr ∨ (cr = pr ∧ cw > pw))

/-- Inserts one concept hit keeping the highest-precedence clamped hit per `conceptId`. -/
def upsertConceptHit (hit : ConceptHitModel) : List ConceptHitModel → List ConceptHitModel
  | [] => [{ hit with weightBps := min hit.weightBps maxConceptWeightBps }]
  | h :: hs =>
      let clamped := { hit with weightBps := min hit.weightBps maxConceptWeightBps }
      if hit.conceptId = h.conceptId then
        if betterConceptHit clamped h then clamped :: hs else h :: hs
      else
        h :: upsertConceptHit hit hs

/-- Deduplicates concept hits per `conceptId` by `(evidenceKind, clampedWeight)`. -/
def dedupConceptHits (hits : List ConceptHitModel) : List ConceptHitModel :=
  hits.foldl (fun acc h => upsertConceptHit h acc) []

/-- Bounded additive `concept_signal` in integer basis points `[0..=7500]`. -/
def boundedConceptSignalBps (hits : List ConceptHitModel) : Nat :=
  min maxTotalConceptSignalBps ((dedupConceptHits hits).map (·.weightBps)).sum

/-- THM-PHASE2-CONCEPT-BOUND: Deduplicated additive `concept_signal` is always in `[0..=7500]`,
    returns `0` on empty hits, and lets `Literal (weight 0)` suppress `Concept (weight w)` for
    the same `conceptId` (zero BM25+AC double-counting). -/
theorem THM_PHASE2_CONCEPT_SIGNAL_BOUNDED (hits : List ConceptHitModel) (cid w : Nat) :
    boundedConceptSignalBps hits ≤ maxTotalConceptSignalBps ∧
    (hits = [] → boundedConceptSignalBps hits = 0) ∧
    boundedConceptSignalBps
      [{ conceptId := cid, evidenceKind := .concept, weightBps := w },
       { conceptId := cid, evidenceKind := .literal, weightBps := 0 }] = 0 := by
  refine ⟨Nat.min_le_left _ _, ?_, ?_⟩
  · intro hNil
    subst hNil
    simp [boundedConceptSignalBps, dedupConceptHits]
  · simp [boundedConceptSignalBps, dedupConceptHits, upsertConceptHit, betterConceptHit, evidenceRank]

/-- Candidate evidence modeling Rust `LexicalEvidence` + derived pre-concept `is_lexical_winner`. -/
structure Phase2CandidateEvidence where
  scopeRootId : Nat
  skillId : Nat
  bm25NegBps : Nat
  exactIdHit : Bool
  projectScopeMatch : Bool
  conceptSignalBps : Nat
  activeContinuity : Bool := false
  activePrereq : Bool := false
deriving BEq, DecidableEq, Repr

/-- Direct pre-concept lexical evidence strictly excluding `+0.5` project scope preference. -/
def directLexicalBps (ev : Phase2CandidateEvidence) : Nat :=
  ev.bm25NegBps + if ev.exactIdHit then 10000 else 0

/-- Exact Rust `is_lexical_winner`: true iff direct pre-concept lexical evidence is positive. -/
def isLexicalWinner (ev : Phase2CandidateEvidence) : Bool :=
  decide (directLexicalBps ev > 0)

/-- Structural bonuses participate in pre-concept ranking only for direct winners. -/
def preConceptScoreBps (ev : Phase2CandidateEvidence) : Nat :=
  if isLexicalWinner ev then
    directLexicalBps ev + (if ev.projectScopeMatch then 5000 else 0) +
      (if ev.activeContinuity then 2500 else 0) + (if ev.activePrereq then 2500 else 0)
  else
    0

def phase2TotalBps (ev : Phase2CandidateEvidence) : Nat :=
  preConceptScoreBps ev + min ev.conceptSignalBps maxTotalConceptSignalBps

/-- Each pass has its own denominator. Quantization precedes the scoped tie break. -/
def phase2RankItem (xs : List Phase2CandidateEvidence) (score : Phase2CandidateEvidence → Nat)
    (c : Phase2CandidateEvidence) : RankItem :=
  let base := (xs.map score).foldl max 10000
  ⟨c.scopeRootId, c.skillId, quantizeRationalBps (score c) base⟩

def phase2Key (c : Phase2CandidateEvidence) : Nat × Nat := (c.scopeRootId, c.skillId)

/-- Descending score, then ascending scope and skill as in THM-RANK-01. -/
def phase2RankLe (a b : RankItem) : Bool := !rankLt b a

/-- The reference cutoff ranks only projected pre-concept scores and scoped keys.
    Neither concept weights nor input order are used to assign the winning slots. -/
def phase2BaselineKeys (xs : List Phase2CandidateEvidence) (cap : Nat) : List (Nat × Nat) :=
  let projected := (xs.filter isLexicalWinner).map (phase2RankItem xs preConceptScoreBps)
  ((projected.mergeSort phase2RankLe).take cap).map keyOf

/-- Sort full records by pre-concept rank before truncating. Only survivors are
    reranked with additive evidence. The second partition can fill spare slots. -/
def selectPhase2Bounded (xs : List Phase2CandidateEvidence) (cap : Nat) :
    List Phase2CandidateEvidence :=
  let pre := phase2RankItem xs preConceptScoreBps
  let total := phase2RankItem xs phase2TotalBps
  let rerank := fun a b => phase2RankLe (total a) (total b)
  let ranked := (xs.filter isLexicalWinner).mergeSort (fun a b => phase2RankLe (pre a) (pre b))
  let lexical := (ranked.take cap).mergeSort rerank
  let extra := xs.filter (fun c => !isLexicalWinner c && decide (c.conceptSignalBps > 0))
  lexical ++ (extra.mergeSort rerank).take (cap - lexical.length)

/-- THM-PHASE2-PRECONCEPT-WINNER-NON-EVICTION. At capacity, the reranked
    scoped keys are a permutation of the independently ranked baseline keys.
    A project bonus alone never makes a concept-only row a lexical winner. -/
theorem THM_PHASE2_PRECONCEPT_WINNER_NON_EVICTION
    (projConcept : Phase2CandidateEvidence)
    (hNoBm25 : projConcept.bm25NegBps = 0)
    (hNoExact : projConcept.exactIdHit = false)
    (cands : List Phase2CandidateEvidence) (cap : Nat)
    (hFull : cap ≤ (cands.filter isLexicalWinner).length) :
    isLexicalWinner projConcept = false ∧
    preConceptScoreBps projConcept = 0 ∧
    ((selectPhase2Bounded cands cap).map phase2Key).Perm (phase2BaselineKeys cands cap) ∧
    (selectPhase2Bounded cands cap).length = cap ∧
    ∀ c, c ∈ selectPhase2Bounded cands cap → isLexicalWinner c = true ∧ c ≠ projConcept := by
  have hNotLex : isLexicalWinner projConcept = false := by
    simp [isLexicalWinner, directLexicalBps, hNoBm25, hNoExact]
  let winners := cands.filter isLexicalWinner
  let pre := phase2RankItem cands preConceptScoreBps
  let ranked := winners.mergeSort (fun a b => phase2RankLe (pre a) (pre b))
  have hLen : (ranked.take cap).length = cap := by
    simp [ranked, winners, Nat.min_eq_left hFull]
  have hPerm : (selectPhase2Bounded cands cap).Perm (ranked.take cap) := by
    unfold selectPhase2Bounded
    simp only [List.length_mergeSort, List.length_take, Nat.min_eq_left hFull,
      Nat.sub_self, List.take_zero, List.append_nil]
    exact List.mergeSort_perm _ _
  have hProject : ranked.map pre = (winners.map pre).mergeSort phase2RankLe :=
    List.map_mergeSort (fun _ _ _ _ => rfl)
  have hKeys : (ranked.take cap).map phase2Key = phase2BaselineKeys cands cap := by
    change (ranked.take cap).map (keyOf ∘ pre) = _
    rw [← List.map_map, List.map_take, hProject]
    rfl
  refine ⟨hNotLex, by simp [preConceptScoreBps, hNotLex], ?_, hPerm.length_eq.trans hLen, ?_⟩
  · rw [← hKeys]
    exact hPerm.map phase2Key
  · intro c hc
    have hMem : c ∈ ranked := List.mem_of_mem_take (hPerm.subset hc)
    have hLex := (List.mem_filter.mp (List.mem_mergeSort.mp hMem)).2
    exact ⟨hLex, fun heq => by simp [heq, hNotLex] at hLex⟩

/-- The first input loses at cap one despite its boost, then wins the rerank at
    cap two. Equal scores resolve by scope before skill, even in reverse input order. -/
theorem THM_PHASE2_CUTOFF_ORDER_CONTROL :
    let low : Phase2CandidateEvidence := ⟨1, 1, 100, false, false, 2200, false, false⟩
    let high := { low with scopeRootId := 2, bm25NegBps := 1000, conceptSignalBps := 0 }
    let tied := { high with scopeRootId := 1, skillId := 3 }
    let earlier := { tied with skillId := 2 }
    let xs := [low, high]
    (xs.filter isLexicalWinner).take 1 ≠ selectPhase2Bounded xs 1 ∧
    phase2BaselineKeys xs 1 = [(2, 1)] ∧
    selectPhase2Bounded xs 1 = [high] ∧
    phase2BaselineKeys xs 2 = [(2, 1), (1, 1)] ∧
    selectPhase2Bounded xs 2 = [low, high] ∧
    selectPhase2Bounded [high, tied] 1 = [tied] ∧
    selectPhase2Bounded [tied, earlier] 1 = [earlier] := by
  simp +decide [selectPhase2Bounded, phase2BaselineKeys]

/-- Phase 2 extended `ScoreModel` adding bounded `concept_signal` strictly over visible winners. -/
def phase2ScoreModel (base : ScoreModel) (conceptHits : Nat × Nat → List ConceptHitModel) :
    ScoreModel where
  log := base.log
  bonus := fun slotKey =>
    base.bonus slotKey + (boundedConceptSignalBps (conceptHits slotKey) : Rat) / (10000 : Rat)

/-- THM-PHASE2-SCOPE-AND-MODE: Adding protected literals and bounded additive `concept_signal`
    preserves Phase 0 scope isolation (hidden/inactive/shadowed rows leave winners, scores,
    and both shortlist outcomes invariant), `|C| <= 64` online pass-through, and `emptyLexical`
    on zero evidence or unusable terms. -/
theorem THM_PHASE2_SCOPE_AND_MODE_PRESERVED
    (rows noise : List ScopedRow)
    (hNoise : ∀ n, n ∈ noise →
      n.projectVisible = false ∨ n.active = false ∨
      ∃ w, w ∈ resolveWinners rows ∧ w.skillId = n.skillId ∧ winnerBetter n w = false)
    (mixed : List ScopedRow) (perm : mixed.Perm (rows ++ noise))
    (valid : (mixed.map slot).Nodup)
    (base : ScoreModel) (conceptHits : Nat × Nat → List ConceptHitModel)
    (cs : List Nat) (d hasTerms : Bool) (k limit : Nat) :
    let m := phase2ScoreModel base conceptHits
    let v0 := resolveWinners rows
    let v1 := resolveWinners mixed
    v1 = v0 ∧
    candidates m v1 cs true d = candidates m v0 cs true d ∧
    candidates m v1 cs false d = candidates m v0 cs false d ∧
    selectShortlistOutcome hasTerms (candidates m v1 cs true d) k .onlineSemantic =
      selectShortlistOutcome hasTerms (candidates m v0 cs true d) k .onlineSemantic ∧
    selectShortlistOutcome hasTerms (candidates m v1 cs false d) k (.lexicalPull limit) =
      selectShortlistOutcome hasTerms (candidates m v0 cs false d) k (.lexicalPull limit) ∧
    ModeGuarantees hasTerms (candidates m v1 cs true d) k ∧
    ModeGuarantees hasTerms (candidates m v1 cs false d) k := by
  intro m v0 v1
  have hIso := THM_RANK_05_SCOPE_ISOLATION rows noise hNoise mixed perm valid m cs d hasTerms k limit
  rcases hIso with ⟨hv, _, _, _, _, hModes, hOnline, hPull, _⟩
  have hTrue := hModes true
  have hFalse := hModes false
  exact ⟨hv, hTrue.2.1, hFalse.2.1, hOnline, hPull, hTrue.2.2.2.2, hFalse.2.2.2.2⟩

/-- Catalog entry extended with pinned `analyzerVersion` and `glossaryVersion`. -/
structure AnalyzerPinnedEntry where
  catalog : GovernedCatalogEntry
  analyzerVersion : Nat
  glossaryVersion : Nat
deriving BEq, DecidableEq, Repr

/-- Updates analyzer and glossary versions without mutating `contentFingerprint` (`delivery_identity`). -/
def bumpAnalyzerAndGlossary (entry : AnalyzerPinnedEntry) (nextAnalyzer nextGlossary : Nat) :
    AnalyzerPinnedEntry :=
  { entry with analyzerVersion := nextAnalyzer, glossaryVersion := nextGlossary }

/-- THM-PHASE2-DELIVERY-IDENTITY: Updating `analyzerVersion` or `glossaryVersion` preserves
    `delivery_identity` (`contentFingerprint`), `textDigest`, `resourceDigest`, and keeps
    already-delivered session bindings delivered. -/
theorem THM_PHASE2_DELIVERY_IDENTITY_INVARIANT
    (entry : AnalyzerPinnedEntry) (binding : DeliveredBinding)
    (nextAnalyzer nextGlossary : Nat)
    (hDeliv : bindingRemainsDelivered binding entry.catalog = true) :
    let updated := bumpAnalyzerAndGlossary entry nextAnalyzer nextGlossary
    updated.catalog.contentFingerprint = entry.catalog.contentFingerprint ∧
    updated.catalog.textDigest = entry.catalog.textDigest ∧
    updated.catalog.resourceDigest = entry.catalog.resourceDigest ∧
    bindingRemainsDelivered binding updated.catalog = true ∧
    reconcileBinding binding updated.catalog = binding := by
  intro updated
  refine ⟨rfl, rfl, rfl, hDeliv, ?_⟩
  simp [updated, bumpAnalyzerAndGlossary, reconcileBinding, hDeliv]

/-- Isolated surface topic-drift computation parameterized by surface signature only. -/
def topicDriftForPrompt (surfaceSignature : List Nat) (_arms : RetrievalArms) : List Nat :=
  surfaceSignature

/-- THM-PHASE2-TOPIC-DRIFT-ISOLATED: Toggling any Phase 2 retrieval arm leaves topic-drift
    tokenization strictly invariant. -/
theorem THM_PHASE2_TOPIC_DRIFT_ARM_INVARIANT
    (surfaceSignature : List Nat) (a b : RetrievalArms) :
    topicDriftForPrompt surfaceSignature a = topicDriftForPrompt surfaceSignature b := rfl

end SkillIssueFormal.Activation
