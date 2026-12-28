/-!
Anchored handle-bound path and symlink containment model with discovery/resource entry
points, handle-bound read, dual step+expansion charging, and exact trace bounds.
Covers THM-PATH-01, THM-PATH-02, THM-PATH-03.
Matches docs/specs/core/activation-and-formal-invariants.md section 4.
-/

namespace SkillIssueFormal.Safety

def maxSteps : Nat := 256
def maxExpansions : Nat := 16

structure ObjId where
  dev : Nat
  ino : Nat
deriving BEq, DecidableEq, Repr

abbrev RegisteredRoots := List (ObjId × String)

inductive Comp where
  | dot
  | dotDot
  | name (s : String)
deriving BEq, DecidableEq, Repr

inductive WalkItem where
  | comp (c : Comp)
  | endLink (linkId : ObjId)
deriving BEq, DecidableEq, Repr

inductive WalkOutcome where
  | ok (handle : ObjId) (displayPath : List String)
  | symlinkLoop
  | brokenTarget
  | depthExceeded
  | escapeDenied
  | permissionDenied
  | invalidFileType
  | ioError
deriving BEq, DecidableEq, Repr

structure WalkTrace where
  outcome : WalkOutcome
  stepsUsed : Nat
  expsUsed : Nat
deriving BEq, DecidableEq, Repr

inductive StepResponse where
  | dir (id : ObjId)
  | file (id : ObjId)
  | symlink (id : ObjId) (target : List Comp)
  | missing
  | denied
  | badType
  | crossMount
  | ioErr
deriving BEq, DecidableEq, Repr

def isValidCompName (s : String) : Bool :=
  !s.isEmpty && !s.contains '\x00' && !s.contains '/' && !s.contains '\\' && !s.contains ':'

def isPathUnder (root target : List String) : Bool :=
  root.isPrefixOf target

/-- Inductive proof witness that an object ID is reachable from `rootId` via anchored
no-follow directory/file steps while satisfying the platform ancestry predicate. -/
inductive RootedReachable (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (rootId : ObjId) : ObjId → Prop where
  | root : proveRooted rootId = true → RootedReachable fs proveRooted rootId rootId
  | stepDir {parent child : ObjId} {seg : String} :
      RootedReachable fs proveRooted rootId parent →
      fs parent seg = StepResponse.dir child →
      proveRooted child = true →
      RootedReachable fs proveRooted rootId child
  | stepFile {parent child : ObjId} {seg : String} :
      RootedReachable fs proveRooted rootId parent →
      fs parent seg = StepResponse.file child →
      proveRooted child = true →
      RootedReachable fs proveRooted rootId child

private theorem rootedReachable_trans {fs : ObjId → String → StepResponse}
    {proveRooted : ObjId → Bool} {a b c : ObjId}
    (hab : RootedReachable fs proveRooted a b)
    (hbc : RootedReachable fs proveRooted b c) :
    RootedReachable fs proveRooted a c := by
  induction hbc with
  | root _ => exact hab
  | stepDir _ hfs hpr ih => exact RootedReachable.stepDir ih hfs hpr
  | stepFile _ hfs hpr ih => exact RootedReachable.stepFile ih hfs hpr

private def addTrace (ds de : Nat) (t : WalkTrace) : WalkTrace :=
  { t with stepsUsed := t.stepsUsed + ds, expsUsed := t.expsUsed + de }

/-- Fuel-bounded anchored component walker returning both outcome and exact step/expansion
usage. On a symlink, charges 1 step for the link component, 1 extra step for the expansion,
and 1 link expansion. -/
def walkFuelTrace (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (wantDir : Bool) (stepsLeft expsLeft : Nat)
    (stack : List (ObjId × String)) (activeLinks : List ObjId)
    (pending : List WalkItem) : WalkTrace :=
  match stack with
  | [] => { outcome := WalkOutcome.escapeDenied, stepsUsed := 0, expsUsed := 0 }
  | (curId, curName) :: parentFrames =>
      match pending with
      | [] =>
          let outcome :=
            if wantDir && proveRooted curId then
              WalkOutcome.ok curId (((curId, curName) :: parentFrames).reverse.map (·.2))
            else if !wantDir then
              WalkOutcome.invalidFileType
            else
              WalkOutcome.escapeDenied
          { outcome := outcome, stepsUsed := 0, expsUsed := 0 }
      | WalkItem.endLink linkId :: rest =>
          walkFuelTrace fs proveRooted wantDir stepsLeft expsLeft
            ((curId, curName) :: parentFrames) (activeLinks.erase linkId) rest
      | WalkItem.comp c :: rest =>
          match stepsLeft with
          | 0 => { outcome := WalkOutcome.depthExceeded, stepsUsed := 0, expsUsed := 0 }
          | steps' + 1 =>
              match c with
              | Comp.dot =>
                  addTrace 1 0 (walkFuelTrace fs proveRooted wantDir steps' expsLeft
                    ((curId, curName) :: parentFrames) activeLinks rest)
              | Comp.dotDot =>
                  match parentFrames with
                  | [] => { outcome := WalkOutcome.escapeDenied, stepsUsed := 1, expsUsed := 0 }
                  | pf =>
                      addTrace 1 0 (walkFuelTrace fs proveRooted wantDir steps' expsLeft
                        pf activeLinks rest)
              | Comp.name seg =>
                  if !isValidCompName seg then
                    { outcome := WalkOutcome.escapeDenied, stepsUsed := 1, expsUsed := 0 }
                  else
                    match fs curId seg with
                    | StepResponse.missing =>
                        { outcome := WalkOutcome.brokenTarget, stepsUsed := 1, expsUsed := 0 }
                    | StepResponse.denied =>
                        { outcome := WalkOutcome.permissionDenied, stepsUsed := 1, expsUsed := 0 }
                    | StepResponse.badType =>
                        { outcome := WalkOutcome.invalidFileType, stepsUsed := 1, expsUsed := 0 }
                    | StepResponse.crossMount =>
                        { outcome := WalkOutcome.escapeDenied, stepsUsed := 1, expsUsed := 0 }
                    | StepResponse.ioErr =>
                        { outcome := WalkOutcome.ioError, stepsUsed := 1, expsUsed := 0 }
                    | StepResponse.dir childId =>
                        if !proveRooted childId then
                          { outcome := WalkOutcome.escapeDenied, stepsUsed := 1, expsUsed := 0 }
                        else
                          addTrace 1 0 (walkFuelTrace fs proveRooted wantDir steps' expsLeft
                            ((childId, seg) :: (curId, curName) :: parentFrames)
                            activeLinks rest)
                    | StepResponse.file fileId =>
                        match rest.filter (fun item => match item with | WalkItem.comp _ => true | _ => false) with
                        | [] =>
                            let outcome :=
                              if wantDir then WalkOutcome.invalidFileType
                              else if !proveRooted fileId then WalkOutcome.escapeDenied
                              else
                                let display := (((curId, curName) :: parentFrames).reverse.map (·.2)) ++ [seg]
                                WalkOutcome.ok fileId display
                            { outcome := outcome, stepsUsed := 1, expsUsed := 0 }
                        | _ :: _ =>
                            { outcome := WalkOutcome.invalidFileType, stepsUsed := 1, expsUsed := 0 }
                    | StepResponse.symlink linkId tgt =>
                        if activeLinks.contains linkId then
                          { outcome := WalkOutcome.symlinkLoop, stepsUsed := 1, expsUsed := 0 }
                        else
                          match steps', expsLeft with
                          | steps'' + 1, exps' + 1 =>
                              let expanded := tgt.map WalkItem.comp ++ [WalkItem.endLink linkId] ++ rest
                              addTrace 2 1 (walkFuelTrace fs proveRooted wantDir steps'' exps'
                                ((curId, curName) :: parentFrames) (linkId :: activeLinks) expanded)
                          | _, _ =>
                              { outcome := WalkOutcome.depthExceeded, stepsUsed := 1, expsUsed := 0 }
termination_by (stepsLeft, pending.length)

def walkFuel (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (wantDir : Bool) (stepsLeft expsLeft : Nat)
    (stack : List (ObjId × String)) (activeLinks : List ObjId)
    (pending : List WalkItem) : WalkOutcome :=
  (walkFuelTrace fs proveRooted wantDir stepsLeft expsLeft stack activeLinks pending).outcome

def walkRootedTrace (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (rootId : ObjId) (rootName : String) (rel : List Comp) (wantDir : Bool) : WalkTrace :=
  walkFuelTrace fs proveRooted wantDir maxSteps maxExpansions
    [(rootId, rootName)] [] (rel.map WalkItem.comp)

def walkRooted (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (rootId : ObjId) (rootName : String) (rel : List Comp) (wantDir : Bool) : WalkOutcome :=
  (walkRootedTrace fs proveRooted rootId rootName rel wantDir).outcome

/-- Discovery entry point: requires a registered pinned catalog root and returns an opened
skill directory handle. -/
def discoverSkillDir (roots : RegisteredRoots)
    (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (rootId : ObjId) (rootName : String) (rel : List Comp) : WalkOutcome :=
  if roots.any (fun p => decide (p = (rootId, rootName))) && proveRooted rootId then
    walkRooted fs proveRooted rootId rootName rel true
  else
    WalkOutcome.escapeDenied

/-- The handle carries successful pinned-root discovery in the same filesystem view. -/
structure VerifiedSkillDir (roots : RegisteredRoots)
    (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool) where
  rootId : ObjId
  rootName : String
  relative : List Comp
  handle : ObjId
  display : List String
  discovered : discoverSkillDir roots fs proveRooted rootId rootName relative =
    .ok handle display

def openSkillDir (roots : RegisteredRoots)
    (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (rootId : ObjId) (rootName : String) (rel : List Comp) :
    Option (VerifiedSkillDir roots fs proveRooted) :=
  match h : discoverSkillDir roots fs proveRooted rootId rootName rel with
  | .ok handle display => some ⟨rootId, rootName, rel, handle, display, h⟩
  | _ => none

private def resolveResourceFile {roots : RegisteredRoots}
    {fs : ObjId → String → StepResponse} {proveRooted : ObjId → Bool}
    (dir : VerifiedSkillDir roots fs proveRooted) (rel : List Comp) : WalkOutcome :=
  walkRooted fs proveRooted dir.handle "skill" rel false

private def readFromHandle (blobStore : ObjId → Option String)
    (handle : ObjId) : Option (ObjId × String) :=
  (blobStore handle).map (fun bytes => (handle, bytes))

def openAndReadResource {roots : RegisteredRoots}
    {fs : ObjId → String → StepResponse} {proveRooted : ObjId → Bool}
    (blobStore : ObjId → Option String) (dir : VerifiedSkillDir roots fs proveRooted)
    (rel : List Comp) : Option (ObjId × String) :=
  match resolveResourceFile dir rel with
  | .ok fileHandle _ => readFromHandle blobStore fileHandle
  | _ => none

private theorem walkFuelTrace_bounds
    (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (wantDir : Bool) (stepsLeft expsLeft : Nat)
    (stack : List (ObjId × String)) (activeLinks : List ObjId)
    (pending : List WalkItem) :
    let t := walkFuelTrace fs proveRooted wantDir stepsLeft expsLeft stack activeLinks pending
    t.stepsUsed ≤ stepsLeft ∧ t.expsUsed ≤ expsLeft := by
  unfold walkFuelTrace
  split
  · simp
  · next curId curName parentFrames =>
    split
    · simp
    · next linkId rest =>
      exact walkFuelTrace_bounds fs proveRooted wantDir stepsLeft expsLeft
        ((curId, curName) :: parentFrames) (activeLinks.erase linkId) rest
    · next c rest =>
      cases stepsLeft with
      | zero => simp
      | succ steps' =>
        dsimp only
        cases c with
        | dot =>
            have ih := walkFuelTrace_bounds fs proveRooted wantDir steps' expsLeft
              ((curId, curName) :: parentFrames) activeLinks rest
            simp [addTrace]; omega
        | dotDot =>
            cases parentFrames with
            | nil => simp
            | cons p ps =>
                have ih := walkFuelTrace_bounds fs proveRooted wantDir steps' expsLeft
                  (p :: ps) activeLinks rest
                simp [addTrace]; omega
        | name seg =>
            by_cases hval : isValidCompName seg = true
            · simp only [hval, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
              cases fs curId seg with
              | missing => simp
              | denied => simp
              | badType => simp
              | crossMount => simp
              | ioErr => simp
              | dir childId =>
                  by_cases hpr : proveRooted childId = true
                  · simp only [hpr, Bool.not_true, Bool.false_eq_true, ↓reduceIte, addTrace]
                    have ih := walkFuelTrace_bounds fs proveRooted wantDir steps' expsLeft
                      ((childId, seg) :: (curId, curName) :: parentFrames) activeLinks rest
                    omega
                  · simp [hpr]
              | file fileId =>
                  cases hfilt : rest.filter (fun item => match item with | WalkItem.comp _ => true | _ => false) with
                  | nil => simp
                  | cons _ _ => simp
              | symlink linkId tgt =>
                  by_cases hloop : activeLinks.contains linkId = true
                  · simp [hloop]
                  · simp only [hloop, Bool.false_eq_true, ↓reduceIte]
                    cases steps' with
                    | zero => simp
                    | succ steps'' =>
                        cases expsLeft with
                        | zero => simp
                        | succ exps' =>
                            simp only [addTrace]
                            have ih := walkFuelTrace_bounds fs proveRooted wantDir steps'' exps'
                              ((curId, curName) :: parentFrames) (linkId :: activeLinks)
                              (tgt.map WalkItem.comp ++ [WalkItem.endLink linkId] ++ rest)
                            omega
            · simp [hval]
termination_by (stepsLeft, pending.length)

private theorem walkFuelTrace_ok_reachable
    (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (rootId : ObjId) (wantDir : Bool) (stepsLeft expsLeft : Nat)
    (stack : List (ObjId × String)) (activeLinks : List ObjId)
    (pending : List WalkItem) (h : ObjId) (disp : List String)
    (hstack : ∀ p, p ∈ stack → RootedReachable fs proveRooted rootId p.1)
    (hok : (walkFuelTrace fs proveRooted wantDir stepsLeft expsLeft stack activeLinks pending).outcome =
      WalkOutcome.ok h disp) :
    RootedReachable fs proveRooted rootId h ∧ proveRooted h = true := by
  unfold walkFuelTrace at hok
  split at hok
  · cases hok
  · next curId curName parentFrames =>
    split at hok
    · dsimp only at hok
      split at hok
      case isTrue ht =>
        simp only [WalkOutcome.ok.injEq] at hok
        rcases hok with ⟨rfl, _⟩
        exact ⟨hstack (curId, curName) (List.mem_cons_self ..), (Bool.and_eq_true _ _ |>.mp ht).2⟩
      case isFalse _ =>
        split at hok <;> cases hok
    · next linkId rest =>
      exact walkFuelTrace_ok_reachable fs proveRooted rootId wantDir stepsLeft expsLeft
        ((curId, curName) :: parentFrames) (activeLinks.erase linkId) rest h disp hstack hok
    · next c rest =>
      cases stepsLeft with
      | zero => simp at hok
      | succ steps' =>
        dsimp only at hok
        cases c with
        | dot =>
            exact walkFuelTrace_ok_reachable fs proveRooted rootId wantDir steps' expsLeft
              ((curId, curName) :: parentFrames) activeLinks rest h disp hstack hok
        | dotDot =>
            cases parentFrames with
            | nil => simp at hok
            | cons p ps =>
                exact walkFuelTrace_ok_reachable fs proveRooted rootId wantDir steps' expsLeft
                  (p :: ps) activeLinks rest h disp
                  (fun x hx => hstack x (List.mem_cons_of_mem _ hx)) hok
        | name seg =>
            by_cases hval : isValidCompName seg = true
            · simp only [hval, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hok
              cases hfs : fs curId seg with
              | missing => rw [hfs] at hok; cases hok
              | denied => rw [hfs] at hok; cases hok
              | badType => rw [hfs] at hok; cases hok
              | crossMount => rw [hfs] at hok; cases hok
              | ioErr => rw [hfs] at hok; cases hok
              | dir childId =>
                  rw [hfs] at hok
                  dsimp only at hok
                  by_cases hpr : proveRooted childId = true
                  · simp only [hpr, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hok
                    have hchild : RootedReachable fs proveRooted rootId childId :=
                      RootedReachable.stepDir (hstack (curId, curName) (List.mem_cons_self ..)) hfs hpr
                    have hstack' : ∀ x, x ∈ (childId, seg) :: (curId, curName) :: parentFrames →
                        RootedReachable fs proveRooted rootId x.1 := by
                      intro x hx
                      rcases List.mem_cons.mp hx with rfl | hx'
                      · exact hchild
                      · exact hstack x hx'
                    exact walkFuelTrace_ok_reachable fs proveRooted rootId wantDir steps' expsLeft
                      ((childId, seg) :: (curId, curName) :: parentFrames) activeLinks rest h disp hstack' hok
                  · simp [hpr] at hok
              | file fileId =>
                  rw [hfs] at hok
                  dsimp only at hok
                  cases hfilt : rest.filter (fun item => match item with | WalkItem.comp _ => true | _ => false) with
                  | cons _ _ => rw [hfilt] at hok; cases hok
                  | nil =>
                      rw [hfilt] at hok
                      dsimp only at hok
                      cases wantDir with
                      | true => simp at hok
                      | false =>
                          cases hpr : proveRooted fileId with
                          | false => rw [hpr] at hok; simp at hok
                          | true =>
                              rw [hpr] at hok; simp at hok
                              rcases hok with ⟨rfl, _⟩
                              exact ⟨RootedReachable.stepFile
                                       (hstack (curId, curName) (List.mem_cons_self ..)) hfs hpr,
                                     hpr⟩
              | symlink linkId tgt =>
                  rw [hfs] at hok
                  dsimp only at hok
                  by_cases hloop : activeLinks.contains linkId = true
                  · simp [hloop] at hok
                  · have hloopf : activeLinks.contains linkId = false := by
                      cases hv : activeLinks.contains linkId <;> simp_all
                    simp only [hloopf, Bool.false_eq_true, ↓reduceIte] at hok
                    cases steps' with
                    | zero => simp at hok
                    | succ steps'' =>
                        cases expsLeft with
                        | zero => simp at hok
                        | succ exps' =>
                            exact walkFuelTrace_ok_reachable fs proveRooted rootId wantDir steps'' exps'
                              ((curId, curName) :: parentFrames) (linkId :: activeLinks)
                              (tgt.map WalkItem.comp ++ [WalkItem.endLink linkId] ++ rest)
                              h disp hstack hok
            · simp [hval] at hok
termination_by (stepsLeft, pending.length)

/-- THM-PATH-01: A successful read binds both handles to the same registered
root and the returned bytes to the exact opened file handle. -/
theorem THM_PATH_01 (roots : RegisteredRoots)
    (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (blobStore : ObjId → Option String) (dir : VerifiedSkillDir roots fs proveRooted)
    (resRel : List Comp) (fileHandle : ObjId) (bytes : String)
    (hread : openAndReadResource blobStore dir resRel = some (fileHandle, bytes)) :
    (dir.rootId, dir.rootName) ∈ roots ∧
      RootedReachable fs proveRooted dir.rootId dir.handle ∧
      RootedReachable fs proveRooted dir.rootId fileHandle ∧
      RootedReachable fs proveRooted dir.handle fileHandle ∧
      proveRooted dir.handle = true ∧ proveRooted fileHandle = true ∧
      blobStore fileHandle = some bytes := by
  have hd := dir.discovered
  unfold discoverSkillDir at hd
  split at hd
  · rename_i hg
    simp only [Bool.and_eq_true, List.any_eq_true, decide_eq_true_eq] at hg
    rcases hg.1 with ⟨p, hp, he⟩
    rw [he] at hp
    have hdir := walkFuelTrace_ok_reachable fs proveRooted dir.rootId true maxSteps maxExpansions
      [(dir.rootId, dir.rootName)] [] (dir.relative.map WalkItem.comp) dir.handle dir.display
      (fun q hq => by simp at hq; subst hq; exact .root hg.2) hd
    unfold openAndReadResource at hread
    cases hw : resolveResourceFile dir resRel <;> try solve | simp [hw] at hread
    rename_i fh display
    simp only [hw, readFromHandle, Option.map_eq_some_iff, Prod.mk.injEq] at hread
    obtain ⟨value, hb, hfile, hbytes⟩ := hread
    have hf := walkFuelTrace_ok_reachable fs proveRooted dir.handle false maxSteps maxExpansions
      [(dir.handle, "skill")] [] (resRel.map WalkItem.comp) fh display
      (fun q hq => by simp at hq; subst hq; exact .root hdir.2) hw
    rw [hfile] at hf hb
    rw [hbytes] at hb
    exact ⟨hp, hdir.1, rootedReachable_trans hdir.1 hf.1, hf.1, hdir.2, hf.2, hb⟩
  · cases hd

/--
THM-PATH-02: `/a/bc/x` is outside `/a/b` by component identity (and in general any
differing component segment breaks prefix containment).
-/
theorem THM_PATH_02 :
    isPathUnder ["a", "b"] ["a", "bc", "x"] = false ∧
    ∀ (pre : List String) (x y : String) (rest : List String),
      x ≠ y → isPathUnder (pre ++ [x]) (pre ++ [y] ++ rest) = false := by
  constructor
  · decide
  · intro pre x y rest hxy
    induction pre with
    | nil =>
        simp [isPathUnder, List.isPrefixOf, hxy]
    | cons p ps ih =>
        simp [isPathUnder] at ih ⊢
        exact ih

def classifyOutcome (o : WalkOutcome) : Fin 8 :=
  match o with
  | WalkOutcome.ok _ _ => 0
  | WalkOutcome.symlinkLoop => 1
  | WalkOutcome.brokenTarget => 2
  | WalkOutcome.depthExceeded => 3
  | WalkOutcome.escapeDenied => 4
  | WalkOutcome.permissionDenied => 5
  | WalkOutcome.invalidFileType => 6
  | WalkOutcome.ioError => 7

/--
THM-PATH-03: Bounded total termination directly over the real execution trace:
- `stepsUsed ≤ 256` and `expsUsed ≤ 16` for every input;
- symlink expansion charges both step and expansion fuel, rejecting the 257th step
  (254 dots + link + file target returns `depthExceeded`) and the 17th expansion
  (`expsLeft = 0` on symlink returns `depthExceeded`);
- terminates in exactly one of the 8 enumerated `WalkOutcome` variants.
-/
theorem THM_PATH_03
    (fs : ObjId → String → StepResponse) (proveRooted : ObjId → Bool)
    (rootId : ObjId) (rootName : String) (rel : List Comp) (wantDir : Bool) :
    let t := walkRootedTrace fs proveRooted rootId rootName rel wantDir
    t.stepsUsed ≤ 256 ∧
    t.expsUsed ≤ 16 ∧
    (∃ code : Fin 8, classifyOutcome t.outcome = code) ∧
    (∀ (curId linkId : ObjId) (curName seg : String) (tgt : List Comp) (rest : List WalkItem) (stepsLeft : Nat),
      isValidCompName seg = true →
      fs curId seg = StepResponse.symlink linkId tgt →
      (walkFuelTrace fs proveRooted wantDir stepsLeft 0 [(curId, curName)] []
        (WalkItem.comp (Comp.name seg) :: rest)).outcome = WalkOutcome.depthExceeded) ∧
    ((let linkFs : ObjId → String → StepResponse :=
        fun _ seg =>
          if seg = "link" then StepResponse.symlink { dev := 1, ino := 2 } [Comp.name "target"]
          else if seg = "target" then StepResponse.file { dev := 1, ino := 3 }
          else StepResponse.missing
      walkRooted linkFs (fun _ => true) { dev := 1, ino := 1 } "root"
        (List.replicate 254 Comp.dot ++ [Comp.name "link"]) false) = WalkOutcome.depthExceeded) := by
  have hb := walkFuelTrace_bounds fs proveRooted wantDir maxSteps maxExpansions
    [(rootId, rootName)] [] (rel.map WalkItem.comp)
  refine ⟨hb.1, hb.2, ⟨classifyOutcome _, rfl⟩, ?_, ?_⟩
  · intro curId linkId curName seg tgt rest stepsLeft hval hfs
    unfold walkFuelTrace
    cases stepsLeft with
    | zero => rfl
    | succ s' =>
        simp only [hval, Bool.not_true, Bool.false_eq_true, ↓reduceIte, hfs]
        cases s' <;> rfl
  · -- Prove 254 dots + link + target = 257 steps returns depthExceeded (0 fuel left at target).
    have hdots : ∀ (fs0 : ObjId → String → StepResponse) (pr : ObjId → Bool)
        (n s e : Nat) (st : List (ObjId × String)) (act : List ObjId) (rest : List WalkItem),
        st ≠ [] →
        walkFuelTrace fs0 pr false (s + n) e st act (List.replicate n (WalkItem.comp Comp.dot) ++ rest) =
          addTrace n 0 (walkFuelTrace fs0 pr false s e st act rest) := by
      intro fs0 pr n
      induction n with
      | zero =>
          intro s e st act rest _
          simp [addTrace]
      | succ n ih =>
          intro s e st act rest hne
          cases st with
          | nil => exact absurd rfl hne
          | cons hd tl =>
              rcases hd with ⟨curId, curName⟩
              have hrep : List.replicate (n + 1) (WalkItem.comp Comp.dot) ++ rest =
                  WalkItem.comp Comp.dot :: (List.replicate n (WalkItem.comp Comp.dot) ++ rest) := rfl
              have hstep : walkFuelTrace fs0 pr false (s + (n + 1)) e ((curId, curName) :: tl) act
                  (WalkItem.comp Comp.dot :: (List.replicate n (WalkItem.comp Comp.dot) ++ rest)) =
                  addTrace 1 0 (walkFuelTrace fs0 pr false (s + n) e ((curId, curName) :: tl) act
                    (List.replicate n (WalkItem.comp Comp.dot) ++ rest)) := by
                rw [show s + (n + 1) = (s + n) + 1 by omega]
                rw [walkFuelTrace]
              rw [hrep, hstep, ih s e ((curId, curName) :: tl) act rest (by simp)]
              simp only [addTrace]
              congr 1
    let linkFs : ObjId → String → StepResponse :=
      fun _ seg =>
        if seg = "link" then StepResponse.symlink { dev := 1, ino := 2 } [Comp.name "target"]
        else if seg = "target" then StepResponse.file { dev := 1, ino := 3 }
        else StepResponse.missing
    change (walkFuelTrace linkFs (fun _ => true) false maxSteps maxExpansions
      [({ dev := 1, ino := 1 }, "root")] []
      ((List.replicate 254 Comp.dot ++ [Comp.name "link"]).map WalkItem.comp)).outcome =
      WalkOutcome.depthExceeded
    have hmap : (List.replicate 254 Comp.dot ++ [Comp.name "link"]).map WalkItem.comp =
        List.replicate 254 (WalkItem.comp Comp.dot) ++ [WalkItem.comp (Comp.name "link")] := by
      rw [List.map_append, List.map_replicate]; rfl
    rw [hmap, show maxSteps = 2 + 254 by decide]
    rw [hdots linkFs (fun _ => true) 254 2 maxExpansions [({ dev := 1, ino := 1 }, "root")] []
      [WalkItem.comp (Comp.name "link")] (by simp)]
    have htail : (walkFuelTrace linkFs (fun _ => true) false 2 maxExpansions
        [({ dev := 1, ino := 1 }, "root")] [] [WalkItem.comp (Comp.name "link")]).outcome =
        WalkOutcome.depthExceeded := by
      have hvl : isValidCompName "link" = true := by
        simp [isValidCompName]
      have hvt : isValidCompName "target" = true := by
        simp [isValidCompName]
      have hfl : linkFs { dev := 1, ino := 1 } "link" =
          StepResponse.symlink { dev := 1, ino := 2 } [Comp.name "target"] := by rfl
      have hft : linkFs { dev := 1, ino := 1 } "target" =
          StepResponse.file { dev := 1, ino := 3 } := by rfl
      rw [walkFuelTrace]
      simp only [hvl, Bool.not_true, Bool.false_eq_true, ↓reduceIte, hfl,
                 List.contains_nil, List.map_cons, List.map_nil, List.cons_append,
                 List.nil_append, maxExpansions, addTrace]
      rw [walkFuelTrace]
    simpa [addTrace] using htail

end SkillIssueFormal.Safety
