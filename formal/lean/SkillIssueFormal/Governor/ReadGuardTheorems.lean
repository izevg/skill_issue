import SkillIssueFormal.Governor.Model
import SkillIssueFormal.Session.TheoremsB

/-!
ReadGuard soundness, pinned artifact containment, Session THM_SM_09/10 composition,
shared MCP/CLI + native suppression witness, and deferred workspace touch-set invariants
coupled with real Session invalidation and fork transitions (THM_RG_01, THM_RG_02, THM_RG_03).
-/

namespace SkillIssueFormal.Governor

/-! ## Shared push suppression theorem (native ReadGuard and MCP/CLI Session) -/

private theorem delivered_suppresses_push (r : Session.Registry) (s : Session.SessionState)
    (b : Session.BindingState) (seq : Session.TurnSeq) (obs : Session.ScoreObs)
    (reask : Bool) (hdel : b.state = .delivered) :
    Session.canEmitRecommendation b seq reask = false ∧
    Session.currentObservation r s seq obs b = false := by
  refine ⟨by simp [Session.canEmitRecommendation, hdel],
    by simp [Session.currentObservation, hdel]⟩

def PresentAndSuppresses (r : Session.Registry) (target : Session.SessionRef)
    (key : Session.ScopedKey) : Prop :=
  ∃ s b, r.sessions target.key = some s ∧ s.identity = target ∧ s.bindings key = some b ∧
    Session.isPresentInContext r s b ∧
    ∀ seq obs reask, Session.canEmitRecommendation b seq reask = false ∧
      Session.currentObservation r s seq obs b = false

private theorem present_suppresses {r : Session.Registry} {target : Session.SessionRef}
    {key : Session.ScopedKey} (h : present r target key) : PresentAndSuppresses r target key := by
  obtain ⟨s, b, hs, hid, hb, hp⟩ := h
  exact ⟨s, b, hs, hid, hb, hp, fun seq obs reask => delivered_suppresses_push r s b seq obs reask hp.1⟩

/-! ## THM_RG_01: Disqualifying flags reject delivery without side effects -/

private theorem classifyRead_ne_full_of_disqualifying (obs : ReadObservation)
    (h : obs.flags.hasRange = true ∨ obs.flags.hasFilter = true ∨ obs.flags.hasPipe = true ∨
      obs.flags.hasRedirection = true ∨ obs.flags.truncated = true ∨
      obs.flags.transformed = true ∨ obs.flags.unverifiableSuccess = true) :
    classifyRead obs ≠ .fullCandidate := by
  unfold classifyRead ReadFlags.hasPartialOrFilter
  rcases h with hr | hf | hp | hred | htr | htf | hu
  · simp [hr]
    split <;> simp
  · simp [hf]
    split <;> simp
  · simp [hp]
    split <;> simp
  · simp [hred]
    split <;> simp
  · simp [htr]
    split <;> simp
  · simp [htf]
    split <;> simp
  · simp [hu]

/-- THM_RG_01: Any disqualifying read flag (or non-full classification) emits no
full-success delivery event, creates no new presence, and preserves existing delivery. -/
theorem THM_RG_01 (rt : ReadTrust) (r : Session.Registry)
    (obs : ReadObservation) (target : Session.SessionRef) (key : Session.ScopedKey)
    (h : obs.flags.hasRange = true ∨ obs.flags.hasFilter = true ∨ obs.flags.hasPipe = true ∨
      obs.flags.hasRedirection = true ∨ obs.flags.truncated = true ∨
      obs.flags.transformed = true ∨ obs.flags.unverifiableSuccess = true ∨
      classifyRead obs ≠ .fullCandidate) :
    let out := dispatchRead rt r obs
    out.registry = r ∧
    out.emittedFullSuccess = false ∧
    out.firedPending = false ∧
    out.firedUnsolicited = false ∧
    ¬ newPresent r out.registry target key ∧
    (present r target key → present out.registry target key) := by
  have hne : classifyRead obs ≠ .fullCandidate := by
    rcases h with hr | hrest
    · exact classifyRead_ne_full_of_disqualifying obs (.inl hr)
    · rcases hrest with hf | hrest
      · exact classifyRead_ne_full_of_disqualifying obs (.inr (.inl hf))
      · rcases hrest with hp | hrest
        · exact classifyRead_ne_full_of_disqualifying obs (.inr (.inr (.inl hp)))
        · rcases hrest with hred | hrest
          · exact classifyRead_ne_full_of_disqualifying obs (.inr (.inr (.inr (.inl hred))))
          · rcases hrest with htr | hrest
            · exact classifyRead_ne_full_of_disqualifying obs (.inr (.inr (.inr (.inr (.inl htr)))))
            · rcases hrest with htf | hrest
              · exact classifyRead_ne_full_of_disqualifying obs (.inr (.inr (.inr (.inr (.inr (.inl htf))))))
              · rcases hrest with hu | hcls
                · exact classifyRead_ne_full_of_disqualifying obs (.inr (.inr (.inr (.inr (.inr (.inr hu))))))
                · exact hcls
  have hbne : (classifyRead obs != .fullCandidate) = true := by
    cases hc : classifyRead obs with
    | fullCandidate => exact absurd hc hne
    | partialOrFiltered => rfl
    | unverifiable => rfl
  simp only [dispatchRead, hbne, ↓reduceIte, unchangedDispatch]
  refine ⟨trivial, trivial, trivial, trivial, ?_, id⟩
  intro ⟨hnot, hpres⟩
  exact hnot hpres

/-! ## THM_RG_02: Full containment, origin/channel/scope soundness, and THM_SM_09/10 -/

private theorem dispatch_changed_implies_guards (rt : ReadTrust)
    (r : Session.Registry) (obs : ReadObservation)
    (hdiff : (dispatchRead rt r obs).registry ≠ r) :
    classifyRead obs = .fullCandidate ∧
    ∃ rec payload,
      obs.receipt = some rec ∧
      buildDeliveryPayload rt r obs rec = some payload ∧
      let ev : Session.SourceEnvelope :=
        ⟨obs.source, Session.expectedScope payload, obs.stampMs, payload⟩
      (dispatchRead rt r obs).registry = (Session.step rt.session r ev).1 ∧
      Session.authorized rt.session ev = true := by
  by_cases hcls : (classifyRead obs != .fullCandidate) = true
  · simp [dispatchRead, hcls, unchangedDispatch] at hdiff
  · have hfull : classifyRead obs = .fullCandidate := by
      cases hc : classifyRead obs with
      | fullCandidate => rfl
      | partialOrFiltered => simp [hc] at hcls
      | unverifiable => simp [hc] at hcls
    cases hrec : obs.receipt with
    | none => simp [dispatchRead, hcls, hrec, unchangedDispatch] at hdiff
    | some rec =>
        cases hpay : buildDeliveryPayload rt r obs rec with
        | none => simp [dispatchRead, hcls, hrec, hpay, unchangedDispatch] at hdiff
        | some payload =>
            let ev : Session.SourceEnvelope :=
              ⟨obs.source, Session.expectedScope payload, obs.stampMs, payload⟩
            have hstepEq : (dispatchRead rt r obs).registry = (Session.step rt.session r ev).1 := by
              simp only [dispatchRead, hcls, Bool.false_eq_true, ↓reduceIte, hrec, hpay]
              split <;> try rfl
              split <;> rfl
            have hauth : Session.authorized rt.session ev = true := by
              cases ha : Session.authorized rt.session ev with
              | true => rfl
              | false =>
                  rw [hstepEq] at hdiff
                  simp [Session.step, ha] at hdiff
            exact ⟨hfull, rec, payload, rfl, hpay, hstepEq, hauth⟩

private theorem containment_facts (rt : ReadTrust) (r : Session.Registry) (rec : HostReceipt)
    (hcont : containmentMatchesArtifact rt r rec = true) :
    ∃ art,
      rt.artifactOf rec.session.scope rec.scopedKey = some art ∧
      ArtifactIdentityMatches rec art ∧
      artifactActive (r.catalog rec.session.scope) rec.scopedKey art = true ∧
      rec.containment.dir.rootId = art.rootId ∧
      rec.containment.dir.rootName = art.rootName ∧
      rec.containment.fileHandle = art.fileHandle ∧
      rec.rootId = art.rootId ∧
      rec.rootName = art.rootName ∧
      rec.fileHandle = art.fileHandle ∧
      rec.containment.bytesText.utf8ByteSize = rec.canonicalUtf8Bytes ∧
      rt.digestOf rec.containment.bytesText = rec.digest ∧
      (art.rootId, art.rootName) ∈ rec.containment.roots ∧
      Safety.RootedReachable rec.containment.fs rec.containment.proveRooted
        art.rootId art.fileHandle ∧
      rec.containment.blobStore art.fileHandle = some rec.containment.bytesText := by
  unfold containmentMatchesArtifact at hcont
  cases hart : rt.artifactOf rec.session.scope rec.scopedKey with
  | none => simp [hart] at hcont
  | some art =>
      simp only [hart, Bool.and_eq_true, decide_eq_true_eq] at hcont
      obtain ⟨⟨hactive, hid⟩, hBytes, hDig⟩ := hcont
      have ⟨⟨hrId, hrName, hfH⟩, ⟨hRecR, hRecRN, hRecF⟩, _, _, _, hSize, hDigest⟩ := hid
      have hpath := Safety.THM_PATH_01 rec.containment.roots rec.containment.fs
        rec.containment.proveRooted rec.containment.blobStore rec.containment.dir
        rec.containment.resRel rec.containment.fileHandle rec.containment.bytesText
        rec.containment.readOk
      refine ⟨art, rfl, hid, hactive, hrId, hrName, hfH, hRecR, hRecRN, hRecF,
        hBytes.trans hSize.symm, hDig.trans hDigest.symm, ?_, ?_, ?_⟩
      · simpa [hrId, hrName] using hpath.1
      · simpa [hrId, hfH] using hpath.2.2.1
      · simpa [hfH] using hpath.2.2.2.2.2.2

private theorem present_preserved_outside_target
    (r : Session.Registry) (w : Session.SessionWrite) (s : Session.SessionState)
    (recTarget : Session.SessionRef) (recKey : Session.ScopedKey)
    (b' : Session.BindingState)
    (hsid : s.identity = recTarget) (hsrow : r.sessions recTarget.key = some s)
    (otherTarget : Session.SessionRef) (otherKey : Session.ScopedKey)
    (hne : otherTarget ≠ recTarget ∨ otherKey ≠ recKey)
    (hw : w.key = recTarget.key) :
    let r' := Session.storeSession r w (Session.setBinding s recKey b')
    ¬ newPresent r r' otherTarget otherKey := by
  intro r' ⟨hnot, ⟨so, bo, hso, hoid, hbo, hpres⟩⟩
  apply hnot
  by_cases hkey : otherTarget.key = recTarget.key
  · have hrow : Session.setBinding s recKey b' = so := by
      simp [r', Session.storeSession, hw, hkey] at hso
      exact hso
    have htEq : otherTarget = recTarget := by
      rw [← hrow] at hoid
      exact hoid.symm.trans hsid
    have hkNe : otherKey ≠ recKey := by
      rcases hne with ht | hk
      · exact absurd htEq ht
      · exact hk
    have hbo' : s.bindings otherKey = some bo := by
      rw [← hrow] at hbo
      simpa [Session.setBinding, Session.updateFn_ne _ _ _ _ hkNe] using hbo
    refine ⟨s, bo, by simpa [hkey] using hsrow, htEq ▸ hsid, hbo', ?_⟩
    simpa [Session.isPresentInContext, ← hrow, Session.setBinding,
      Session.activeFpOf, Session.activeEntry, r', Session.storeSession, Session.record] using hpres
  · have hso' : r.sessions otherTarget.key = some so := by
      simpa [r', Session.storeSession, hw, Session.updateFn_ne _ _ _ _ hkey] using hso
    refine ⟨so, bo, hso', hoid, hbo, ?_⟩
    simpa [Session.isPresentInContext, Session.activeFpOf, Session.activeEntry,
      r', Session.storeSession, Session.record] using hpres

/-- THM_RG_02: New presence from `dispatchRead` implies:
1. full-read classification,
2. exact `Safety.PathWalk` (`THM_PATH_01`) artifact containment linking root, handle,
   canonical relative and display paths, catalog revision and fingerprint, byte length, and digest across `PathContainment`, `HostReceipt`,
   `ReadTrust.artifactOf`, and the active scoped `CatalogEntry`,
3. exact target/binding isolation (`target = rec.session ∧ key = rec.scopedKey`),
4. exactly one authorized `Session` branch via `Session.THM_SM_09` (pending native read
   strictly on `DeliveryChannel.nativeRead`) or `Session.THM_SM_10` (verified unsolicited
   native read with no pending slot and no retained pending tool conflict), and
5. explicit rejection of stale generation, wrong child/scope, wrong channel, and
   late/retained pending invocations masquerading as unsolicited reads. -/
theorem THM_RG_02 (rt : ReadTrust) (r : Session.Registry)
    (obs : ReadObservation) (target : Session.SessionRef) (key : Session.ScopedKey) :
    (newPresent r (dispatchRead rt r obs).registry target key →
      classifyRead obs = .fullCandidate ∧
      PresentAndSuppresses (dispatchRead rt r obs).registry target key ∧
      ∃ rec art,
        obs.receipt = some rec ∧
        target = rec.session ∧
        key = rec.scopedKey ∧
        rt.artifactOf rec.session.scope rec.scopedKey = some art ∧
        ArtifactIdentityMatches rec art ∧
        artifactActive (r.catalog rec.session.scope) rec.scopedKey art = true ∧
        rt.verifiedReceipt obs.source = some rec.toReceiptClaims ∧
        rec.containment.dir.rootId = art.rootId ∧
        rec.containment.dir.rootName = art.rootName ∧
        rec.containment.fileHandle = art.fileHandle ∧
        rec.containment.bytesText.utf8ByteSize = rec.canonicalUtf8Bytes ∧
        rt.digestOf rec.containment.bytesText = rec.digest ∧
        (art.rootId, art.rootName) ∈ rec.containment.roots ∧
        Safety.RootedReachable rec.containment.fs rec.containment.proveRooted
          art.rootId art.fileHandle ∧
        rec.containment.blobStore art.fileHandle = some rec.containment.bytesText ∧
        ((∃ (p : Session.PendingLoad) (s : Session.SessionState) (b : Session.BindingState)
            (q : Session.PendingLoad) (row : Session.CatalogEntry),
            obs.origin = .pendingNative p ∧
            p.tuple.channel = .nativeRead ∧
            rec.channel = .nativeRead ∧
            rec.toolId = p.tuple.toolId ∧
            r.pendingNativeOrigins p.tuple.nativeOriginKey = some ⟨p.tuple, none⟩ ∧
            Session.activeEntry r s b.key.skillId = some row ∧
            rec.canonicalUtf8Bytes = row.bytes ∧
            rec.digest = row.digest ∧
            b.pending = some q ∧
            q.tuple = p.tuple ∧
            b.gen = s.gen ∧
            (∃ s' b',
              (dispatchRead rt r obs).registry.sessions p.tuple.target.key = some s' ∧
              s'.bindings b.key = some b' ∧
              b'.pending = none ∧
              Session.isPresentInContext (dispatchRead rt r obs).registry s' b')) ∨
         (∃ (s : Session.SessionState) (b : Session.BindingState) (row : Session.CatalogEntry),
            obs.origin = .unsolicited ∧
            rec.channel = .nativeRead ∧
            rec.invocation = 0 ∧
            r.pendingNativeOrigins ⟨rec.session, rec.gen, rec.toolId⟩ = none ∧
            Session.activeEntry r s b.key.skillId = some row ∧
            rec.canonicalUtf8Bytes = row.bytes ∧
            rec.digest = row.digest ∧
            b.pending = none ∧
            b.gen = s.gen ∧
            Session.nativeReadOk r s b
              ⟨rec.session, rec.scopedKey, rec.fp, rec.gen, rec.toolId,
                rec.wholeFile, rec.untransformed, rec.digest, rec.canonicalUtf8Bytes, rec.receiptTsMs⟩
              rt.session.nowMs = true))) ∧
    -- Explicit rejection of wrong channel (including CLI/MCP for native pending reads)
    (∀ p rec, obs.origin = .pendingNative p → obs.receipt = some rec →
      (p.tuple.channel ≠ .nativeRead ∨ rec.channel ≠ .nativeRead) →
      (dispatchRead rt r obs).registry = r ∧ ¬ newPresent r (dispatchRead rt r obs).registry target key) ∧
    -- Explicit rejection of retained/late pending tool masquerading as unsolicited native read
    (∀ rec, obs.origin = .unsolicited → obs.receipt = some rec →
      (rec.channel ≠ .nativeRead ∨ rec.invocation ≠ 0 ∨
        r.pendingNativeOrigins ⟨rec.session, rec.gen, rec.toolId⟩ ≠ none) →
      (dispatchRead rt r obs).registry = r ∧ ¬ newPresent r (dispatchRead rt r obs).registry target key) ∧
    -- Explicit rejection of stale generation or wrong child/scope on pending terminal receipt
    (∀ p rec s b, obs.origin = .pendingNative p → obs.receipt = some rec →
      r.sessions p.tuple.target.key = some s → s.bindings p.tuple.scopedKey = some b →
      (p.tuple.target ≠ s.identity ∨ p.tuple.gen ≠ s.gen) →
      (dispatchRead rt r obs).registry = r ∧ ¬ newPresent r (dispatchRead rt r obs).registry target key) ∧
    -- Explicit rejection of stale generation or wrong child/scope on unsolicited native read
    (∀ rec s b, obs.origin = .unsolicited → obs.receipt = some rec →
      r.sessions rec.session.key = some s → s.bindings rec.scopedKey = some b →
      (rec.session ≠ s.identity ∨ rec.gen ≠ s.gen) →
      (dispatchRead rt r obs).registry = r ∧ ¬ newPresent r (dispatchRead rt r obs).registry target key) := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro hnew
    have hdiff : (dispatchRead rt r obs).registry ≠ r := by
      intro heq; exact hnew.1 (heq ▸ hnew.2)
    obtain ⟨hfull, rec, payload, hrec, hpay, hstepEq, hauth⟩ :=
      dispatch_changed_implies_guards rt r obs hdiff
    cases horig : obs.origin with
    | pendingNative p =>
        simp only [buildDeliveryPayload, horig] at hpay
        cases hmatch : receiptMatchesPending rt r obs.source p rec with
        | false => simp [hmatch] at hpay
        | true =>
            simp only [hmatch, ↓reduceIte, Option.some.injEq] at hpay
            subst hpay
            unfold receiptMatchesPending at hmatch
            simp only [Bool.and_eq_true, decide_eq_true_eq] at hmatch
            rcases hmatch with ⟨⟨⟨⟨⟨⟨hpCh, hrCh, hInv, hSess, hKey, hGen, hFp, hDig, hBytes, hTool, hOrigin, hAuthentic⟩,
              _⟩, _⟩, _⟩, _⟩, hcont⟩
            obtain ⟨art, hart, hIdentity, hActive, hcR, hcRN, hcF, _, _, _, hcB, hcD, hmem, hreach, hblob⟩ :=
              containment_facts rt r rec hcont
            let rep : Session.TerminalReport :=
              ⟨p.tuple, .fullSuccess ⟨p.tuple, rec.wholeFile, rec.untransformed, rec.receiptTsMs⟩⟩
            let ev : Session.SourceEnvelope :=
              ⟨obs.source, Session.expectedScope (.loadTerminal rep), obs.stampMs, .loadTerminal rep⟩
            have hfin : (Session.finishLoad r
                ⟨p.tuple.target.key, .loadTerminal p.tuple.gen p.tuple.invocation rep.outcome.kind,
                  obs.stampMs, rt.session.nowMs⟩ rep).1 ≠ r := by
              rw [hstepEq] at hdiff
              simpa [Session.step, hauth, ev, rep] using hdiff
            dsimp only [Session.finishLoad, Session.withAdmittedSession] at hfin
            split at hfin
            · exact absurd rfl hfin
            · rename_i s hadm
              split at hfin
              · exact absurd rfl hfin
              · rename_i b hb
                split at hfin
                · exact absurd rfl hfin
                · rename_i hnt
                  have ht : Session.terminalOk r s b rep rt.session.nowMs = true := by
                    cases htk : Session.terminalOk r s b rep rt.session.nowMs <;> simp_all
                  have hsRow : r.sessions p.tuple.target.key = some s := by
                    unfold Session.admittedSession Session.liveSession at hadm
                    simp only [Option.filter_eq_some_iff] at hadm
                    exact hadm.1.1
                  have hsId : s.identity = p.tuple.target := by
                    unfold Session.admittedSession Session.liveSession at hadm
                    simp only [Option.filter_eq_some_iff, Bool.and_eq_true, decide_eq_true_eq] at hadm
                    exact hadm.1.2.1.1
                  -- Apply Session.THM_SM_09 directly for the pending terminal success branch.
                  have hsm09 := (Session.THM_SM_09 rt.session r ev rep
                    ⟨p.tuple, rec.wholeFile, rec.untransformed, rec.receiptTsMs⟩ s b
                    rfl rfl hsRow hb).1 hauth hadm ht
                  obtain ⟨s', b', _, hs', hb', hpendNone, hpres'⟩ := hsm09
                  have hnoOutside : ¬ (target ≠ rec.session ∨ key ≠ rec.scopedKey) := by
                    intro hor
                    have hstepDef :
                        (dispatchRead rt r obs).registry =
                        Session.storeSession
                          (Session.setPendingNativeOrigin r p.tuple (some rep.outcome.kind))
                          ⟨p.tuple.target.key,
                            .loadTerminal p.tuple.gen p.tuple.invocation rep.outcome.kind,
                            obs.stampMs, rt.session.nowMs⟩
                          (Session.setBinding s p.tuple.scopedKey (Session.applyTerminalOutcome b rep)) := by
                      rw [hstepEq]
                      unfold Session.step
                      rw [ite_eq_right (by simp [hauth])]
                      dsimp only [ev, Session.finishLoad, Session.withAdmittedSession]
                      have hadm' :
                          Session.admittedSession r p.tuple.target p.tuple.gen obs.stampMs
                            (.loadTerminal p.tuple.gen p.tuple.invocation
                              (Session.TerminalOutcome.fullSuccess
                                ⟨p.tuple, rec.wholeFile, rec.untransformed, rec.receiptTsMs⟩).kind) =
                            some s := hadm
                      rw [hadm']; dsimp only
                      rw [hb]; dsimp only
                      have ht' :
                          Session.terminalOk r s b
                            ⟨p.tuple, .fullSuccess ⟨p.tuple, rec.wholeFile, rec.untransformed, rec.receiptTsMs⟩⟩
                            rt.session.nowMs = true := ht
                      rw [ite_eq_right (by simp [ht'])]
                    rw [hstepDef] at hnew
                    have hor' : target ≠ p.tuple.target ∨ key ≠ p.tuple.scopedKey := by
                      simpa [hSess, hKey] using hor
                    exact present_preserved_outside_target r _ s p.tuple.target p.tuple.scopedKey
                      (Session.applyTerminalOutcome b rep) hsId hsRow target key hor' rfl hnew
                  have hTargetEq : target = rec.session :=
                    Classical.byContradiction fun hne => hnoOutside (.inl hne)
                  have hKeyEq : key = rec.scopedKey :=
                    Classical.byContradiction fun hne => hnoOutside (.inr hne)
                  cases hp : b.pending with
                  | none =>
                      cases he : Session.activeEntry r s b.key.skillId <;>
                        simp [Session.terminalOk, hp, he] at ht
                  | some q =>
                      cases he : Session.activeEntry r s b.key.skillId with
                      | none => simp [Session.terminalOk, hp, he] at ht
                      | some row =>
                          have ht' := ht
                          simp [Session.terminalOk, hp, he, Session.validTerminalEvidence] at ht'
                          have hqt : q.tuple = p.tuple := ht'.2.1.symm
                          have hgen : b.gen = s.gen := ht'.1.1.2.2.2.2.1
                          have hRowD : rec.digest = row.digest := by
                            simpa [rep, hDig] using ht'.1.1.2.2.2.2.2.2.2.2.1
                          have hRowB : rec.canonicalUtf8Bytes = row.bytes := by
                            simpa [rep, hBytes] using ht'.1.1.2.2.2.2.2.2.2.2.2
                          have hstepEq' : (dispatchRead rt r obs).registry = (Session.step rt.session r ev).1 := hstepEq
                          refine ⟨hfull, present_suppresses hnew.2, rec, art, hrec, hTargetEq, hKeyEq, hart, hIdentity, hActive, hAuthentic, hcR, hcRN, hcF,
                            hcB, hcD, hmem, hreach, hblob, .inl ⟨p, s, b, q, row, rfl, hpCh, hrCh,
                              hTool, hOrigin, he, hRowB, hRowD, hp, hqt, hgen, s', b', ?_, hb', hpendNone, ?_⟩⟩
                          · simpa [hstepEq'] using hs'
                          · simpa [hstepEq'] using hpres'
    | unsolicited =>
        simp only [buildDeliveryPayload, horig] at hpay
        cases hmatch : receiptMatchesUnsolicited rt r obs.source rec with
        | false => simp [hmatch] at hpay
        | true =>
            simp only [hmatch, ↓reduceIte, Option.some.injEq] at hpay
            subst hpay
            unfold receiptMatchesUnsolicited at hmatch
            simp only [Bool.and_eq_true, decide_eq_true_eq] at hmatch
            rcases hmatch with ⟨⟨⟨⟨⟨⟨hInv, hrCh, hRet, hAuthentic⟩, _⟩, _⟩, _⟩, _⟩, hcont⟩
            obtain ⟨art, hart, hIdentity, hActive, hcR, hcRN, hcF, _, _, _, hcB, hcD, hmem, hreach, hblob⟩ :=
              containment_facts rt r rec hcont
            let rep : Session.NativeReadReport :=
              ⟨rec.session, rec.scopedKey, rec.fp, rec.gen, rec.toolId,
                rec.wholeFile, rec.untransformed, rec.digest, rec.canonicalUtf8Bytes, rec.receiptTsMs⟩
            let ev : Session.SourceEnvelope :=
              ⟨obs.source, Session.expectedScope (.nativeReadObserved rep), obs.stampMs, .nativeReadObserved rep⟩
            have hobs : (Session.observeNativeRead r
                ⟨rep.target.key, .nativeRead rep.gen rep.toolUseId,
                  obs.stampMs, rt.session.nowMs⟩ rep).1 ≠ r := by
              rw [hstepEq] at hdiff
              simpa [Session.step, hauth, ev, rep] using hdiff
            dsimp only [Session.observeNativeRead, Session.withAdmittedSession] at hobs
            split at hobs
            · exact absurd rfl hobs
            · rename_i s hadm
              split at hobs
              · exact absurd rfl hobs
              · rename_i b hb
                split at hobs
                · exact absurd rfl hobs
                · rename_i hnn
                  have hn : Session.nativeReadOk r s b rep rt.session.nowMs = true := by
                    cases hnk : Session.nativeReadOk r s b rep rt.session.nowMs <;> simp_all
                  have hsRow : r.sessions rec.session.key = some s := by
                    unfold Session.admittedSession Session.liveSession at hadm
                    simp only [Option.filter_eq_some_iff] at hadm
                    exact hadm.1.1
                  have hsId : s.identity = rec.session := by
                    unfold Session.admittedSession Session.liveSession at hadm
                    simp only [Option.filter_eq_some_iff, Bool.and_eq_true, decide_eq_true_eq] at hadm
                    exact hadm.1.2.1.1
                  have hnoOutside : ¬ (target ≠ rec.session ∨ key ≠ rec.scopedKey) := by
                    intro hor
                    by_cases hdel : b.state = .delivered
                    · have hstepDef :
                          (dispatchRead rt r obs).registry =
                          Session.storeSession r
                            ⟨rec.session.key, .nativeRead rec.gen rec.toolId,
                              obs.stampMs, rt.session.nowMs⟩ s := by
                        rw [hstepEq]
                        unfold Session.step
                        rw [ite_eq_right (by simp [hauth])]
                        dsimp only [ev, Session.observeNativeRead, Session.withAdmittedSession]
                        rw [hadm]; dsimp only
                        rw [hb]; dsimp only
                        have hn' :
                            Session.nativeReadOk r s b
                              ⟨rec.session, rec.scopedKey, rec.fp, rec.gen, rec.toolId,
                                rec.wholeFile, rec.untransformed, rec.digest, rec.canonicalUtf8Bytes, rec.receiptTsMs⟩
                              rt.session.nowMs = true := hn
                        rw [ite_eq_right (by simp [hn'])]
                        rw [ite_eq_left hdel]
                      rw [hstepDef] at hnew
                      rcases hnew with ⟨hnot, ⟨so, bo, hso, hoid, hbo, hpres⟩⟩
                      apply hnot
                      by_cases hkey : target.key = rec.session.key
                      · have hrow : s = so := by
                          simpa [Session.storeSession, hkey] using hso
                        refine ⟨s, bo, by simpa [hkey] using hsRow,
                          hrow ▸ hoid, hrow ▸ hbo, ?_⟩
                        simpa [hrow, Session.isPresentInContext, Session.activeFpOf,
                          Session.activeEntry, Session.storeSession, Session.record] using hpres
                      · refine ⟨so, bo, by simpa [Session.storeSession,
                            Session.updateFn_ne _ _ _ _ hkey] using hso, hoid, hbo, ?_⟩
                        simpa [Session.isPresentInContext, Session.activeFpOf,
                          Session.activeEntry, Session.storeSession, Session.record] using hpres
                    · have hstepDef :
                          (dispatchRead rt r obs).registry =
                          Session.storeSession r
                            ⟨rec.session.key, .nativeRead rec.gen rec.toolId,
                              obs.stampMs, rt.session.nowMs⟩
                            (Session.setBinding s rec.scopedKey
                              { b with
                                state := .delivered
                                evidence := some ⟨.nativeRead, rec.receiptTsMs, rec.digest, rec.canonicalUtf8Bytes⟩ }) := by
                        rw [hstepEq]
                        unfold Session.step
                        rw [ite_eq_right (by simp [hauth])]
                        dsimp only [ev, Session.observeNativeRead, Session.withAdmittedSession]
                        rw [hadm]; dsimp only
                        rw [hb]; dsimp only
                        have hn' :
                            Session.nativeReadOk r s b
                              ⟨rec.session, rec.scopedKey, rec.fp, rec.gen, rec.toolId,
                                rec.wholeFile, rec.untransformed, rec.digest, rec.canonicalUtf8Bytes, rec.receiptTsMs⟩
                              rt.session.nowMs = true := hn
                        rw [ite_eq_right (by simp [hn'])]
                        rw [ite_eq_right hdel]
                      rw [hstepDef] at hnew
                      exact present_preserved_outside_target r _ s rec.session rec.scopedKey _
                        hsId hsRow target key hor rfl hnew
                  have hTargetEq : target = rec.session :=
                    Classical.byContradiction fun hne => hnoOutside (.inl hne)
                  have hKeyEq : key = rec.scopedKey :=
                    Classical.byContradiction fun hne => hnoOutside (.inr hne)
                  cases he : Session.activeEntry r s b.key.skillId with
                  | none => simp [Session.nativeReadOk, he] at hn
                  | some row =>
                      have hn' := hn
                      simp [Session.nativeReadOk, he] at hn'
                      have hpend : b.pending = none := hn'.1.1.1.2
                      have hgen : b.gen = s.gen := hn'.1.1.1.1.2.2.2.2.2.2.1
                      have hRowD : rec.digest = row.digest := hn'.1.1.1.1.2.2.2.2.2.2.2.1
                      have hRowB : rec.canonicalUtf8Bytes = row.bytes := hn'.1.1.1.1.2.2.2.2.2.2.2.2.1
                      refine ⟨hfull, present_suppresses hnew.2, rec, art, hrec, hTargetEq, hKeyEq, hart, hIdentity, hActive, hAuthentic, hcR, hcRN, hcF,
                        hcB, hcD, hmem, hreach, hblob, .inr ⟨s, b, row, rfl, hrCh, hInv, hRet,
                          he, hRowB, hRowD, hpend, hgen, hn⟩⟩
  · intro p rec horig hrec hbad
    have hmatch : receiptMatchesPending rt r obs.source p rec = false := by
      unfold receiptMatchesPending
      rcases hbad with hpc | hrc
      · simp [hpc]
      · simp [hrc]
    have hEq : (dispatchRead rt r obs).registry = r := by
      unfold dispatchRead
      split
      · rfl
      · simp [hrec, buildDeliveryPayload, horig, hmatch, unchangedDispatch]
    exact ⟨hEq, fun ⟨hnot, hpres⟩ => hnot (hEq ▸ hpres)⟩
  · intro rec horig hrec hbad
    have hmatch : receiptMatchesUnsolicited rt r obs.source rec = false := by
      unfold receiptMatchesUnsolicited
      rcases hbad with hch | hinv | hret
      · simp [hch]
      · simp [hinv]
      · simp [hret]
    have hEq : (dispatchRead rt r obs).registry = r := by
      unfold dispatchRead
      split
      · rfl
      · simp [hrec, buildDeliveryPayload, horig, hmatch, unchangedDispatch]
    exact ⟨hEq, fun ⟨hnot, hpres⟩ => hnot (hEq ▸ hpres)⟩
  · intro p rec s b horig hrec hsRow hb hbad
    have hEq : (dispatchRead rt r obs).registry = r := by
      unfold dispatchRead
      split
      · rfl
      · simp only [hrec]
        cases hpay : buildDeliveryPayload rt r obs rec with
        | none => rfl
        | some payload =>
            simp only [buildDeliveryPayload, horig] at hpay
            cases hmatch : receiptMatchesPending rt r obs.source p rec with
            | false => simp [hmatch] at hpay
            | true =>
                simp only [hmatch, ↓reduceIte, Option.some.injEq] at hpay
                subst hpay
                let rep : Session.TerminalReport :=
                  ⟨p.tuple, .fullSuccess ⟨p.tuple, rec.wholeFile, rec.untransformed, rec.receiptTsMs⟩⟩
                let ev : Session.SourceEnvelope :=
                  ⟨obs.source, Session.expectedScope (.loadTerminal rep), obs.stampMs, .loadTerminal rep⟩
                have htok : Session.terminalOk r s b rep rt.session.nowMs = false := by
                  cases hp : b.pending <;> cases he : Session.activeEntry r s b.key.skillId <;>
                    simp [Session.terminalOk, hp, he]
                  rcases hbad with hwid | hgen
                  · simp [rep, hwid]
                  · simp [rep, hgen]
                -- Apply Session.THM_SM_10 directly.
                have hrej := (Session.THM_SM_10 rt.session r ev s b).1 rep rfl hsRow hb htok
                simp [ev, rep] at hrej
                simp [hrej]
    exact ⟨hEq, fun ⟨hnot, hpres⟩ => hnot (hEq ▸ hpres)⟩
  · intro rec s b horig hrec hsRow hb hbad
    have hEq : (dispatchRead rt r obs).registry = r := by
      unfold dispatchRead
      split
      · rfl
      · simp only [hrec]
        cases hpay : buildDeliveryPayload rt r obs rec with
        | none => rfl
        | some payload =>
            simp only [buildDeliveryPayload, horig] at hpay
            cases hmatch : receiptMatchesUnsolicited rt r obs.source rec with
            | false => simp [hmatch] at hpay
            | true =>
                simp only [hmatch, ↓reduceIte, Option.some.injEq] at hpay
                subst hpay
                let rep : Session.NativeReadReport :=
                  ⟨rec.session, rec.scopedKey, rec.fp, rec.gen, rec.toolId,
                    rec.wholeFile, rec.untransformed, rec.digest, rec.canonicalUtf8Bytes, rec.receiptTsMs⟩
                let ev : Session.SourceEnvelope :=
                  ⟨obs.source, Session.expectedScope (.nativeReadObserved rep), obs.stampMs, .nativeReadObserved rep⟩
                have hnok : Session.nativeReadOk r s b rep rt.session.nowMs = false := by
                  cases he : Session.activeEntry r s b.key.skillId <;>
                    simp [Session.nativeReadOk, he]
                  rcases hbad with hwid | hgen
                  · simp [rep, hwid]
                  · simp [rep, hgen]
                -- Apply Session.THM_SM_10 directly.
                have hrej := (Session.THM_SM_10 rt.session r ev s b).2.2.2.1 rep rfl hsRow hb hnok
                simp [ev, rep] at hrej
                simp [hrej]
    exact ⟨hEq, fun ⟨hnot, hpres⟩ => hnot (hEq ▸ hpres)⟩

private theorem stage_keeps_origin (r : Session.Registry) (w : Session.SessionWrite)
    (pending : Session.PendingLoad) (key : Session.NativeOriginKey) (old : Session.PendingNativeOrigin)
    (hrow : r.pendingNativeOrigins key = some old) :
    (Session.stageLoad r w pending).1.pendingNativeOrigins key = some old := by
  dsimp only [Session.stageLoad, Session.withAdmittedSession]
  split
  · exact hrow
  · rename_i s hs
    split
    · exact hrow
    · rename_i b hb
      split
      · exact hrow
      · rename_i hguard
        have hok : Session.loadRequestOk r s b pending w.nowMs = true := by simpa using hguard
        have hne : pending.tuple.channel = .nativeRead → key ≠ pending.tuple.nativeOriginKey := by
          intro hch he
          subst key
          unfold Session.loadRequestOk at hok
          simp only [Bool.and_eq_true, decide_eq_true_eq] at hok
          obtain ⟨_, _, _, _, _, _, _, hfresh⟩ := hok.1
          rw [hrow] at hfresh
          cases hfresh hch
        by_cases hch : pending.tuple.channel = .nativeRead
        · simp [Session.storeSession, Session.record, Session.setPendingNativeOrigin, hch,
            Session.updateFn_ne _ _ _ _ (hne hch), hrow]
        · simpa [Session.storeSession, Session.record, Session.setPendingNativeOrigin, hch] using hrow

private theorem finish_keeps_origin_tuple (r : Session.Registry) (w : Session.SessionWrite)
    (rep : Session.TerminalReport) (key : Session.NativeOriginKey) (old : Session.PendingNativeOrigin)
    (hrow : r.pendingNativeOrigins key = some old) :
    ((Session.finishLoad r w rep).1.pendingNativeOrigins key).map (·.tuple) = some old.tuple := by
  dsimp only [Session.finishLoad, Session.withAdmittedSession]
  split
  · simp [hrow]
  · rename_i s hs
    split
    · simp [hrow]
    · rename_i b hb
      split
      · simp [hrow]
      · rename_i hguard
        by_cases hch : rep.tuple.channel = .nativeRead
        · by_cases he : key = rep.tuple.nativeOriginKey
          · subst key
            have hok : Session.terminalOk r s b rep w.nowMs = true := by simpa using hguard
            have hstaged : r.pendingNativeOrigins rep.tuple.nativeOriginKey = some ⟨rep.tuple, none⟩ := by
              cases hp : b.pending <;> cases hr : Session.activeEntry r s b.key.skillId <;>
                simp [Session.terminalOk, hp, hr, hch] at hok
              exact hok.1.1.1.2
            obtain rfl := Option.some.inj (hrow.symm.trans hstaged)
            simp [Session.storeSession, Session.record, Session.setPendingNativeOrigin, hch]
          · simp [Session.storeSession, Session.record, Session.setPendingNativeOrigin, hch,
              Session.updateFn_ne _ _ _ _ he, hrow]
        · simp [Session.storeSession, Session.record, Session.setPendingNativeOrigin, hch, hrow]

private theorem step_keeps_origin_tuple (trusted : Session.TrustedInputs) (r : Session.Registry)
    (ev : Session.SourceEnvelope) (key : Session.NativeOriginKey) (old : Session.PendingNativeOrigin)
    (hrow : r.pendingNativeOrigins key = some old) :
    ((Session.step trusted r ev).1.pendingNativeOrigins key).map (·.tuple) = some old.tuple := by
  have same : (r.pendingNativeOrigins key).map (·.tuple) = some old.tuple := by simp [hrow]
  dsimp only [Session.step]
  split
  · exact same
  split
  · split <;> exact same
  · dsimp only [Session.withAdmittedSession]
    split
    · exact same
    · split <;> exact same
  · dsimp only [Session.withAdmittedSession]
    split
    · exact same
    · split <;> exact same
  · dsimp only [Session.withAdmittedSession]
    split <;> exact same
  · split <;> exact same
  · dsimp only [Session.reserveTurn]
    split
    · exact same
    · split
      · exact same
      · split <;> exact same
  · dsimp only [Session.completeTurn, Session.withAdmittedSession]
    split
    · exact same
    · split
      · exact same
      · split <;> exact same
  · rw [stage_keeps_origin _ _ _ _ _ hrow]; rfl
  · exact finish_keeps_origin_tuple _ _ _ _ _ hrow
  · dsimp only [Session.observeNativeRead, Session.withAdmittedSession]
    split
    · exact same
    · split
      · exact same
      · split
        · exact same
        · split <;> exact same
  · dsimp only [Session.withAdmittedSession]
    split <;> exact same
  · dsimp only [Session.withAdmittedSession]
    split
    · exact same
    · split <;> exact same
  · exact same

/-- Retaining an origin protects its immutable tuple through every Session transition
and bars unsolicited classification after any continuation, including terminal events. -/
theorem read_guard_retains_pending_origin (r : Session.Registry)
    (key : Session.NativeOriginKey) (old : Session.PendingNativeOrigin)
    (hrow : r.pendingNativeOrigins key = some old)
    (events : List (Session.TrustedInputs × Session.SourceEnvelope)) :
    let next := events.foldl (fun acc (trust, event) => (Session.step trust acc event).1) r
    (next.pendingNativeOrigins key).map (·.tuple) = some old.tuple ∧
    ∀ rt obs rec, obs.origin = .unsolicited → obs.receipt = some rec →
      (⟨rec.session, rec.gen, rec.toolId⟩ : Session.NativeOriginKey) = key →
      (dispatchRead rt next obs).registry = next := by
  let next := events.foldl (fun acc (trust, event) => (Session.step trust acc event).1) r
  have hkeep : (next.pendingNativeOrigins key).map (·.tuple) = some old.tuple := by
    dsimp only [next]
    induction events generalizing r old with
    | nil => simp [hrow]
    | cons head tail ih =>
        obtain ⟨trusted, ev⟩ := head
        have ht := step_keeps_origin_tuple trusted r ev key old hrow
        obtain ⟨next, hn, htuple⟩ := Option.map_eq_some_iff.mp ht
        simpa [htuple] using ih _ next hn
  refine ⟨hkeep, fun rt obs rec ho hr hk => ?_⟩
  have hret : next.pendingNativeOrigins ⟨rec.session, rec.gen, rec.toolId⟩ ≠ none := by
    rw [hk]
    intro h
    rw [h] at hkeep
    cases hkeep
  exact ((THM_RG_02 rt next obs rec.session rec.scopedKey).2.2.1 rec ho hr
    (.inr (.inr hret))).1

-- Session terminal delivery and ReadGuard share the delivered-binding suppression rule.
theorem terminal_delivery_suppression (trusted : Session.TrustedInputs) (r : Session.Registry)
    (ev : Session.SourceEnvelope) (rep : Session.TerminalReport) (rec : Session.HostVisibleReceipt)
    (s : Session.SessionState) (b : Session.BindingState)
    (he : ev.payload = .loadTerminal rep) (ho : rep.outcome = .fullSuccess rec)
    (hs : r.sessions rep.tuple.target.key = some s) (hb : s.bindings rep.tuple.scopedKey = some b)
    (ha : Session.authorized trusted ev = true)
    (hadm : Session.admittedSession r rep.tuple.target rep.tuple.gen ev.stampMs
      (.loadTerminal rep.tuple.gen rep.tuple.invocation rep.outcome.kind) = some s)
    (ht : Session.terminalOk r s b rep trusted.nowMs = true) :
    PresentAndSuppresses (Session.step trusted r ev).1 rep.tuple.target rep.tuple.scopedKey := by
  obtain ⟨s', b', _, hs', hb', _, hp⟩ :=
    (Session.THM_SM_09 trusted r ev rep rec s b he ho hs hb).1 ha hadm ht
  have hid : s.identity = rep.tuple.target := by
    have h := hadm
    simp only [Session.admittedSession, Session.liveSession, Option.filter_eq_some_iff,
      Bool.and_eq_true, decide_eq_true_eq] at h
    exact h.1.2.1.1
  have heq : rep.tuple.scopedKey = b.key := by
    cases hpend : b.pending <;> cases hrow : Session.activeEntry r s b.key.skillId <;>
      simp [Session.terminalOk, hpend, hrow] at ht
    exact ht.1.1.2.2.1
  have hid' : s'.identity = rep.tuple.target := by
    simp [Session.step, he, ha, Session.finishLoad, Session.withAdmittedSession, hadm, hb, ht,
      Session.storeSession] at hs'
    rw [← hs']
    exact hid
  exact present_suppresses ⟨s', b', hs', hid', heq ▸ hb', hp⟩

/-! ## Concrete delivery and rejection witnesses -/

private def witnessRootId : Safety.ObjId := ⟨1, 10⟩
private def witnessDirId : Safety.ObjId := ⟨1, 20⟩
private def witnessFileId : Safety.ObjId := ⟨1, 30⟩
private def witnessRoots : Safety.RegisteredRoots := [(witnessRootId, "skills")]

private def witnessFs (id : Safety.ObjId) (seg : String) : Safety.StepResponse :=
  if id = witnessRootId ∧ seg = "demo" then .dir witnessDirId
  else if id = witnessDirId ∧ (seg = "SKILL.md" ∨ seg = "README.md") then .file witnessFileId
  else .missing

private def witnessProveRooted (id : Safety.ObjId) : Bool :=
  decide (id = witnessRootId ∨ id = witnessDirId ∨ id = witnessFileId)

private def witnessBlobStore (id : Safety.ObjId) : Option String :=
  if id = witnessFileId then some "skill body" else none

private theorem witnessWalk (root : Safety.ObjId) (rootName file : String) (wantDir : Bool)
    (handle : Safety.ObjId) (hvalid : Safety.isValidCompName file = true)
    (hstep : witnessFs root file = if wantDir then .dir handle else .file handle)
    (hrooted : witnessProveRooted handle = true) :
    Safety.walkRooted witnessFs witnessProveRooted root rootName [.name file] wantDir =
      .ok handle [rootName, file] := by
  cases wantDir <;>
    simp [Safety.walkRooted, Safety.walkRootedTrace, show Safety.maxSteps = 255 + 1 from rfl,
      Safety.walkFuelTrace, hvalid, hstep, hrooted] <;> rfl

private def witnessVerifiedDir :
    Safety.VerifiedSkillDir witnessRoots witnessFs witnessProveRooted := by
  refine ⟨witnessRootId, "skills", [.name "demo"], witnessDirId, ["skills", "demo"], ?_⟩
  have hroot : (witnessRoots.any (fun p => decide (p = (witnessRootId, "skills"))) &&
      witnessProveRooted witnessRootId) = true := by decide
  simp only [Safety.discoverSkillDir, hroot, ↓reduceIte]
  exact witnessWalk _ _ _ _ _ (by simp [Safety.isValidCompName]) rfl (by decide)

private theorem witnessFileWalk (file : String) (hfile : file = "SKILL.md" ∨ file = "README.md") :
    Safety.walkRooted witnessFs witnessProveRooted witnessDirId "skill" [.name file] false =
      .ok witnessFileId ["skill", file] := by
  apply witnessWalk
  · rcases hfile with rfl | rfl <;> simp [Safety.isValidCompName]
  · rcases hfile with rfl | rfl <;> rfl
  · decide

private def witnessContainment (file : String)
    (resolved : Safety.walkRooted witnessFs witnessProveRooted witnessDirId "skill"
      [.name file] false = .ok witnessFileId ["skill", file]) : PathContainment :=
  { roots := witnessRoots
    fs := witnessFs
    proveRooted := witnessProveRooted
    blobStore := witnessBlobStore
    dir := witnessVerifiedDir
    resRel := [.name file]
    fileHandle := witnessFileId
    resourceDisplay := [file]
    resolved := resolved
    bytesText := "skill body"
    readOk := by
      change (match Safety.walkRooted witnessFs witnessProveRooted witnessDirId "skill"
          [.name file] false with
        | .ok fh _ => (witnessBlobStore fh).map (fun bytes => (fh, bytes))
        | _ => none) = some (witnessFileId, "skill body")
      rw [resolved]
      rfl }

private def witnessTarget : Session.SessionRef :=
  ⟨⟨"host", .root "sess-rg"⟩, ⟨"proj", "wt"⟩⟩

private def witnessKey : Session.ScopedKey := ⟨"root", "demo"⟩

private def witnessArtifact : TrustedArtifact :=
  ⟨witnessRootId, "skills", witnessFileId, [.name "demo", .name "SKILL.md"],
    ["skills", "demo", "SKILL.md"], 1, 7, 10, 99⟩

private def witnessBinding : Session.BindingState :=
  { Session.discoveredBinding witnessKey witnessArtifact.fp 1 with state := .eligible }

private def witnessSession : Session.SessionState :=
  Session.setBinding (Session.initSession witnessTarget .root) witnessKey witnessBinding

private def witnessRegistry : Session.Registry :=
  let row : Session.CatalogEntry :=
    ⟨witnessKey, witnessArtifact.fp, witnessArtifact.digest, witnessArtifact.canonicalUtf8Bytes,
      true, "Demo", false, [], []⟩
  { sessions := Session.updateFn (fun _ => none) witnessTarget.key (some witnessSession)
    catalog := Session.updateFn (fun _ => {}) witnessTarget.scope ⟨1, [("demo", row)]⟩ }

private def witnessTuple (channel : Session.DeliveryChannel) : Session.LoadTuple :=
  ⟨witnessTarget, witnessKey, channel, 11, 7, 1, 99, 10, "tool-read-1"⟩

private def witnessPending (channel : Session.DeliveryChannel) : Session.PendingLoad :=
  ⟨witnessTuple channel, 10, true⟩

private def witnessEnvelope (id : String) (stamp : Int) (payload : Session.Payload) :
    Session.SourceEnvelope :=
  ⟨⟨Session.expectedAuthority payload, "host-issuer", id⟩,
    Session.expectedScope payload, stamp, payload⟩

private def witnessTrust (ev : Session.SourceEnvelope) : Session.TrustedInputs :=
  { verified := fun id => if id = ev.identity then some ev else none
    nowMs := ev.stampMs
    policy := ⟨6000, 7000, 3000, 5000, 2, 2, 128,
      by decide, by decide, by decide, by decide, by decide, by decide⟩ }

private def witnessStaged (channel : Session.DeliveryChannel) : Session.Registry :=
  let ev := witnessEnvelope "stage" 4 (.requestLoad (witnessPending channel))
  (Session.step (witnessTrust ev) witnessRegistry ev).1

private def witnessReport (channel : Session.DeliveryChannel) : Session.TerminalReport :=
  let tuple := witnessTuple channel
  ⟨tuple, .fullSuccess ⟨tuple, true, true, 5⟩⟩

private def witnessTerminal (channel : Session.DeliveryChannel) : Session.Registry × Session.Effect :=
  let ev := witnessEnvelope "terminal" 5 (.loadTerminal (witnessReport channel))
  Session.step (witnessTrust ev) (witnessStaged channel) ev

private def witnessReceipt (invocation : Nat) : HostReceipt :=
  { session := witnessTarget
    scopedKey := witnessKey
    gen := 1
    channel := .nativeRead
    toolId := "tool-read-1"
    invocation := invocation
    activeWinner := true
    fp := witnessArtifact.fp
    rootId := witnessArtifact.rootId
    rootName := witnessArtifact.rootName
    fileHandle := witnessArtifact.fileHandle
    relativePath := witnessArtifact.relativePath
    displayPath := witnessArtifact.displayPath
    catalogRevision := witnessArtifact.catalogRevision
    canonicalUtf8Bytes := witnessArtifact.canonicalUtf8Bytes
    digest := witnessArtifact.digest
    wholeFile := true
    untransformed := true
    untruncated := true
    receiptTsMs := 5
    containment := witnessContainment "SKILL.md" (witnessFileWalk _ (.inl rfl)) }

private def witnessNativeEnvelope (origin : ReadOrigin) (rec : HostReceipt) : Session.SourceEnvelope :=
  match origin with
  | .pendingNative _ => witnessEnvelope "terminal" 5 (.loadTerminal (witnessReport .nativeRead))
  | .unsolicited => witnessEnvelope "unsolicited" rec.receiptTsMs
      (.nativeReadObserved ⟨rec.session, rec.scopedKey, rec.fp, rec.gen, rec.toolId,
        rec.wholeFile, rec.untransformed, rec.digest, rec.canonicalUtf8Bytes, rec.receiptTsMs⟩)

private def witnessObservation (origin : ReadOrigin) (rec : HostReceipt) : ReadObservation :=
  { syntaxClass := .fullCandidate
    flags := {}
    visible := .complete
    origin := origin
    receipt := some rec
    source := (witnessNativeEnvelope origin rec).identity
    stampMs := (witnessNativeEnvelope origin rec).stampMs }

private def witnessReadTrust (origin : ReadOrigin) (rec : HostReceipt) : ReadTrust :=
  let ev := witnessNativeEnvelope origin rec
  { session := witnessTrust ev
    digestOf := fun s => if s = "skill body" then 99 else 1
    artifactOf := fun scope key =>
      if scope = witnessTarget.scope ∧ key = witnessKey then some witnessArtifact else none
    verifiedReceipt := fun id => if id = ev.identity then some rec.toReceiptClaims else none }

private def witnessDispatch (r : Session.Registry) (origin : ReadOrigin) (rec : HostReceipt) :
    ReadDispatchResult :=
  dispatchRead (witnessReadTrust origin rec) r (witnessObservation origin rec)

private theorem witnessTerminalSuppression (channel : Session.DeliveryChannel) :
    PresentAndSuppresses (witnessTerminal channel).1 witnessTarget witnessKey := by
  let b := { witnessBinding with state := .loadRequested, pending := some (witnessPending channel) }
  let s := { Session.setBinding witnessSession witnessKey b with seenInvocations := [11] }
  let ev := witnessEnvelope "terminal" 5 (.loadTerminal (witnessReport channel))
  refine terminal_delivery_suppression (witnessTrust ev) (witnessStaged channel) ev
    (witnessReport channel) ⟨witnessTuple channel, true, true, 5⟩ s b rfl rfl ?_ ?_ ?_ ?_ ?_
  · cases channel <;> rfl
  · simp [s, Session.setBinding, witnessReport, witnessTuple]
  · cases channel <;> decide
  · cases channel <;> rfl
  · cases channel <;> decide

/-- All four delivery paths establish presence and suppress the same recommendation operations. -/
theorem read_guard_full_witness :
    let pending := witnessDispatch (witnessStaged .nativeRead)
      (.pendingNative (witnessPending .nativeRead)) (witnessReceipt 11)
    let unsolicited := witnessDispatch witnessRegistry .unsolicited (witnessReceipt 0)
    pending.firedPending = true ∧ pending.firedUnsolicited = false ∧
    unsolicited.firedUnsolicited = true ∧ unsolicited.firedPending = false ∧
    (witnessTerminal .mcp).2 = .notifyUi witnessTarget.key ∧
    (witnessTerminal .cli).2 = .notifyUi witnessTarget.key ∧
    PresentAndSuppresses pending.registry witnessTarget witnessKey ∧
    PresentAndSuppresses unsolicited.registry witnessTarget witnessKey ∧
    PresentAndSuppresses (witnessTerminal .mcp).1 witnessTarget witnessKey ∧
    PresentAndSuppresses (witnessTerminal .cli).1 witnessTarget witnessKey := by
  refine ⟨by decide, by decide, by decide, by decide, by decide, by decide, ?_, ?_,
    witnessTerminalSuppression .mcp, witnessTerminalSuppression .cli⟩
  · exact witnessTerminalSuppression .nativeRead
  · let b := { witnessBinding with state := .delivered, evidence := some ⟨.nativeRead, 5, 99, 10⟩ }
    apply present_suppresses
    exact ⟨Session.setBinding witnessSession witnessKey b, b, rfl, rfl,
      by simp [Session.setBinding], rfl, rfl, rfl⟩

/-- A README alias resolves to the same handle and bytes and is rejected even when
the authenticated receipt claims the registered path. -/
theorem read_guard_rejects_readme_alias :
    let alias := { witnessReceipt 0 with
      containment := witnessContainment "README.md" (witnessFileWalk _ (.inr rfl)) }
    alias.containment.fileHandle = (witnessReceipt 0).containment.fileHandle ∧
    alias.containment.bytesText = (witnessReceipt 0).containment.bytesText ∧
    alias.containment.resRel = [.name "README.md"] ∧
    (witnessDispatch witnessRegistry .unsolicited alias).registry = witnessRegistry ∧
    (witnessDispatch witnessRegistry .unsolicited alias).firedUnsolicited = false :=
  ⟨rfl, rfl, rfl, rfl, by decide⟩

/-- A previously authenticated artifact is rejected after the scoped catalog advances,
even when its active row still has the same fingerprint and bytes. -/
theorem read_guard_rejects_stale_catalog :
    let snapshot := { witnessRegistry.catalog witnessTarget.scope with revision := 2 }
    let current := { witnessRegistry with
      catalog := Session.updateFn witnessRegistry.catalog witnessTarget.scope snapshot }
    let out := witnessDispatch current .unsolicited (witnessReceipt 0)
    out.registry = current ∧ out.firedUnsolicited = false :=
  ⟨rfl, by decide⟩

private def witnessNativeFinish (outcome : Session.TerminalOutcome) (stamp : Int) :
    Session.Registry × Session.Effect :=
  let ev := witnessEnvelope "terminal" stamp (.loadTerminal ⟨witnessTuple .nativeRead, outcome⟩)
  Session.step (witnessTrust ev) (witnessStaged .nativeRead) ev

/-- The staged tool ID is immutable. Accepted failure and timeout outcomes retain
the origin, and a fresh read with a different tool ID still takes the unsolicited path. -/
theorem read_guard_native_origin_witness :
    let staged := witnessStaged .nativeRead
    let tuple := witnessTuple .nativeRead
    let failed := witnessNativeFinish (.failed "read failed") 5
    let timedOut := witnessNativeFinish .timedOut 11
    let late := { witnessReceipt 0 with receiptTsMs := 12 }
    let changedTool := { witnessReceipt 11 with toolId := "another-tool" }
    staged.pendingNativeOrigins tuple.nativeOriginKey = some ⟨tuple, none⟩ ∧
    (witnessDispatch staged (.pendingNative (witnessPending .nativeRead)) changedTool).firedPending = false ∧
    failed.2 = .notifyUi witnessTarget.key ∧
    failed.1.pendingNativeOrigins tuple.nativeOriginKey = some ⟨tuple, some .failed⟩ ∧
    (witnessDispatch failed.1 .unsolicited late).firedUnsolicited = false ∧
    timedOut.2 = .notifyUi witnessTarget.key ∧
    timedOut.1.pendingNativeOrigins tuple.nativeOriginKey = some ⟨tuple, some .timedOut⟩ ∧
    (witnessDispatch timedOut.1 .unsolicited late).firedUnsolicited = false ∧
    (witnessDispatch timedOut.1 .unsolicited { late with toolId := "fresh-tool" }).firedUnsolicited = true :=
  ⟨by decide, by decide, by decide, by decide, by decide, by decide, by decide, by decide, by decide⟩

/-! ## Deferred workspace touch-set invariants coupled with Session (THM_RG_03) -/

private theorem bitvec_exact_diff_mask (pBits nBits : BitVec 64) :
    ((pBits ||| nBits) &&& ~~~pBits) &&& pBits = 0 ∧
    ((pBits ||| nBits) &&& ~~~pBits) &&& (nBits &&& ~~~pBits) = nBits &&& ~~~pBits := by
  constructor
  · apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_or, BitVec.getLsbD_not,
      hi, decide_true, Bool.true_and]
    rw [show (0 : BitVec 64).getLsbD i = false by
      simp [BitVec.getLsbD_eq_getElem, hi]]
    cases pBits.getLsbD i <;> cases nBits.getLsbD i <;> rfl
  · apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_or, BitVec.getLsbD_not,
      hi, decide_true, Bool.true_and]
    cases pBits.getLsbD i <;> cases nBits.getLsbD i <;> rfl

private theorem observeTouch_idempotent (f : Focus) (e : TouchEvent) :
    observeTouch (observeTouch f e) e = observeTouch f e := by
  unfold observeTouch
  by_cases hskip : (!e.isWorkspaceVerified || e.isSkillPath) = true
  · simp [hskip]
  · simp only [hskip, Bool.false_eq_true, ↓reduceIte]
    by_cases hfe : f.pending = TouchSet.empty
    · by_cases he : e.touch = TouchSet.empty
      · simp [hfe, he, TouchSet.union, TouchSet.empty]
      · have hne : TouchSet.empty.union e.touch ≠ TouchSet.empty := by
          intro h
          apply he
          cases ht : e.touch with
          | mk s w =>
              simp [TouchSet.union, TouchSet.empty, ht] at h
              simp [TouchSet.empty, h.1, h.2]
        simp only [hfe, ↓reduceIte, hne]
        congr 1
        cases e.touch
        simp [TouchSet.union, TouchSet.empty]
    · have hne : f.pending.union e.touch ≠ TouchSet.empty := by
        intro h
        apply hfe
        cases fp : f.pending with
        | mk fs fw =>
            cases et : e.touch with
            | mk es ew =>
                simp [TouchSet.union, TouchSet.empty, fp, et] at h
                simp [TouchSet.empty, h.1, h.2]
      simp only [hfe, ↓reduceIte, hne]
      congr 1
      cases f.pending
      cases e.touch
      simp [TouchSet.union, BitVec.or_assoc]

/-- THM_RG_03:
- Workspace touch observations preserve binding, prompt sequence, EMA, output, POST count,
  and focus `revision`.
- Repeating the same touch event is idempotent.
- Consuming snapshot `P` from `P ||| N` produces the EXACT remaining pending mask
  `(P ||| N) &&& ~~~P` (zero `P` bits retained, every bit of `N` outside `P` retained),
  and unions `P` into `covered`.
- Authenticated `Session` generation invalidation increments `revision` and resets both
  pending and covered masks to empty even from arbitrary nonempty prior focus.
- Authenticated `Session` fork initializes the child focus to empty pending and covered
  masks with zero transfer from the parent. -/
theorem THM_RG_03 (ts : TrackedSession) (e : TouchEvent)
    (f : Focus) (pBits nBits : BitVec 64)
    (trusted : Session.TrustedInputs) (tr : TrackedRegistry)
    (invEv forkEv : Session.SourceEnvelope)
    (target parent : Session.SessionRef) (gen : Nat) (child : Session.ChildIdentity)
    (ps cs : Session.SessionState) :
    let ts' := applyWorkspaceTouch ts e
    ts'.session.bindings = ts.session.bindings ∧
    ts'.session.nextTurnSeq = ts.session.nextTurnSeq ∧
    ts'.emaBps = ts.emaBps ∧
    ts'.outputCount = ts.outputCount ∧
    ts'.postCount = ts.postCount ∧
    ts'.focus.revision = ts.focus.revision ∧
    observeTouch (observeTouch f e) e = observeTouch f e ∧
    (let fPN : Focus := { f with pending := { f.pending with strong := pBits ||| nBits } }
     let after := consumeSnapshot fPN pBits f.revision
     after.pending.strong = (pBits ||| nBits) &&& ~~~pBits ∧
     after.pending.strong &&& pBits = 0 ∧
     after.pending.strong &&& (nBits &&& ~~~pBits) = nBits &&& ~~~pBits ∧
     after.covered = (f.covered ||| pBits)) ∧
    (invEv.payload = .contextInvalidated target gen →
      Session.authorized trusted invEv = true →
      Session.admittedSession tr.reg target gen invEv.stampMs
        (.contextInvalidated gen invEv.identity) = some ps →
      let out := trackedStep trusted tr invEv
      out.1.focus target.key = Focus.empty ((tr.focus target.key).revision + 1) 0 ∧
      (out.1.focus target.key).pending = TouchSet.empty ∧
      (out.1.focus target.key).covered = 0) ∧
    (forkEv.payload = .fork parent gen child →
      Session.authorized trusted forkEv = true →
      Session.admittedSession tr.reg parent gen forkEv.stampMs
        (.forkOp gen child.identity.key) = some cs →
      tr.reg.retired child.identity.key = false →
      tr.reg.sessions child.identity.key = none →
      let out := trackedStep trusted tr forkEv
      out.1.focus child.identity.key = Focus.empty 0 0 ∧
      (out.1.focus child.identity.key).pending = TouchSet.empty ∧
      (out.1.focus child.identity.key).covered = 0) := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, ?_, observeTouch_idempotent f e, ?_, ?_, ?_⟩
  · unfold applyWorkspaceTouch observeTouch
    split <;> rfl
  · dsimp only [consumeSnapshot]
    simp only [ne_eq, not_true_eq_false, ↓reduceIte]
    exact ⟨trivial, (bitvec_exact_diff_mask pBits nBits).1,
      (bitvec_exact_diff_mask pBits nBits).2, trivial⟩
  · intro hp ha hadm
    have hstep :
        (Session.step trusted tr.reg invEv).2 = .notifyUi target.key := by
      simp [Session.step, hp, ha, Session.withAdmittedSession, hadm]
    simp [trackedStep, hp, hstep, invalidateFocus, Focus.empty]
  · intro hp ha hadm hret hnone
    have hsome :
        ((Session.step trusted tr.reg forkEv).1.sessions child.identity.key).isSome = true := by
      simp [Session.step, hp, ha, Session.withAdmittedSession, hadm, hret, hnone]
    simp [trackedStep, hp, hnone, hsome, forkFocus, Focus.empty]

end SkillIssueFormal.Governor
