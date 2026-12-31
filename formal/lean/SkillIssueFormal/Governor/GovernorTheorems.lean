import SkillIssueFormal.Governor.Model

/-!
Unified metered InvocationGovernor budget, single-use permit consumption,
non-vacuous rolling-minute induction, concrete validated cache batch checks,
and positive reachability witnesses (THM_GOV_01, THM_GOV_02).
-/

namespace SkillIssueFormal.Governor

/-! ## Permit count and rolling-minute induction helpers -/

private theorem rollingCount_append (gs : GovernorState) (p : Permit) (t : Nat) :
    rollingCount { gs with log := gs.log ++ [p] } t =
      rollingCount gs t + (if inRollingMinute t p.chargedMs then 1 else 0) := by
  unfold rollingCount
  rw [List.countP_append]
  simp

private theorem turnCount_append_ge (gs : GovernorState) (p : Permit)
    (sessionId turnSeq : Nat) :
    turnCount gs sessionId turnSeq ≤
      turnCount { gs with log := gs.log ++ [p] } sessionId turnSeq := by
  unfold turnCount
  rw [List.countP_append]
  omega

private theorem sessionCount_append_ge (gs : GovernorState) (p : Permit)
    (sessionId : Nat) :
    sessionCount gs sessionId ≤
      sessionCount { gs with log := gs.log ++ [p] } sessionId := by
  unfold sessionCount
  rw [List.countP_append]
  omega

private theorem rollingCount_mono_in_window (log : List Permit) (s t : Nat)
    (hord : orderedBefore log s) (hst : s ≤ t) :
    log.countP (fun p => inRollingMinute t p.chargedMs) ≤
      log.countP (fun p => inRollingMinute s p.chargedMs) := by
  induction log with
  | nil => simp
  | cons hd tl ih =>
      have hhd : hd.chargedMs ≤ s := hord hd (List.mem_cons_self ..)
      have htl : orderedBefore tl s := fun p hp => hord p (List.mem_cons_of_mem _ hp)
      have hstep := ih htl
      have himp : inRollingMinute t hd.chargedMs = true → inRollingMinute s hd.chargedMs = true := by
        intro ht
        unfold inRollingMinute at ht ⊢
        simp only [decide_eq_true_eq] at ht ⊢
        omega
      simp only [List.countP_cons]
      cases ht : inRollingMinute t hd.chargedMs with
      | false =>
          cases hs : inRollingMinute s hd.chargedMs <;> simp_all <;> omega
      | true =>
          have hs := himp ht
          simp [hs]
          omega

private theorem tryGrant_preserves_bounded (gs : GovernorState) (req : GrantRequest)
    (minuteCap : Nat)
    (hcap : req.limits.minute = .atMost minuteCap)
    (hbound : boundedLog minuteCap gs)
    (hord : orderedBefore gs.log req.nowMs) :
    boundedLog minuteCap (grantState (tryGrant gs req)) := by
  unfold tryGrant
  by_cases hdur : req.durableAvailable = false
  · simp [hdur, grantState]; exact hbound
  · have hdurT : req.durableAvailable = true := by
      cases h : req.durableAvailable <;> simp_all
    by_cases hbr : req.breakerAllowed = false
    · simp [hdurT, hbr, grantState]; exact hbound
    · have hbrT : req.breakerAllowed = true := by
        cases h : req.breakerAllowed <;> simp_all
      by_cases hclk : req.nowMs < gs.lastClockMs
      · simp [hdurT, hbrT, hclk, grantState]; exact hbound
      · by_cases hret : req.nowMs < req.retryUntilMs
        · simp [hdurT, hbrT, hclk, hret, grantState]; exact hbound
        · by_cases hdl : req.nowMs > req.deadlineMs
          · simp [hdurT, hbrT, hclk, hret, hdl, grantState]; exact hbound
          · by_cases hlim : withinLimits req.limits (usageAt gs req.sessionId req.turnSeq req.nowMs) = false
            · simp [hdurT, hbrT, hclk, hret, hdl, hlim, grantState]; exact hbound
            · have hlimT : withinLimits req.limits (usageAt gs req.sessionId req.turnSeq req.nowMs) = true := by
                cases h : withinLimits req.limits (usageAt gs req.sessionId req.turnSeq req.nowMs) <;> simp_all
              have hroom : rollingCount gs req.nowMs < minuteCap := by
                unfold withinLimits at hlimT
                simp only [Bool.and_eq_true, hcap, Limit.allows, usageAt] at hlimT
                exact of_decide_eq_true hlimT.2
              simp only [hdurT, hbrT, hclk, hret, hdl, hlimT, Bool.not_true,
                Bool.false_eq_true, ↓reduceIte, grantState]
              intro t
              have hrec : rollingCount { gs with
                  log := gs.log ++ [⟨gs.nextPermitId, req.sessionId, req.turnSeq, req.nowMs, false⟩],
                  nextPermitId := gs.nextPermitId + 1,
                  lastClockMs := req.nowMs } t =
                  rollingCount gs t + (if inRollingMinute t req.nowMs then 1 else 0) := by
                unfold rollingCount
                rw [List.countP_append]
                simp
              rw [hrec]
              by_cases hwin : inRollingMinute t req.nowMs = true
              · simp only [hwin, ↓reduceIte]
                have hst : req.nowMs ≤ t := (of_decide_eq_true hwin).1
                have hle := rollingCount_mono_in_window gs.log req.nowMs t hord hst
                change rollingCount gs t ≤ rollingCount gs req.nowMs at hle
                omega
              · simp only [hwin, Bool.false_eq_true, ↓reduceIte]
                have := hbound t
                omega

private theorem tryGrant_preserves_ordered (gs : GovernorState) (req : GrantRequest)
    (nextTs : Nat) (hord : orderedBefore gs.log nextTs) (hreq : req.nowMs ≤ nextTs) :
    orderedBefore (grantState (tryGrant gs req)).log nextTs := by
  unfold tryGrant
  split
  · exact hord
  · split
    · exact hord
    · split
      · exact hord
      · split
        · exact hord
        · split
          · exact hord
          · dsimp only
            split
            · exact hord
            · intro p hp
              simp only [grantState, List.mem_append, List.mem_singleton] at hp
              rcases hp with hmem | rfl
              · exact hord p hmem
              · exact hreq

theorem tryGrant_preserves_unique (gs : GovernorState) (req : GrantRequest)
    (huniq : idsUnique gs) :
    idsUnique (grantState (tryGrant gs req)) := by
  unfold tryGrant
  split
  · exact huniq
  · split
    · exact huniq
    · split
      · exact huniq
      · split
        · exact huniq
        · split
          · exact huniq
          · dsimp only
            split
            · exact huniq
            · simp only [grantState, idsUnique]
              constructor
              · rw [List.map_append, List.nodup_append]
                refine ⟨huniq.1, by simp, ?_⟩
                intro a ha b hb
                simp only [List.mem_map] at ha
                obtain ⟨p, hp, rfl⟩ := ha
                simp only [List.mem_map, List.mem_singleton] at hb
                obtain ⟨q, rfl, rfl⟩ := hb
                have hlt := huniq.2 p hp
                dsimp only
                omega
              · intro p hp
                simp only [List.mem_append, List.mem_singleton] at hp
                rcases hp with hmem | rfl
                · have := huniq.2 p hmem; omega
                · dsimp only; omega

/-- Non-vacuous fold induction over sorted requests with an ordered initial prefix. -/
private theorem foldGrants_preserves_invariants (minuteCap : Nat)
    (reqs : List GrantRequest) (init : GovernorState)
    (hbound : boundedLog minuteCap init)
    (huniq : idsUnique init)
    (hsorted : sortedRequests reqs)
    (hcaps : ∀ r, r ∈ reqs → r.limits.minute = .atMost minuteCap)
    (hprefix : ∀ r, r ∈ reqs → orderedBefore init.log r.nowMs) :
    boundedLog minuteCap (foldGrants init reqs) ∧ idsUnique (foldGrants init reqs) := by
  induction reqs generalizing init with
  | nil => exact ⟨hbound, huniq⟩
  | cons hd tl ih =>
      simp only [foldGrants, List.foldl_cons]
      have hcapHd := hcaps hd (List.mem_cons_self)
      have hordHd := hprefix hd (List.mem_cons_self)
      have hb' := tryGrant_preserves_bounded init hd minuteCap hcapHd hbound hordHd
      have hu' := tryGrant_preserves_unique init hd huniq
      have htlSorted : sortedRequests tl := by
        cases tl with
        | nil => trivial
        | cons b rest => exact hsorted.2
      have htlCaps : ∀ r, r ∈ tl → r.limits.minute = .atMost minuteCap :=
        fun r hr => hcaps r (List.mem_cons_of_mem _ hr)
      have htlPrefix : ∀ r, r ∈ tl → orderedBefore (grantState (tryGrant init hd)).log r.nowMs := by
        intro r hr
        have hhdLe : hd.nowMs ≤ r.nowMs := by
          cases tl with
          | nil => cases hr
          | cons b rest =>
              have hle : hd.nowMs ≤ b.nowMs := hsorted.1
              have hrest : ∀ x, x ∈ b :: rest → b.nowMs ≤ x.nowMs := by
                have hmono : ∀ (cur : GrantRequest) (tail : List GrantRequest),
                    sortedRequests (cur :: tail) → ∀ x, x ∈ cur :: tail → cur.nowMs ≤ x.nowMs := by
                  intro cur tail
                  induction tail generalizing cur with
                  | nil =>
                      intro _ x hx
                      simp only [List.mem_singleton] at hx
                      subst hx; exact Nat.le_refl _
                  | cons y ys ihy =>
                      intro hs x hx
                      simp only [List.mem_cons] at hx
                      rcases hx with rfl | hx'
                      · exact Nat.le_refl _
                      · have h1 : cur.nowMs ≤ y.nowMs := hs.1
                        have h2 := ihy y hs.2 x (List.mem_cons.mpr hx')
                        omega
                exact hmono b rest hsorted.2
              have hbr : b.nowMs ≤ r.nowMs := hrest r hr
              omega
        exact tryGrant_preserves_ordered init hd r.nowMs (hprefix r (List.mem_cons_of_mem _ hr)) hhdLe
      exact ih (grantState (tryGrant init hd)) hb' hu' htlSorted htlCaps htlPrefix

private theorem consumePermit_single_use (gs : GovernorState) (permitId : Nat)
    (gs' : GovernorState) (p : Permit)
    (hcons : consumePermit gs permitId = some (gs', p)) :
    consumePermit gs' permitId = none ∧
    gs'.log.length = gs.log.length ∧
    gs'.nextPermitId = gs.nextPermitId ∧
    gs'.lastClockMs = gs.lastClockMs := by
  unfold consumePermit at hcons
  split at hcons
  · cases hcons
  · injection hcons with hpair
    have hgs : gs' = { gs with log := gs.log.map (Permit.markConsumed permitId) } :=
      (congrArg Prod.fst hpair).symm
    subst hgs
    refine ⟨?_, by simp, rfl, rfl⟩
    unfold consumePermit
    have hnone :
        (gs.log.map (Permit.markConsumed permitId)).find?
          (fun p => decide (p.id = permitId ∧ p.consumed = false)) = none := by
      rw [List.find?_eq_none]
      intro x hx
      simp only [List.mem_map] at hx
      obtain ⟨q, _, rfl⟩ := hx
      by_cases hid : q.id = permitId <;> simp [Permit.markConsumed, hid]
    dsimp only
    rw [hnone]

private theorem rollingCount_nondecreasing_without_expiry (gs : GovernorState) (t1 t2 : Nat)
    (hnoExp : ∀ p, p ∈ gs.log → inRollingMinute t1 p.chargedMs = true →
      inRollingMinute t2 p.chargedMs = true) :
    rollingCount gs t1 ≤ rollingCount gs t2 := by
  unfold rollingCount
  generalize gs.log = log at hnoExp ⊢
  induction log with
  | nil => simp
  | cons hd tl ih =>
      simp only [List.countP_cons]
      have htl := ih (fun p hp => hnoExp p (List.mem_cons_of_mem _ hp))
      cases h1 : inRollingMinute t1 hd.chargedMs with
      | false =>
          cases inRollingMinute t2 hd.chargedMs <;> simp_all <;> omega
      | true =>
          have h2 := hnoExp hd (List.mem_cons_self) h1
          simp [h2]
          omega

/-! ## THM_GOV_01: Unified atomic grant, single-use permit, and non-vacuous induction -/

/-- THM_GOV_01:
- A granted call atomically appends one unique permit, incrementing `turn`, `session`,
  and `minute` counts by `+1` within every finite cap and respecting all hard gates.
- A denied call is a complete state no-op (`sameState = gs`) and spends `0`.
- Each committed permit can be consumed at most once (`consumePermit` returns `none`
  on any second attempt).
- Within a session, `turnCount` and `sessionCount` are monotone non-decreasing across
  every `tryGrant`; `rollingCount` cannot decrease unless a permit expires out of window.
- Non-vacuous induction starting from `GovernorState.empty`: over any sorted request
  stream with fixed finite minute cap `M`, every rolling-minute window `(t - 60000, t]`
  contains at most `M` committed permits and all permit IDs remain unique. -/
theorem THM_GOV_01 (gs : GovernorState) (req : GrantRequest)
    (minuteCap sessionId turnSeq permitId t1 t2 : Nat) :
    (∀ next p, tryGrant gs req = .granted next p →
      next.log = gs.log ++ [p] ∧
      p.id = gs.nextPermitId ∧
      p.chargedMs = req.nowMs ∧
      p.consumed = false ∧
      next.nextPermitId = gs.nextPermitId + 1 ∧
      next.lastClockMs = req.nowMs ∧
      turnCount next req.sessionId req.turnSeq = turnCount gs req.sessionId req.turnSeq + 1 ∧
      sessionCount next req.sessionId = sessionCount gs req.sessionId + 1 ∧
      rollingCount next req.nowMs = rollingCount gs req.nowMs + 1 ∧
      withinLimits req.limits (usageAt gs req.sessionId req.turnSeq req.nowMs) = true ∧
      req.durableAvailable = true ∧
      req.breakerAllowed = true ∧
      gs.lastClockMs ≤ req.nowMs ∧
      req.retryUntilMs ≤ req.nowMs ∧
      req.nowMs ≤ req.deadlineMs ∧
      grantDebitDelta (tryGrant gs req) = 1) ∧
    (∀ gs' reason, tryGrant gs req = .denied gs' reason →
      gs' = gs ∧ grantDebitDelta (tryGrant gs req) = 0) ∧
    ((req.nowMs < req.retryUntilMs ∨ req.breakerAllowed = false ∨
      req.durableAvailable = false ∨ req.nowMs > req.deadlineMs ∨
      req.nowMs < gs.lastClockMs) →
      ∀ next p, tryGrant gs req ≠ .granted next p) ∧
    (∀ gs' p, consumePermit gs permitId = some (gs', p) →
      consumePermit gs' permitId = none ∧
      gs'.log.length = gs.log.length ∧
      gs'.nextPermitId = gs.nextPermitId ∧
      gs'.lastClockMs = gs.lastClockMs) ∧
    (turnCount gs sessionId turnSeq ≤
      turnCount (grantState (tryGrant gs req)) sessionId turnSeq ∧
     sessionCount gs sessionId ≤
      sessionCount (grantState (tryGrant gs req)) sessionId) ∧
    ((∀ p, p ∈ gs.log → inRollingMinute t1 p.chargedMs = true →
      inRollingMinute t2 p.chargedMs = true) →
      rollingCount gs t1 ≤ rollingCount gs t2) ∧
    (∀ (reqs : List GrantRequest),
      sortedRequests reqs →
      (∀ r, r ∈ reqs → r.limits.minute = .atMost minuteCap) →
      boundedLog minuteCap (foldGrants GovernorState.empty reqs) ∧
      idsUnique (foldGrants GovernorState.empty reqs)) := by
  refine ⟨?_, ?_, ?_, ?_, ?_, rollingCount_nondecreasing_without_expiry gs t1 t2, ?_⟩
  · intro next p hg
    unfold tryGrant at hg
    by_cases hdur : req.durableAvailable = false
    · simp [hdur] at hg
    · have hdurT : req.durableAvailable = true := by
        cases h : req.durableAvailable <;> simp_all
      by_cases hbr : req.breakerAllowed = false
      · simp [hdurT, hbr] at hg
      · have hbrT : req.breakerAllowed = true := by
          cases h : req.breakerAllowed <;> simp_all
        by_cases hclk : req.nowMs < gs.lastClockMs
        · simp [hdurT, hbrT, hclk] at hg
        · by_cases hret : req.nowMs < req.retryUntilMs
          · simp [hdurT, hbrT, hclk, hret] at hg
          · by_cases hdl : req.nowMs > req.deadlineMs
            · simp [hdurT, hbrT, hclk, hret, hdl] at hg
            · by_cases hlim : withinLimits req.limits (usageAt gs req.sessionId req.turnSeq req.nowMs) = false
              · simp [hdurT, hbrT, hclk, hret, hdl, hlim] at hg
              · have hlimT : withinLimits req.limits (usageAt gs req.sessionId req.turnSeq req.nowMs) = true := by
                  cases h : withinLimits req.limits (usageAt gs req.sessionId req.turnSeq req.nowMs) <;> simp_all
                simp only [hdurT, hbrT, hclk, hret, hdl, hlimT, Bool.not_true,
                  Bool.false_eq_true, ↓reduceIte, GrantOutcome.granted.injEq] at hg
                rcases hg with ⟨rfl, rfl⟩
                refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_, ?_, hlimT, hdurT, hbrT,
                  by omega, by omega, by omega, ?_⟩
                · unfold turnCount; rw [List.countP_append]; simp
                · unfold sessionCount; rw [List.countP_append]; simp
                · unfold rollingCount; rw [List.countP_append]; simp [inRollingMinute, minuteWindowMs]
                · simp [tryGrant, hdurT, hbrT, hclk, hret, hdl, hlimT, grantDebitDelta]
  · intro gs' reason hd
    have hEq : gs' = gs := by
      unfold tryGrant at hd
      split at hd
      · exact (GrantOutcome.denied.inj hd).1.symm
      · split at hd
        · exact (GrantOutcome.denied.inj hd).1.symm
        · split at hd
          · exact (GrantOutcome.denied.inj hd).1.symm
          · split at hd
            · exact (GrantOutcome.denied.inj hd).1.symm
            · split at hd
              · exact (GrantOutcome.denied.inj hd).1.symm
              · dsimp only at hd
                split at hd
                · exact (GrantOutcome.denied.inj hd).1.symm
                · cases hd
    exact ⟨hEq, by rw [hd]; rfl⟩
  · intro hblock next p hg
    unfold tryGrant at hg
    rcases hblock with hret | hbr | hdur | hdl | hclk
    · split at hg
      · cases hg
      · split at hg
        · cases hg
        · split at hg
          · cases hg
          · cases hg
    · split at hg
      · cases hg
      · simp [hbr] at hg
    · simp [hdur] at hg
    · split at hg
      · cases hg
      · split at hg
        · cases hg
        · split at hg
          · cases hg
          · split at hg
            · cases hg
            · cases hg
    · split at hg
      · cases hg
      · split at hg
        · cases hg
        · cases hg
  · exact consumePermit_single_use gs permitId
  · unfold tryGrant
    split
    · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
    · split
      · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
      · split
        · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
        · split
          · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
          · split
            · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
            · dsimp only
              split
              · exact ⟨Nat.le_refl _, Nat.le_refl _⟩
              · exact ⟨turnCount_append_ge gs _ sessionId turnSeq,
                  sessionCount_append_ge gs _ sessionId⟩
  · intro reqs hsorted hcaps
    have hemptyB : boundedLog minuteCap GovernorState.empty := by
      intro t; simp [rollingCount, GovernorState.empty]
    have hemptyU : idsUnique GovernorState.empty := by
      simp [idsUnique, GovernorState.empty]
    have hemptyP : ∀ r, r ∈ reqs → orderedBefore GovernorState.empty.log r.nowMs := by
      intro _ _ _ h; cases h
    exact foldGrants_preserves_invariants minuteCap reqs GovernorState.empty
      hemptyB hemptyU hsorted hcaps hemptyP

/-! ## THM_GOV_02: Concrete validated batch, strict freshness, exact typed key equality -/

/-- THM_GOV_02:
- Serving a cached entry implies current authorization (`preflightAuthorized = true`),
  concrete validated batch completeness (`batchCompleteAndValid entry.observations inp.reqKey = true`,
  nonempty, bounded scores `≤ 10000`, exact ordered handle match, unique handles),
  exact authorized group coverage, and one bounded sentinel per choice group with its exact handles.
  strict freshness (`createdMs ≤ nowMs ∧ nowMs - createdMs < ttlMs`), and exact equality
  of every abstract typed `CacheKey` field.
- Both `skipLocal` and `serveCache` spend `0` HTTP permits and establish no delivery.
- Applying a governor decision leaves the session registry unchanged (`¬ newPresent`). -/
theorem THM_GOV_02 (r : Session.Registry) (inp : GovernorInput)
    (target : Session.SessionRef) (key : Session.ScopedKey) :
    (∀ entry, decideGovernor inp = .serveCache entry →
      inp.preflightAuthorized = true ∧
      batchCompleteAndValid entry.observations inp.reqKey = true ∧
      entry.observations ≠ [] ∧
      (∀ o, o ∈ entry.observations → o.scoreBps ≤ 10000) ∧
      entry.observations.map (·.handle) = inp.reqKey.orderedCandidates.map (·.handle) ∧
      (entry.observations.map (·.handle)).Nodup ∧
      (∀ o n, o ∈ entry.observations → o.noneBps = some n → n ≤ 10000) ∧
      (∀ g, (∃ o ∈ entry.observations, o.groupId = g) ↔
        g ∈ List.range inp.reqKey.authorizedRequestBodies.length) ∧
      (isChoiceMode inp.reqKey.mode = true →
        inp.reqKey.choiceGroups.map (·.id) = List.range inp.reqKey.authorizedRequestBodies.length ∧
        ∀ group ∈ inp.reqKey.choiceGroups,
          ((group.rows entry.observations).map (·.handle)).Perm group.handles ∧
          group.handles.Nodup ∧
          ((group.rows entry.observations).filter (·.noneBps.isSome)).length = 1) ∧
      entry.createdMs ≤ inp.grantReq.nowMs ∧
      inp.grantReq.nowMs - entry.createdMs < entry.ttlMs ∧
      entry.key = inp.reqKey ∧
      entry.key.schemaVersion = inp.reqKey.schemaVersion ∧
      entry.key.endpointKey = inp.reqKey.endpointKey ∧
      entry.key.modelPin = inp.reqKey.modelPin ∧
      entry.key.policyRevision = inp.reqKey.policyRevision ∧
      entry.key.scopeDigest = inp.reqKey.scopeDigest ∧
      entry.key.catalogFingerprint = inp.reqKey.catalogFingerprint ∧
      entry.key.mode = inp.reqKey.mode ∧
      entry.key.templateRevision = inp.reqKey.templateRevision ∧
      entry.key.renderedState = inp.reqKey.renderedState ∧
      entry.key.orderedCandidates = inp.reqKey.orderedCandidates ∧
      entry.key.authorizedRequestBodies = inp.reqKey.authorizedRequestBodies ∧
      entry.key.choiceGroups = inp.reqKey.choiceGroups) ∧
    (∀ reason, (Decision.skipLocal reason).debitDelta = 0 ∧
      (Decision.skipLocal reason).establishesDelivery = false) ∧
    (∀ entry, (Decision.serveCache entry).debitDelta = 0 ∧
      (Decision.serveCache entry).establishesDelivery = false) ∧
    (¬ newPresent r (applyGovernorDecision r inp).1 target key) := by
  refine ⟨?_, (fun _ => ⟨rfl, rfl⟩), (fun _ => ⟨rfl, rfl⟩), ?_⟩
  · intro entry hserve
    unfold decideGovernor at hserve
    split at hserve
    · cases hserve
    · split at hserve
      · cases hserve
      · split at hserve
        · cases hserve
        · split at hserve
          · cases hserve
          · split at hserve
            · cases hserve
            · cases hc : inp.cached with
              | none =>
                  simp only [hc, tryCallScorer] at hserve
                  split at hserve
                  · cases hserve
                  · split at hserve <;> cases hserve
              | some ce =>
                  simp only [hc] at hserve
                  by_cases hhit : cacheValidHit ce inp.reqKey inp.preflightAuthorized inp.grantReq.nowMs = true
                  · simp only [hhit, ↓reduceIte, Decision.serveCache.injEq] at hserve
                    subst hserve
                    unfold cacheValidHit cacheFresh at hhit
                    simp only [Bool.and_eq_true, decide_eq_true_eq] at hhit
                    rcases hhit with ⟨⟨⟨hauth, hbatch⟩, ⟨hle, hlt⟩⟩, hkey⟩
                    have hb := hbatch
                    unfold batchCompleteAndValid at hb
                    simp only [Bool.and_eq_true, decide_eq_true_eq, Bool.not_eq_true'] at hb
                    rcases hb with
                      ⟨⟨⟨⟨⟨⟨hnonempty, hallValid⟩, hhandles⟩, hnodup⟩,
                        hcovered⟩, hallowed⟩, hchoice⟩
                    have hne : ce.observations ≠ [] := by
                      intro hemp; simp [hemp] at hnonempty
                    have hscores : ∀ o, o ∈ ce.observations → o.scoreBps ≤ 10000 := by
                      intro o ho
                      have hv := List.all_eq_true.mp hallValid o ho
                      unfold CachedObservation.valid at hv
                      simp only [Bool.and_eq_true, decide_eq_true_eq] at hv
                      exact hv.1
                    have hsentinels : ∀ o n, o ∈ ce.observations → o.noneBps = some n → n ≤ 10000 := by
                      intro o n ho hn
                      have hv := List.all_eq_true.mp hallValid o ho
                      simp [CachedObservation.valid, hn] at hv
                      exact hv.2
                    have hgroups : ∀ g, (∃ o ∈ ce.observations, o.groupId = g) ↔
                        g ∈ List.range inp.reqKey.authorizedRequestBodies.length := by
                      intro g
                      constructor
                      · rintro ⟨o, ho, rfl⟩
                        exact of_decide_eq_true (List.all_eq_true.mp hallowed o ho)
                      · intro hg
                        obtain ⟨o, ho, he⟩ := List.any_eq_true.mp (List.all_eq_true.mp hcovered g hg)
                        exact ⟨o, ho, of_decide_eq_true he⟩
                    refine ⟨hauth, hbatch, hne, hscores, hhandles, hnodup, hsentinels, hgroups, ?_,
                      hle, hlt, hkey, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
                    · intro hm
                      have hvalid := hchoice
                      simp only [hm, Bool.not_true, Bool.false_or, Bool.and_eq_true,
                        decide_eq_true_eq] at hvalid
                      refine ⟨hvalid.1, ?_⟩
                      intro group hg
                      have hgroup := of_decide_eq_true (List.all_eq_true.mp hvalid.2 group hg)
                      have hrows : ((group.rows ce.observations).map (·.handle)).Nodup :=
                        (List.filter_sublist.map CachedObservation.handle).nodup hnodup
                      exact ⟨hgroup.1, hrows.perm hgroup.1, hgroup.2⟩
                    all_goals simp [hkey]
                  · simp only [hhit, Bool.false_eq_true, ↓reduceIte, tryCallScorer] at hserve
                    split at hserve
                    · cases hserve
                    · split at hserve <;> cases hserve
  · intro ⟨hnot, hpres⟩
    exact hnot hpres

/-! ## Positive reachability witnesses -/

private def sampleCandidate : OrderedCandidate :=
  { handle := 1
    scopeRootId := "root"
    skillId := "sql"
    fp := 42
    approvedPrompt := "Help with SQL queries" }

private def sampleCacheKey : CacheKey :=
  { schemaVersion := 1
    endpointKey := "https://scorer.example/v1/systemone"
    modelPin := "pin-v1"
    policyRevision := 3
    scopeDigest := "scope-proj-wt-sess-1"
    catalogFingerprint := 1001
    mode := "primary-64"
    templateRevision := 2
    renderedState := "user asks about sql"
    orderedCandidates := [sampleCandidate]
    authorizedRequestBodies := [["batch-1-body"]] }

private def sampleChoiceKey : CacheKey :=
  { sampleCacheKey with
    mode := "choice-15"
    orderedCandidates := [sampleCandidate, { sampleCandidate with handle := 2, skillId := "rust" }]
    choiceGroups := [⟨0, [1, 2]⟩] }

private def sampleLimits : Limits :=
  { turn := .atMost 6, session := .atMost 60, minute := .atMost 1 }

private def sampleReq1 : GrantRequest :=
  { sessionId := 1, turnSeq := 1, nowMs := 1000, retryUntilMs := 500,
    breakerAllowed := true, deadlineMs := 5000, durableAvailable := true,
    limits := sampleLimits }

private def sampleReq2Denied : GrantRequest :=
  { sampleReq1 with turnSeq := 2, nowMs := 30000, deadlineMs := 70000 }

private def sampleReq3AfterExpiry : GrantRequest :=
  { sampleReq1 with turnSeq := 3, nowMs := 61000, deadlineMs := 70000 }

private def sampleValidObs : List CachedObservation :=
  [{ handle := 1, scoreBps := 8200, groupId := 0, noneBps := none }]

private def sampleFreshEntry : CacheEntry :=
  { key := sampleCacheKey
    createdMs := 900
    ttlMs := 300
    observations := sampleValidObs }

private def sampleChoiceRows (sentinel : Option Nat) (groupId : Nat)
    (secondSentinel : Option Nat) : List CachedObservation :=
  [⟨1, 8200, 0, sentinel⟩, ⟨2, 7200, groupId, secondSentinel⟩]

private def sampleSeparatedChoiceKey : CacheKey :=
  { sampleChoiceKey with
    authorizedRequestBodies := [["batch-1-body"], ["batch-2-body"]]
    choiceGroups := [⟨0, [1]⟩, ⟨1, [2]⟩] }

/-- Positive reachability witness:
- grants a permit from `GovernorState.empty` incrementing usage to `⟨1, 1, 1⟩`,
- decides `callScorer` with `debitDelta = 1`,
- runs a concrete non-vacuous 3-request sorted sequence (`[1000, 30000, 61000]`,
  `minuteCap = 1`) producing a nonempty 2-permit committed log where request 2 is
  denied as `.budget` (no-op) and request 3 is granted after expiry, and
- confirms single-use permit consumption succeeds once and fails on replay. -/
theorem governor_grant_witness :
    let seq := [sampleReq1, sampleReq2Denied, sampleReq3AfterExpiry]
    let after := foldGrants GovernorState.empty seq
    let p1 : Permit := { id := 1, sessionId := 1, turnSeq := 1, chargedMs := 1000, consumed := false }
    let p2 : Permit := { id := 2, sessionId := 1, turnSeq := 3, chargedMs := 61000, consumed := false }
    let inp : GovernorInput :=
      { profile := .adaptive
        isPush := true
        isDuplicate := false
        stableAck := false
        emptyCandidates := false
        debounced := false
        preflightAuthorized := true
        reqKey := sampleCacheKey
        cached := none
        govState := GovernorState.empty
        grantReq := sampleReq1 }
    sortedRequests seq ∧
    after.log = [p1, p2] ∧
    boundedLog 1 after ∧
    idsUnique after ∧
    decideGovernor inp = .callScorer { log := [p1], nextPermitId := 2, lastClockMs := 1000 } p1 ∧
    (decideGovernor inp).debitDelta = 1 ∧
    (∃ gs', consumePermit after 1 = some (gs', p1) ∧ consumePermit gs' 1 = none) ∧
    let mixed := runLedger GovernorState.empty [.grant sampleReq1, .consume 1, .grant sampleReq3AfterExpiry]
    mixed.log = [{ p1 with consumed := true }, p2] ∧ consumePermit mixed 1 = none := by
  have hsorted : sortedRequests [sampleReq1, sampleReq2Denied, sampleReq3AfterExpiry] := by
    simp [sortedRequests, sampleReq1, sampleReq2Denied, sampleReq3AfterExpiry]
  have hcaps : ∀ r, r ∈ [sampleReq1, sampleReq2Denied, sampleReq3AfterExpiry] →
      r.limits.minute = .atMost 1 := by
    intro r hr
    simp only [List.mem_cons, List.not_mem_nil, or_false] at hr
    rcases hr with rfl | rfl | rfl <;> rfl
  have hinv := (THM_GOV_01 GovernorState.empty sampleReq1 1 1 1 1 1000 1000).2.2.2.2.2.2
    [sampleReq1, sampleReq2Denied, sampleReq3AfterExpiry] hsorted hcaps
  have hlog :
      (foldGrants GovernorState.empty [sampleReq1, sampleReq2Denied, sampleReq3AfterExpiry]).log =
        [{ id := 1, sessionId := 1, turnSeq := 1, chargedMs := 1000, consumed := false },
         { id := 2, sessionId := 1, turnSeq := 3, chargedMs := 61000, consumed := false }] := by
    decide
  have hcons : ∃ gs' : GovernorState,
      consumePermit (foldGrants GovernorState.empty
        [sampleReq1, sampleReq2Denied, sampleReq3AfterExpiry]) 1 =
        some (gs', { id := 1, sessionId := 1, turnSeq := 1, chargedMs := 1000, consumed := false }) ∧
      consumePermit gs' 1 = none := by
    let p1 : Permit := { id := 1, sessionId := 1, turnSeq := 1, chargedMs := 1000, consumed := false }
    let p1Used : Permit := { p1 with consumed := true }
    let p2 : Permit := { id := 2, sessionId := 1, turnSeq := 3, chargedMs := 61000, consumed := false }
    refine ⟨{ log := [p1Used, p2], nextPermitId := 3, lastClockMs := 61000 }, by decide, by decide⟩
  exact ⟨hsorted, hlog, hinv.1, hinv.2, by decide, by decide, hcons, by decide, by decide⟩

/-- Positive reachability witness:
- an authorized, strictly fresh, key-matching cache entry with a concrete complete
  validated batch returns `serveCache` with `0` debit,
- `cacheFresh` at exact TTL equality (`nowMs - createdMs = ttlMs`) returns `false`,
- an out-of-range score (`10001`) fails `batchCompleteAndValid`, and
- a choice group supplies its exact handles and exactly one bounded sentinel. Missing or
  conflicting sentinels and an unexpected group are rejected. -/
theorem governor_cache_hit_witness :
    let inp : GovernorInput :=
      { profile := .adaptive
        isPush := true
        isDuplicate := false
        stableAck := false
        emptyCandidates := false
        debounced := false
        preflightAuthorized := true
        reqKey := sampleCacheKey
        cached := some sampleFreshEntry
        govState := GovernorState.empty
        grantReq := sampleReq1 }
    let choiceEntry := { sampleFreshEntry with
      key := sampleChoiceKey, observations := sampleChoiceRows (some 1000) 0 none }
    let extraGroupKey := { sampleChoiceKey with choiceGroups := [⟨0, [1]⟩] }
    batchCompleteAndValid sampleValidObs sampleCacheKey = true ∧
    decideGovernor inp = .serveCache sampleFreshEntry ∧
    (decideGovernor inp).debitDelta = 0 ∧
    cacheFresh sampleFreshEntry 1200 = false ∧
    batchCompleteAndValid [{ handle := 1, scoreBps := 10001, groupId := 0, noneBps := none }]
      sampleCacheKey = false ∧
    batchCompleteAndValid (sampleChoiceRows (some 1000) 0 none) sampleChoiceKey = true ∧
    decideGovernor { inp with reqKey := sampleChoiceKey, cached := some choiceEntry } =
      .serveCache choiceEntry ∧
    batchCompleteAndValid (sampleChoiceRows none 0 none) sampleChoiceKey = false ∧
    batchCompleteAndValid (sampleChoiceRows (some 1000) 99 none) sampleChoiceKey = false ∧
    batchCompleteAndValid (sampleChoiceRows (some 1000) 99 none) extraGroupKey = false ∧
    batchCompleteAndValid (sampleChoiceRows (some 1000) 0 (some 9000)) sampleChoiceKey = false ∧
    batchCompleteAndValid (sampleChoiceRows (some 10001) 0 none) sampleChoiceKey = false ∧
    batchCompleteAndValid (sampleChoiceRows (some 1000) 1 (some 9000)) sampleSeparatedChoiceKey = true ∧
    batchCompleteAndValid [⟨1, 8200, 1, some 1000⟩, ⟨2, 7200, 0, some 9000⟩]
      sampleSeparatedChoiceKey = false := by
  have hvalid : batchCompleteAndValid sampleValidObs sampleCacheKey = true := by decide
  have hhit : cacheValidHit sampleFreshEntry sampleCacheKey true 1000 = true := by
    simp [cacheValidHit, cacheFresh, sampleFreshEntry, hvalid]
  have hdec :
      decideGovernor
        { profile := .adaptive
          isPush := true
          isDuplicate := false
          stableAck := false
          emptyCandidates := false
          debounced := false
          preflightAuthorized := true
          reqKey := sampleCacheKey
          cached := some sampleFreshEntry
          govState := GovernorState.empty
          grantReq := sampleReq1 } = .serveCache sampleFreshEntry := by
    simp [decideGovernor, sampleReq1, hhit]
  have hbadScore :
      batchCompleteAndValid [{ handle := 1, scoreBps := 10001, groupId := 0, noneBps := none }]
        sampleCacheKey = false := by
    simp [batchCompleteAndValid, CachedObservation.valid]
  exact ⟨hvalid, hdec, by rw [hdec]; rfl, by decide, hbadScore,
    by decide, by decide, by decide, by decide, by decide, by decide, by decide, by decide, by decide⟩

end SkillIssueFormal.Governor
