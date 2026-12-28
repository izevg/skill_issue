import SkillIssueFormal.Breaker.Model

/-!
Circuit breaker safety, epoch fencing, trip origin, and lease-renewal theorems.
Covers THM-CB-01, THM-CB-02, THM-CB-03.
Matches docs/specs/core/activation-and-formal-invariants.md section 3.
-/

namespace SkillIssueFormal.Breaker

/--
THM-CB-01: No network call while Open before `openUntilMs`.
-/
theorem THM_CB_01 (st : BreakerState) (nowMs : Nat)
    (hopen : st.mode = Mode.openState)
    (hbefore : nowMs < st.openUntilMs) :
    allowRequest st nowMs = false := by
  unfold allowRequest
  rw [hopen]
  simp only [decide_eq_false_iff_not]
  omega

/--
THM-CB-02: From Closed, a tripping failure increments `consecutiveFails`, and opens the
breaker with preserved `tripOrigin`, `openUntilMs = nowMs + cooldownMs`, cleared lease,
and strictly advanced `probeEpoch` on `auth` or threshold reached.
-/
theorem THM_CB_02 (p : BreakerParams) (st : BreakerState) (kind : FailureKind) (nowMs : Nat)
    (origin : TripOrigin)
    (hclosed : st.mode = Mode.closed)
    (hclass : classifyFailure kind = some origin) :
    let st' := recordClosedFailure p st kind nowMs
    st'.consecutiveFails = st.consecutiveFails + 1 ∧
    ((origin = TripOrigin.auth ∨ st.consecutiveFails + 1 ≥ p.failureThreshold) →
      st'.mode = Mode.openState ∧
      st'.tripOrigin = some origin ∧
      st'.openUntilMs = nowMs + p.cooldownMs ∧
      st'.probeOwner = none ∧
      st'.probeLeaseUntilMs = 0 ∧
      st'.probeEpoch = st.probeEpoch + 1) := by
  unfold recordClosedFailure completeClosed
  rw [hclosed]
  simp only [ne_eq, not_true_eq_false, ↓reduceIte, hclass]
  by_cases hcond : origin = TripOrigin.auth ∨ st.consecutiveFails + 1 ≥ p.failureThreshold
  · have hb : (decide (origin = TripOrigin.auth) || decide (st.consecutiveFails + 1 ≥ p.failureThreshold)) = true := by
      simp [hcond]
    rw [hb]
    dsimp only [openWithOrigin]
    exact ⟨rfl, fun _ => ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩⟩
  · have hb : (decide (origin = TripOrigin.auth) || decide (st.consecutiveFails + 1 ≥ p.failureThreshold)) = false := by
      simp only [Bool.or_eq_false_iff, decide_eq_false_iff_not]
      exact ⟨fun h => hcond (Or.inl h), fun h => hcond (Or.inr h)⟩
    rw [hb]
    exact ⟨rfl, fun h => absurd h hcond⟩

/--
THM-CB-03: Full epoch-fenced Closed admission/completion and HalfOpen single-owner lease
integrity across claim, takeover, success, non-tripping exhaustion, tripping failure,
local policy rejection (with cooldown refresh), and stale completions.
-/
theorem THM_CB_03 (p : BreakerParams) (st : BreakerState) (owner epoch nowMs : Nat) :
    -- (a) Valid claim from Open at nowMs >= openUntilMs succeeds and advances epoch.
    (st.mode = Mode.openState → nowMs ≥ st.openUntilMs →
      ∃ st', claimProbe p st owner nowMs = some st' ∧
        st'.mode = Mode.halfOpen ∧
        st'.probeOwner = some owner ∧
        st'.probeLeaseUntilMs = nowMs + p.probeLeaseMs ∧
        st'.probeEpoch = st.probeEpoch + 1) ∧
    -- (b) Any accepted claim from Open required nowMs >= openUntilMs.
    (∀ st', st.mode = Mode.openState → claimProbe p st owner nowMs = some st' →
      nowMs ≥ st.openUntilMs ∧ st'.probeEpoch = st.probeEpoch + 1) ∧
    -- (c) Valid takeover from HalfOpen requires expired lease and advances epoch.
    (∀ st', st.mode = Mode.halfOpen → claimProbe p st owner nowMs = some st' →
      nowMs > st.probeLeaseUntilMs ∧
      st'.mode = Mode.halfOpen ∧
      st'.probeOwner = some owner ∧
      st'.probeLeaseUntilMs = nowMs + p.probeLeaseMs ∧
      st'.probeEpoch = st.probeEpoch + 1) ∧
    -- (d) Closed completion rejects stale epochs and non-Closed states; matching epoch succeeds.
    (∀ outcome, (st.mode ≠ Mode.closed ∨ epoch ≠ st.probeEpoch) →
      completeClosed p st epoch outcome nowMs = none) ∧
    (∀ outcome, st.mode = Mode.closed → epoch = st.probeEpoch →
      ∃ st', completeClosed p st epoch outcome nowMs = some st') ∧
    -- (e) Probe completion rejects non-HalfOpen, wrong owner, wrong epoch, or expired lease.
    (∀ outcome st', completeProbe p st owner epoch outcome nowMs = some st' →
      st.mode = Mode.halfOpen ∧
      st.probeOwner = some owner ∧
      epoch = st.probeEpoch ∧
      nowMs ≤ st.probeLeaseUntilMs) ∧
    -- (f) Valid success or non-tripping exhaustion closes, clears failures/origin/lease, and advances epoch.
    (∀ outcome st',
      (outcome = ProbeOutcome.success ∨ outcome = ProbeOutcome.nonTrippingExhausted) →
      completeProbe p st owner epoch outcome nowMs = some st' →
      st'.mode = Mode.closed ∧ st'.consecutiveFails = 0 ∧ st'.openUntilMs = 0 ∧ st'.tripOrigin = none ∧
      st'.probeOwner = none ∧ st'.probeLeaseUntilMs = 0 ∧ st'.probeEpoch = st.probeEpoch + 1) ∧
    -- (g) Valid tripping failure reopens with new origin, cooldown, cleared lease, and advanced epoch.
    (∀ origin st',
      completeProbe p st owner epoch (ProbeOutcome.trippingFailure origin) nowMs = some st' →
      st'.mode = Mode.openState ∧ st'.tripOrigin = some origin ∧
      st'.openUntilMs = nowMs + p.cooldownMs ∧ st'.probeOwner = none ∧
      st'.probeLeaseUntilMs = 0 ∧ st'.probeEpoch = st.probeEpoch + 1) ∧
    -- (h) Local policy rejection releases live lease to Open, preserves prior origin,
    --     advances epoch, clears lease, and refreshes cooldown so immediate reclaim fails.
    (∀ st', completeProbe p st owner epoch ProbeOutcome.localPolicyRejection nowMs = some st' →
      st'.mode = Mode.openState ∧
      st'.tripOrigin = st.tripOrigin ∧
      st'.openUntilMs = max st.openUntilMs (nowMs + p.cooldownMs) ∧
      st'.probeOwner = none ∧
      st'.probeLeaseUntilMs = 0 ∧
      st'.probeEpoch = st.probeEpoch + 1 ∧
      allowRequest st' nowMs = false ∧
      claimProbe p st' owner nowMs = none) ∧
    (st.mode = .closed → epoch = st.probeEpoch →
      completeClosed p st epoch .nonTripping nowMs = some st ∧
      completeClosed p st epoch (.failure .parse) nowMs = some st) ∧
    (st.mode = .halfOpen → nowMs > st.probeLeaseUntilMs →
      ∃ st', claimProbe p st owner nowMs = some st' ∧
        st'.probeOwner = some owner ∧ st'.probeEpoch = st.probeEpoch + 1 ∧
        st'.probeLeaseUntilMs = nowMs + p.probeLeaseMs) ∧
    (st.mode = .halfOpen → st.probeOwner = some owner → epoch = st.probeEpoch →
      nowMs ≤ st.probeLeaseUntilMs →
      ∀ outcome, ∃ st', completeProbe p st owner epoch outcome nowMs = some st') := by
  have hCooldown : p.cooldownMs > 0 := p.hCooldown
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro hopen hge
    have hnotlt : ¬ (nowMs < st.openUntilMs) := by omega
    let st' : BreakerState :=
      { st with
          mode := Mode.halfOpen
          probeOwner := some owner
          probeLeaseUntilMs := nowMs + p.probeLeaseMs
          probeEpoch := st.probeEpoch + 1 }
    refine ⟨st', by simp [claimProbe, hopen, hnotlt, st'], rfl, rfl, rfl, rfl⟩
  · intro st' hopen hclaim
    unfold claimProbe at hclaim
    rw [hopen] at hclaim
    by_cases hlt : nowMs < st.openUntilMs
    · simp [hlt] at hclaim
    · simp [hlt] at hclaim
      subst hclaim
      exact ⟨by omega, rfl⟩
  · intro st' hhalf hclaim
    unfold claimProbe at hclaim
    rw [hhalf] at hclaim
    by_cases hle : nowMs ≤ st.probeLeaseUntilMs
    · simp [hle] at hclaim
    · simp [hle] at hclaim
      subst hclaim
      exact ⟨by omega, rfl, rfl, rfl, rfl⟩
  · intro outcome hbad
    unfold completeClosed
    cases hm : st.mode with
    | openState => rfl
    | halfOpen => rfl
    | closed =>
        rcases hbad with hne | hepoch
        · exact absurd hm hne
        · simp [hepoch]
  · intro outcome hclosed hepoch
    unfold completeClosed
    rw [hclosed]
    simp only [hepoch, ne_eq, not_true_eq_false, ↓reduceIte]
    cases outcome with
    | success => exact ⟨_, rfl⟩
    | nonTripping => exact ⟨_, rfl⟩
    | failure k =>
        dsimp only
        cases hcl : classifyFailure k with
        | none => exact ⟨_, rfl⟩
        | some origin =>
            by_cases hcond : origin = TripOrigin.auth ∨ st.consecutiveFails + 1 ≥ p.failureThreshold
            · simp [hcond]
            · simp [hcond]
  · intro outcome st' hcomp
    unfold completeProbe at hcomp
    cases hm : st.mode with
    | closed => simp [hm] at hcomp
    | openState => simp [hm] at hcomp
    | halfOpen =>
        cases ho : st.probeOwner with
        | none => simp [hm, ho] at hcomp
        | some cur =>
            simp only [hm, ho] at hcomp
            by_cases h1 : owner = cur
            · by_cases h2 : epoch = st.probeEpoch
              · by_cases h3 : nowMs ≤ st.probeLeaseUntilMs
                · subst h1; exact ⟨rfl, rfl, h2, h3⟩
                · have hgt : nowMs > st.probeLeaseUntilMs := by omega
                  simp [h1, h2, hgt] at hcomp
              · simp [h1, h2] at hcomp
            · simp [h1] at hcomp
  · intro outcome st' hout hcomp
    unfold completeProbe at hcomp
    cases hm : st.mode with
    | closed => simp [hm] at hcomp
    | openState => simp [hm] at hcomp
    | halfOpen =>
        cases ho : st.probeOwner with
        | none => simp [hm, ho] at hcomp
        | some cur =>
            simp only [hm, ho] at hcomp
            by_cases h1 : owner = cur
            · by_cases h2 : epoch = st.probeEpoch
              · by_cases h3 : nowMs ≤ st.probeLeaseUntilMs
                · have hngt : ¬ (nowMs > st.probeLeaseUntilMs) := by omega
                  simp only [h1, h2, hngt, ne_eq, not_true_eq_false, decide_false,
                             Bool.or_self, Bool.false_eq_true, ↓reduceIte] at hcomp
                  rcases hout with rfl | rfl <;> simp at hcomp <;> subst hcomp <;>
                    exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
                · have hgt : nowMs > st.probeLeaseUntilMs := by omega
                  simp [h1, h2, hgt] at hcomp
              · simp [h1, h2] at hcomp
            · simp [h1] at hcomp
  · intro origin st' hcomp
    unfold completeProbe at hcomp
    cases hm : st.mode with
    | closed => simp [hm] at hcomp
    | openState => simp [hm] at hcomp
    | halfOpen =>
        cases ho : st.probeOwner with
        | none => simp [hm, ho] at hcomp
        | some cur =>
            simp only [hm, ho] at hcomp
            by_cases h1 : owner = cur
            · by_cases h2 : epoch = st.probeEpoch
              · by_cases h3 : nowMs ≤ st.probeLeaseUntilMs
                · have hngt : ¬ (nowMs > st.probeLeaseUntilMs) := by omega
                  simp only [h1, h2, hngt, ne_eq, not_true_eq_false, decide_false,
                             Bool.or_self, Bool.false_eq_true, ↓reduceIte,
                             Option.some.injEq] at hcomp
                  subst hcomp
                  exact ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩
                · have hgt : nowMs > st.probeLeaseUntilMs := by omega
                  simp [h1, h2, hgt] at hcomp
              · simp [h1, h2] at hcomp
            · simp [h1] at hcomp
  · intro st' hcomp
    unfold completeProbe at hcomp
    cases hm : st.mode with
    | closed => simp [hm] at hcomp
    | openState => simp [hm] at hcomp
    | halfOpen =>
        cases ho : st.probeOwner with
        | none => simp [hm, ho] at hcomp
        | some cur =>
            simp only [hm, ho] at hcomp
            by_cases h1 : owner = cur
            · by_cases h2 : epoch = st.probeEpoch
              · by_cases h3 : nowMs ≤ st.probeLeaseUntilMs
                · have hngt : ¬ (nowMs > st.probeLeaseUntilMs) := by omega
                  simp only [h1, h2, hngt, ne_eq, not_true_eq_false, decide_false,
                             Bool.or_self, Bool.false_eq_true, ↓reduceIte,
                             Option.some.injEq] at hcomp
                  subst hcomp
                  have hlt : nowMs < max st.openUntilMs (nowMs + p.cooldownMs) := by omega
                  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
                  · unfold allowRequest
                    simp only [decide_eq_false_iff_not]
                    omega
                  · simp [claimProbe, hlt]
                · have hgt : nowMs > st.probeLeaseUntilMs := by omega
                  simp [h1, h2, hgt] at hcomp
              · simp [h1, h2] at hcomp
            · simp [h1] at hcomp

  · intro hm he
    simp [completeClosed, hm, he, classifyFailure]
  · intro hm ht
    have hn : ¬ nowMs ≤ st.probeLeaseUntilMs := by omega
    simp only [claimProbe, hm, hn, ↓reduceIte, Option.some.injEq]
    exact ⟨_, rfl, rfl, rfl, rfl⟩
  · intro hm ho he ht outcome
    have hn : ¬ nowMs > st.probeLeaseUntilMs := by omega
    simp [completeProbe, hm, ho, he, hn]
    cases outcome <;> exact ⟨_, rfl⟩

end SkillIssueFormal.Breaker
