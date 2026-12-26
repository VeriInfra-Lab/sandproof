import Qedup
import Aeneas
import Extracted.SandproofProtocol.Types
import Proofs.Units.Protocol.Lifecycle.Proof.Lifecycle

/-!
Pure monotone execution-lineage and unique restore-claim model, ported from
`archive/proof-vault-20261208` (PR `#991`, `RestoreLineageUniqueness.lean.in`)
to Lean 4.31.0 and bridged directly to the Aeneas-extracted Rust protocol types
(`Extracted.SandproofProtocol.lifecycle.request.RequestValidationFields` and
`lifecycle.identity.IncarnationId`).
-/

namespace Proofs.Models.RestoreLineage

abbrev IncarnationId := Nat
abbrev CaptureId := Nat

inductive LineageOp where
  | Create (target : IncarnationId)
  | Unload (source : IncarnationId) (capture : CaptureId)
  | Resume (source : IncarnationId) (capture : CaptureId) (target : IncarnationId)
  | Renew (current : IncarnationId)
  | Destroy
  deriving Repr, BEq, DecidableEq

structure LineageState where
  incarnation : Option IncarnationId
  frontier : CaptureId
  previous : Option LineageOp
  deriving Repr, BEq, DecidableEq

def initialState : LineageState :=
  { incarnation := none, frontier := 0, previous := none }

def resumeCapture : LineageOp → Option CaptureId
  | .Resume _ capture _ => some capture
  | _ => none

def priorMatches (source : IncarnationId) (capture : CaptureId) (prev : Option LineageOp) : Bool :=
  match prev with
  | some (.Unload old oldCapture) => decide (old = source ∧ oldCapture = capture)
  | _ => false

def step (state : LineageState) (op : LineageOp) : Option LineageState :=
  match op with
  | .Create target =>
    if state.incarnation.isSome || state.previous.isSome then
      none
    else
      some { state with incarnation := some target, previous := some op }
  | .Unload source capture =>
    if state.incarnation != some source || capture ≤ state.frontier then
      none
    else
      some { state with incarnation := none, frontier := capture, previous := some op }
  | .Resume source capture target =>
    if state.incarnation.isSome || !priorMatches source capture state.previous then
      none
    else
      some { state with incarnation := some target, previous := some op }
  | .Renew current =>
    if state.incarnation != some current then
      none
    else
      some { state with previous := some op }
  | .Destroy =>
    some { state with incarnation := none, previous := some op }

def scan (ops : List LineageOp) (state : LineageState) : Option LineageState :=
  match ops with
  | [] => some state
  | op :: rest =>
    match step state op with
    | none => none
    | some next => scan rest next

/-- The last accepted resume capture is at most the unload frontier, and any
immediately pending `Unload` sits strictly above `floor`. -/
private def ResumeFloor (floor : CaptureId) (state : LineageState) : Prop :=
  floor ≤ state.frontier ∧
  ∀ source capture,
    state.previous = some (.Unload source capture) →
    capture = state.frontier ∧ floor < capture

private theorem prior_unload (source : IncarnationId) (capture : CaptureId)
    (state : LineageState) (matched : priorMatches source capture state.previous = true) :
    state.previous = some (.Unload source capture) := by
  cases hPrev : state.previous with
  | none => simp [priorMatches, hPrev] at matched
  | some op =>
    cases op with
    | Unload old oldCap =>
      simp [priorMatches, hPrev] at matched
      rcases matched with ⟨rfl, rfl⟩
      rfl
    | Create _ => simp [priorMatches, hPrev] at matched
    | Resume _ _ _ => simp [priorMatches, hPrev] at matched
    | Renew _ => simp [priorMatches, hPrev] at matched
    | Destroy => simp [priorMatches, hPrev] at matched

private theorem floor_after_step (floor : CaptureId) (state next : LineageState) (op : LineageOp)
    (before : ResumeFloor floor state) (accepted : step state op = some next) :
    match resumeCapture op with
    | none => ResumeFloor floor next
    | some capture => floor < capture ∧ ResumeFloor capture next := by
  rcases before with ⟨below, unload⟩
  cases op with
  | Create target =>
    simp [step] at accepted
    rcases accepted with ⟨_, _, rfl⟩
    refine ⟨below, ?_⟩
    intro _ _ h; cases h
  | Unload source capture =>
    simp only [step] at accepted
    split at accepted
    · cases accepted
    · rename_i hCond
      injection accepted with hNext
      subst hNext
      have hGt : state.frontier < capture := by
        have hNotLe : ¬ (capture ≤ state.frontier) := by
          intro hLe
          have hDec : decide (capture ≤ state.frontier) = true := decide_eq_true hLe
          simp [hDec] at hCond
        exact Nat.lt_of_not_le hNotLe
      refine ⟨Nat.le_trans below (Nat.le_of_lt hGt), ?_⟩
      intro old oldCap hPrev
      injection hPrev with hEq
      cases hEq
      exact ⟨rfl, Nat.lt_of_le_of_lt below hGt⟩
  | Resume source capture target =>
    simp only [step] at accepted
    split at accepted
    · cases accepted
    · rename_i hCond
      injection accepted with hNext
      subst hNext
      have hMatch : priorMatches source capture state.previous = true := by
        simp only [Bool.or_eq_true, Bool.not_eq_true', not_or] at hCond
        cases hPm : priorMatches source capture state.previous
        · exfalso; exact hCond.2 hPm
        · rfl
      have hPrev := prior_unload source capture state hMatch
      obtain ⟨hFrontier, hAdvance⟩ := unload source capture hPrev
      refine ⟨hAdvance, Nat.le_of_eq hFrontier, ?_⟩
      intro _ _ h; cases h
  | Renew current =>
    simp [step] at accepted
    rcases accepted with ⟨_, rfl⟩
    refine ⟨below, ?_⟩
    intro _ _ h; cases h
  | Destroy =>
    simp [step] at accepted
    subst next
    refine ⟨below, ?_⟩
    intro _ _ h; cases h

private theorem accepted_scan_orders_resumes (ops : List LineageOp) (state final : LineageState)
    (floor : CaptureId) (before : ResumeFloor floor state)
    (accepted : scan ops state = some final) :
    (ops.filterMap resumeCapture).Pairwise (· < ·) ∧
    ∀ capture ∈ ops.filterMap resumeCapture, floor < capture := by
  induction ops generalizing state floor with
  | nil => simp
  | cons op rest ih =>
    cases hStep : step state op with
    | none => simp [scan, hStep] at accepted
    | some next =>
      have hRest : scan rest next = some final := by simpa [scan, hStep] using accepted
      have hFollow := floor_after_step floor state next op before hStep
      cases hObs : resumeCapture op with
      | none =>
        rw [hObs] at hFollow
        simpa [hObs] using ih next floor hFollow hRest
      | some capture =>
        rw [hObs] at hFollow
        rcases hFollow with ⟨hStrict, hInv⟩
        obtain ⟨hInOrder, hAfter⟩ := ih next capture hInv hRest
        simp only [List.filterMap_cons, hObs, List.pairwise_cons, List.mem_cons]
        refine ⟨⟨hAfter, hInOrder⟩, ?_⟩
        intro later hMem
        rcases hMem with rfl | hTail
        · exact hStrict
        · exact Nat.lt_trans hStrict (hAfter later hTail)

@[qedup.spec id := "restore_lineage_monotone", stack := "pure_lean"]
def RestoreLineageMonotone : Prop :=
  ∀ (ops : List LineageOp) (final : LineageState),
    scan ops initialState = some final →
    (ops.filterMap resumeCapture).Pairwise (· < ·)

@[qedup.spec id := "restore_lineage_unique", stack := "pure_lean"]
def RestoreLineageUnique : Prop :=
  ∀ (earlier between suffix : List LineageOp) (first second : LineageOp)
    (a b : CaptureId) (final : LineageState),
    scan (earlier ++ (first :: (between ++ second :: suffix))) initialState = some final →
    resumeCapture first = some a →
    resumeCapture second = some b →
    a < b

@[qedup.proof of := RestoreLineageMonotone]
theorem valid_lineage_resume_captures_strictly_grow : RestoreLineageMonotone := by
  intro ops final hScan
  have hInit : ResumeFloor 0 initialState := ⟨Nat.le_refl 0, by intro _ _ h; cases h⟩
  exact (accepted_scan_orders_resumes ops initialState final 0 hInit hScan).1

@[qedup.proof of := RestoreLineageUnique]
theorem valid_lineage_resume_captures_unique : RestoreLineageUnique := by
  intro earlier between suffix first second a b final hScan hFirst hSecond
  have hSorted := valid_lineage_resume_captures_strictly_grow _ final hScan
  simp only [List.filterMap_append, List.filterMap_cons, hFirst, hSecond] at hSorted
  have hTail := (List.pairwise_append.mp hSorted).2.1
  have hHead := (List.pairwise_cons.mp hTail).1
  apply hHead
  simp

/-! ## Bridge to Extracted `sandproof-protocol` Rust Request Types -/

open Aeneas Aeneas.Std Result
open Extracted.SandproofProtocol.lifecycle.request
open Proofs.Units.Protocol.Lifecycle

/-- Project an Aeneas-extracted `sandproof_protocol::lifecycle::request::RequestValidationFields`
record (paired with its capture ID) into the abstract `LineageOp` alphabet. -/
def projectProtocolOp (fields : RequestValidationFields) (capture : Std.U64) : LineageOp :=
  match fields.op_kind with
  | .Create => .Create fields.target_incarnation.val
  | .Unload => .Unload fields.source_incarnation.val capture.val
  | .Resume => .Resume fields.source_incarnation.val capture.val fields.target_incarnation.val
  | .Renew => .Renew fields.source_incarnation.val
  | .Destroy => .Destroy

/-- Bridge theorem connecting extracted Rust `validate_lifecycle_request_fields` &
`checked_next_incarnation` to `Models.RestoreLineage`:
1. Any Rust-validated `Resume` request projects to a `LineageOp.Resume` whose target incarnation
   strictly exceeds its source incarnation (`source < target`).
2. Any sequence of extracted Rust protocol requests accepted by `scan` over `projectProtocolOp`
   has strictly increasing, non-repeating resume capture IDs. -/
@[qedup.spec id := "restore_lineage_extracted_protocol_bridge", stack := "pure_lean"]
def RestoreLineageExtractedProtocolBridge : Prop :=
  (∀ (fields : RequestValidationFields) (capture : Std.U64),
    fields.op_kind = LifecycleOperationKind.Resume →
    validate_lifecycle_request_fields fields = ok (core.result.Result.Ok ()) →
    projectProtocolOp fields capture =
      LineageOp.Resume fields.source_incarnation.val capture.val fields.target_incarnation.val ∧
    fields.source_incarnation.val < fields.target_incarnation.val) ∧
  (∀ (reqs : List (RequestValidationFields × Std.U64)) (final : LineageState),
    scan (reqs.map (fun p => projectProtocolOp p.1 p.2)) initialState = some final →
    ((reqs.map (fun p => projectProtocolOp p.1 p.2)).filterMap resumeCapture).Pairwise (· < ·))

@[qedup.proof of := RestoreLineageExtractedProtocolBridge]
theorem restore_lineage_extracted_protocol_bridge_ok : RestoreLineageExtractedProtocolBridge := by
  refine ⟨?_, ?_⟩
  · intro fields capture hKind hOk
    have hGuards := (validate_lifecycle_request_guards_ok.2.2.2.2.2.2 fields).mp hOk
    rcases hGuards with ⟨_, _, _, hBranch⟩
    rcases hBranch with ⟨hCreate, _, _⟩ | ⟨_, _, hResGt⟩
    · rw [hKind] at hCreate; cases hCreate
    · exact ⟨by simp [projectProtocolOp, hKind], hResGt hKind⟩
  · intro reqs final hScan
    exact valid_lineage_resume_captures_strictly_grow _ final hScan

end Proofs.Models.RestoreLineage
