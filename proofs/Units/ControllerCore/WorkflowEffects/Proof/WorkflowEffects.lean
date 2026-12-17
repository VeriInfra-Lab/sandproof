import Qedup
import Aeneas
import Proofs.Units.ControllerCore.WorkflowEffects.Contract

namespace Proofs.Units.ControllerCore.WorkflowEffects

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.capture
open Extracted.SandboxControllerCore.effect
open Extracted.SandboxControllerCore.scheduler
open Extracted.SandboxControllerCore.terminal
open Extracted.SandboxControllerCore.worker
open Extracted.SandboxControllerCore.workflow

/-! ### Generic monadic & Aeneas inversion helpers -/

private theorem wp_spec_exists {α : Type} {m : Result α} {p : α → Prop}
    (h : WP.spec m p) : ∃ x, m = ok x ∧ p x := by
  cases h with
  | ret hx => exact ⟨_, rfl, hx⟩

private theorem bind_eq_ok {α β : Type} {m : Result α} {f : α → Result β} {b : β}
    (h : (m >>= f) = ok b) : ∃ a, m = ok a ∧ f a = ok b := by
  refine Result.cases (motive := fun m => (m >>= f) = ok b → ∃ a, m = ok a ∧ f a = ok b) m ?_ ?_ ?_ h
  · intro a ha
    exact ⟨a, rfl, by simpa [Bind.bind] using ha⟩
  · intro i k hk
    simp only [Bind.bind, bind_vis] at hk
    exact absurd hk vis_not_ok
  · intro hd
    simp only [Bind.bind, bind_div] at hd
    exact absurd hd div_not_ok

private theorem ok_ne_of_ne {α : Type} {x y : α} (h : (ok x : Result α) = ok y) (hne : x ≠ y) :
    False :=
  hne (Result.ok_injective h)

private theorem pure_eq_ok {α : Type} (x : α) : (pure x : Result α) = ok x :=
  rfl

private theorem eq_and_then_iff {m n : Result Bool} {P Q : Prop}
    (hmTot : ∃ r, m = ok r) (hmIff : m = ok true ↔ P) (hnIff : n = ok true ↔ Q) :
    (do let b ← m; if b = true then n else ok false) = ok true ↔ P ∧ Q := by
  rcases hmTot with ⟨r, hr⟩
  rw [hr, bind_tc_ok]
  cases r
  · simp only [Bool.false_eq_true, ↓reduceIte]
    constructor
    · intro h; exact absurd (Result.ok_injective h) (by decide)
    · rintro ⟨hP, _⟩
      have ht := hmIff.mpr hP
      rw [ht] at hr
      exact absurd (Result.ok_injective hr) (by decide)
  · simp only [↓reduceIte, hnIff]
    have hP : P := hmIff.mp hr
    constructor
    · intro hQ; exact ⟨hP, hQ⟩
    · rintro ⟨_, hQ⟩; exact hQ

private theorem eq_and_then_tot (m n : Result Bool)
    (hm : ∃ r, m = ok r) (hn : ∃ r, n = ok r) :
    ∃ r, (do let b ← m; if b = true then n else ok false) = ok r := by
  rcases hm with ⟨b, hb⟩
  rw [hb, bind_tc_ok]
  cases b
  · exact ⟨false, rfl⟩
  · exact hn

private theorem partial_eq_ne_eq_true_iff {α : Type}
    (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (a b : α) :
    core.cmp.PartialEq.ne.trait_default inst a b = ok true ↔ a ≠ b := by
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default]
  rcases hTot a b with ⟨r, hr⟩
  rw [hr, bind_tc_ok]
  cases r
  · simp only [Result.ok.injEq]
    have hD : (decide ¬(false = true)) = true := by decide
    simp only [decide_eq_true_eq] at hD ⊢
    constructor
    · intro _ h
      subst h
      have ht := (hEq a a).mpr rfl
      rw [ht] at hr
      exact absurd (Result.ok_injective hr) (by decide)
    · intro _
      decide
  · simp only [Result.ok.injEq]
    constructor
    · intro h
      exfalso
      exact absurd h (by decide)
    · intro hne
      exact absurd ((hEq a b).mp hr) hne

private theorem partial_eq_ne_eq_false_iff {α : Type}
    (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (a b : α) :
    core.cmp.PartialEq.ne.trait_default inst a b = ok false ↔ a = b := by
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default]
  rcases hTot a b with ⟨r, hr⟩
  rw [hr, bind_tc_ok]
  cases r
  · simp only [Result.ok.injEq]
    constructor
    · intro h
      exfalso
      exact absurd h (by decide)
    · intro h
      subst h
      have ht := (hEq a a).mpr rfl
      rw [ht] at hr
      exact absurd (Result.ok_injective hr) (by decide)
  · simp only [Result.ok.injEq]
    constructor
    · intro _
      exact (hEq a b).mp hr
    · intro _
      decide

/-! ### PartialEq totality and iff lemmas -/

private theorem sandbox_id_eq_iff (a b : SandboxId) :
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq a b = ok true ↔ a = b := by
  simp [ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq]

private theorem sandbox_id_eq_tot (a b : SandboxId) :
    ∃ r, ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem vm_id_eq_iff (a b : VmId) :
    ids.VmId.Insts.CoreCmpPartialEqVmId.eq a b = ok true ↔ a = b := by
  simp [ids.VmId.Insts.CoreCmpPartialEqVmId.eq]

private theorem vm_id_eq_tot (a b : VmId) :
    ∃ r, ids.VmId.Insts.CoreCmpPartialEqVmId.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem net_slot_id_eq_iff (a b : NetSlotId) :
    ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId.eq a b = ok true ↔ a = b := by
  simp [ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId.eq]

private theorem net_slot_id_eq_tot (a b : NetSlotId) :
    ∃ r, ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem fs_id_eq_iff (a b : FsId) :
    ids.FsId.Insts.CoreCmpPartialEqFsId.eq a b = ok true ↔ a = b := by
  simp [ids.FsId.Insts.CoreCmpPartialEqFsId.eq]

private theorem fs_id_eq_tot (a b : FsId) :
    ∃ r, ids.FsId.Insts.CoreCmpPartialEqFsId.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem snapshot_id_eq_iff (a b : SnapshotId) :
    ids.SnapshotId.Insts.CoreCmpPartialEqSnapshotId.eq a b = ok true ↔ a = b := by
  simp [ids.SnapshotId.Insts.CoreCmpPartialEqSnapshotId.eq]

private theorem snapshot_id_eq_tot (a b : SnapshotId) :
    ∃ r, ids.SnapshotId.Insts.CoreCmpPartialEqSnapshotId.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem operation_id_eq_iff (a b : OperationId) :
    ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq a b = ok true ↔ a = b := by
  simp [ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq]

private theorem operation_id_eq_tot (a b : OperationId) :
    ∃ r, ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem manifest_digest_eq_iff (a b : ManifestDigest) :
    ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq a b = ok true ↔ a = b := by
  simp [ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq]

private theorem manifest_digest_eq_tot (a b : ManifestDigest) :
    ∃ r, ids.ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem policy_digest_eq_iff (a b : PolicyDigest) :
    ids.PolicyDigest.Insts.CoreCmpPartialEqPolicyDigest.eq a b = ok true ↔ a = b := by
  simp [ids.PolicyDigest.Insts.CoreCmpPartialEqPolicyDigest.eq]

private theorem policy_digest_eq_tot (a b : PolicyDigest) :
    ∃ r, ids.PolicyDigest.Insts.CoreCmpPartialEqPolicyDigest.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem result_digest_eq_iff (a b : ResultDigest) :
    ids.ResultDigest.Insts.CoreCmpPartialEqResultDigest.eq a b = ok true ↔ a = b := by
  simp [ids.ResultDigest.Insts.CoreCmpPartialEqResultDigest.eq]

private theorem file_policy_ref_eq_iff (a b : FilePolicyRef) :
    FilePolicyRef.Insts.CoreCmpPartialEqFilePolicyRef.eq a b = ok true ↔ a = b := by
  cases a; cases b
  simp [FilePolicyRef.Insts.CoreCmpPartialEqFilePolicyRef.eq, policy_digest_eq_iff]

private theorem file_policy_ref_eq_tot (a b : FilePolicyRef) :
    ∃ r, FilePolicyRef.Insts.CoreCmpPartialEqFilePolicyRef.eq a b = ok r := by
  cases a; cases b
  exact policy_digest_eq_tot _ _

private theorem snapshot_manifest_ref_eq_iff (a b : SnapshotManifestRef) :
    SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq a b = ok true ↔ a = b := by
  cases a; cases b
  simp [SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq, manifest_digest_eq_iff]

private theorem snapshot_manifest_ref_eq_tot (a b : SnapshotManifestRef) :
    ∃ r, SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq a b = ok r := by
  cases a; cases b
  exact manifest_digest_eq_tot _ _

private theorem restore_source_eq_iff (a b : RestoreSource) :
    RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq a b = ok true ↔ a = b := by
  cases a with | mk s1 m1 =>
  cases b with | mk s2 m2 =>
  unfold RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq
  rw [eq_and_then_iff (snapshot_id_eq_tot s1 s2) (snapshot_id_eq_iff s1 s2)
    (snapshot_manifest_ref_eq_iff m1 m2)]
  simp

private theorem restore_source_eq_tot (a b : RestoreSource) :
    ∃ r, RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq a b = ok r := by
  cases a with | mk s1 m1 =>
  cases b with | mk s2 m2 =>
  unfold RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq
  exact eq_and_then_tot _ _ (snapshot_id_eq_tot s1 s2) (snapshot_manifest_ref_eq_tot m1 m2)

private theorem vm_status_eq_iff (a b : VmStatus) :
    VmStatus.Insts.CoreCmpPartialEqVmStatus.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [VmStatus.Insts.CoreCmpPartialEqVmStatus.eq, VmStatus.read_discriminant]

private theorem vm_status_eq_tot (a b : VmStatus) :
    ∃ r, VmStatus.Insts.CoreCmpPartialEqVmStatus.eq a b = ok r := by
  cases a <;> cases b <;> exact ⟨_, rfl⟩

private theorem snapshot_stage_eq_iff (a b : SnapshotStage) :
    SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq, SnapshotStage.read_discriminant]

private theorem snapshot_stage_eq_tot (a b : SnapshotStage) :
    ∃ r, SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq a b = ok r := by
  cases a <;> cases b <;> exact ⟨_, rfl⟩

private theorem phase_eq_iff (a b : Phase) :
    Phase.Insts.CoreCmpPartialEqPhase.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant]

private theorem phase_eq_tot (a b : Phase) :
    ∃ r, Phase.Insts.CoreCmpPartialEqPhase.eq a b = ok r := by
  cases a <;> cases b <;> exact ⟨_, rfl⟩

private theorem operation_kind_eq_iff (a b : OperationKind) :
    OperationKind.Insts.CoreCmpPartialEqOperationKind.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq, OperationKind.read_discriminant]

private theorem operation_kind_eq_tot (a b : OperationKind) :
    ∃ r, OperationKind.Insts.CoreCmpPartialEqOperationKind.eq a b = ok r := by
  cases a <;> cases b <;> exact ⟨_, rfl⟩

private theorem failure_kind_eq_iff (a b : FailureKind) :
    FailureKind.Insts.CoreCmpPartialEqFailureKind.eq a b = ok true ↔ a = b := by
  cases a <;> cases b <;>
    simp [FailureKind.Insts.CoreCmpPartialEqFailureKind.eq, FailureKind.read_discriminant]

private theorem failure_kind_eq_tot (a b : FailureKind) :
    ∃ r, FailureKind.Insts.CoreCmpPartialEqFailureKind.eq a b = ok r := by
  cases a <;> cases b <;> exact ⟨_, rfl⟩

private theorem operation_key_eq_iff (a b : OperationKey) :
    OperationKey.Insts.CoreCmpPartialEqOperationKey.eq a b = ok true ↔ a = b := by
  cases a with | mk s1 o1 =>
  cases b with | mk s2 o2 =>
  unfold OperationKey.Insts.CoreCmpPartialEqOperationKey.eq
  rw [eq_and_then_iff (sandbox_id_eq_tot s1 s2) (sandbox_id_eq_iff s1 s2)
    (operation_id_eq_iff o1 o2)]
  simp

private theorem operation_key_eq_tot (a b : OperationKey) :
    ∃ r, OperationKey.Insts.CoreCmpPartialEqOperationKey.eq a b = ok r := by
  cases a with | mk s1 o1 =>
  cases b with | mk s2 o2 =>
  unfold OperationKey.Insts.CoreCmpPartialEqOperationKey.eq
  exact eq_and_then_tot _ _ (sandbox_id_eq_tot s1 s2) (operation_id_eq_tot o1 o2)

private theorem worker_fence_eq_iff (a b : WorkerFence) :
    WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq a b = ok true ↔ a = b := by
  cases a with | mk e1 t1 =>
  cases b with | mk e2 t2 =>
  cases t1 <;> cases t2 <;> simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq]

private theorem worker_fence_eq_tot (a b : WorkerFence) :
    ∃ r, WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq a b = ok r := by
  cases a with | mk e1 t1 =>
  cases b with | mk e2 t2 =>
  cases t1 <;> cases t2 <;> unfold WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq <;>
    (split <;> exact ⟨_, rfl⟩)

private theorem option_eq_iff {α : Type} (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    (a b : Option α) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq inst a b = ok true ↔ a = b := by
  cases a with
  | none =>
    cases b with
    | none => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
    | some _ => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
  | some x =>
    cases b with
    | none => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
    | some y =>
      simp only [core.option.Option.Insts.CoreCmpPartialEqOption.eq, Option.some.injEq]
      exact hEq x y

private theorem option_eq_tot {α : Type} (inst : core.cmp.PartialEq α α)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (a b : Option α) :
    ∃ r : Bool, core.option.Option.Insts.CoreCmpPartialEqOption.eq inst a b = ok r := by
  cases a with
  | none =>
    cases b with
    | none => exact ⟨true, by simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]⟩
    | some _ => exact ⟨false, by simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]⟩
  | some x =>
    cases b with
    | none => exact ⟨false, by simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]⟩
    | some y =>
      rcases hTot x y with ⟨r, hr⟩
      exact ⟨r, by simpa [core.option.Option.Insts.CoreCmpPartialEqOption.eq] using hr⟩

private theorem list_allM_total {α : Type} (f : α → Result Bool)
    (hTot : ∀ x, ∃ b, f x = ok b) : ∀ l : List α, ∃ r : Bool, List.allM f l = ok r
  | [] => ⟨true, rfl⟩
  | a :: t => by
    rcases hTot a with ⟨b, hb⟩
    rcases list_allM_total f hTot t with ⟨rt, hrt⟩
    cases b with
    | false => exact ⟨false, by simp [List.allM, hb, bind_tc_ok, pure_eq_ok]⟩
    | true => exact ⟨rt, by simp [List.allM, hb, hrt, bind_tc_ok]⟩

private theorem list_allM_eq_true_iff {α : Type} (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r) :
    ∀ (xs ys : List α), xs.length = ys.length →
      (List.allM (fun (p : α × α) => inst.eq p.1 p.2) (List.zip xs ys) = ok true ↔ xs = ys)
  | [], [], _ => by simp [pure_eq_ok]
  | x :: xs, y :: ys, hLen => by
    have hLen' : xs.length = ys.length := by simpa using hLen
    have ih := list_allM_eq_true_iff inst hEq hTot xs ys hLen'
    simp only [List.zip_cons_cons, List.allM]
    rcases hTot x y with ⟨b, hb⟩
    rw [hb, bind_tc_ok]
    cases b
    · simp only [pure_eq_ok]
      constructor
      · intro h; exact absurd (Result.ok_injective h) (by decide)
      · intro h
        have hxy : x = y := by injection h
        subst hxy
        have ht := (hEq x x).mpr rfl
        rw [ht] at hb
        exact absurd (Result.ok_injective hb) (by decide)
    · dsimp only
      rw [ih]
      constructor
      · intro htl
        have hxy : x = y := (hEq x y).mp hb
        subst hxy htl
        rfl
      · intro h
        injection h

private theorem vec_eq_iff {α : Type} (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (v1 v2 : alloc.vec.Vec α) :
    alloc.vec.partial_eq.PartialEqVec.eq inst v1 v2 = ok true ↔ v1 = v2 := by
  unfold alloc.vec.partial_eq.PartialEqVec.eq
  by_cases hLen : v1.length = v2.length
  · simp only [hLen, ↓reduceIte]
    have hL := list_allM_eq_true_iff inst hEq hTot v1.val v2.val (by simpa [alloc.vec.Vec.length] using hLen)
    rw [hL]
    constructor
    · intro hVal
      exact alloc.vec.Vec.ext v1 v2 hVal
    · intro h
      subst h
      rfl
  · simp only [hLen, ↓reduceIte]
    constructor
    · intro h; exact absurd (Result.ok_injective h) (by decide)
    · intro h; subst h; exact absurd rfl hLen

private theorem vec_eq_tot {α : Type} (inst : core.cmp.PartialEq α α)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (v1 v2 : alloc.vec.Vec α) :
    ∃ r : Bool, alloc.vec.partial_eq.PartialEqVec.eq inst v1 v2 = ok r := by
  unfold alloc.vec.partial_eq.PartialEqVec.eq
  by_cases hLen : v1.length = v2.length
  · simp only [hLen, ↓reduceIte]
    exact list_allM_total (fun (p : α × α) => inst.eq p.1 p.2) (fun p => hTot p.1 p.2)
      (List.zip v1.val v2.val)
  · exact ⟨false, by simp [hLen]⟩

private theorem endpoint_eq_iff (a b : Endpoint) :
    Endpoint.Insts.CoreCmpPartialEqEndpoint.eq a b = ok true ↔ a = b := by
  cases a with | mk a1 p1 pr1 po1 =>
  cases b with | mk a2 p2 pr2 po2 =>
  cases pr1 <;> cases pr2 <;>
    simp [Endpoint.Insts.CoreCmpPartialEqEndpoint.eq,
      Protocol.Insts.CoreCmpPartialEqProtocol.eq, Protocol.read_discriminant,
      alloc.string.String.Insts.CoreCmpPartialEqString.eq, bind_tc_ok]
  · by_cases hp : p1 = p2 <;> by_cases hpo : po1 = po2 <;> by_cases ha : a1 = a2 <;>
      simp [hp, hpo, ha, Result.ok.injEq]
  · by_cases hp : p1 = p2 <;> by_cases hpo : po1 = po2 <;> by_cases ha : a1 = a2 <;>
      simp [hp, hpo, ha, Result.ok.injEq]

private theorem endpoint_eq_tot (a b : Endpoint) :
    ∃ r, Endpoint.Insts.CoreCmpPartialEqEndpoint.eq a b = ok r := by
  cases a with | mk a1 p1 pr1 po1 =>
  cases b with | mk a2 p2 pr2 po2 =>
  unfold Endpoint.Insts.CoreCmpPartialEqEndpoint.eq
  cases pr1 <;> cases pr2 <;>
    simp only [Protocol.Insts.CoreCmpPartialEqProtocol.eq, Protocol.read_discriminant,
      alloc.string.String.Insts.CoreCmpPartialEqString.eq, bind_tc_ok] <;>
    (repeat (split <;> try exact ⟨_, rfl⟩))

private theorem ipv4_cidr_eq_iff (a b : Ipv4Cidr) :
    Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr.eq a b = ok true ↔ a = b := by
  cases a; cases b
  unfold Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr.eq
  split <;> simp_all [Result.ok.injEq]

private theorem ipv4_cidr_eq_tot (a b : Ipv4Cidr) :
    ∃ r, Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr.eq a b = ok r := by
  cases a; cases b
  unfold Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr.eq
  split <;> exact ⟨_, rfl⟩

private theorem network_policy_eq_iff (a b : NetworkPolicy) :
    NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq a b = ok true ↔ a = b := by
  unfold NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq
  cases a <;> cases b <;>
    simp only [NetworkPolicy.read_discriminant]
  · simp
  · simp
  · simp
  · simp
  · simp only [↓reduceIte]
    rw [vec_eq_iff Endpoint.Insts.CoreCmpPartialEqEndpoint endpoint_eq_iff endpoint_eq_tot]
    simp
  · simp
  · simp
  · simp
  · rename_i b1 v1 w1 b2 v2 w2
    simp only [↓reduceIte, core.cmp.impls.PartialEqBool.eq, bind_tc_ok]
    by_cases hb : b1 = b2
    · subst hb
      simp only [decide_true, ↓reduceIte]
      rw [eq_and_then_iff
        (vec_eq_tot Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_tot v1 v2)
        (vec_eq_iff Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_iff ipv4_cidr_eq_tot v1 v2)
        (vec_eq_iff Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_iff ipv4_cidr_eq_tot w1 w2)]
      simp
    · simp [hb]

private theorem network_policy_eq_tot (a b : NetworkPolicy) :
    ∃ r, NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq a b = ok r := by
  unfold NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq
  cases a <;> cases b <;>
    simp only [NetworkPolicy.read_discriminant]
  · exact ⟨true, rfl⟩
  · exact ⟨false, by simp⟩
  · exact ⟨false, by simp⟩
  · exact ⟨false, by simp⟩
  · simp only [↓reduceIte]
    exact vec_eq_tot Endpoint.Insts.CoreCmpPartialEqEndpoint endpoint_eq_tot _ _
  · exact ⟨false, by simp⟩
  · exact ⟨false, by simp⟩
  · exact ⟨false, by simp⟩
  · rename_i b1 v1 w1 b2 v2 w2
    simp only [↓reduceIte, core.cmp.impls.PartialEqBool.eq, bind_tc_ok]
    by_cases hb : b1 = b2
    · subst hb
      simp only [decide_true, ↓reduceIte]
      exact eq_and_then_tot _ _
        (vec_eq_tot Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_tot v1 v2)
        (vec_eq_tot Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_tot w1 w2)
    · exact ⟨false, by simp [hb]⟩

private theorem command_eq_refl (c : Command) :
    Command.Insts.CoreCmpPartialEqCommand.eq c c = ok true := by
  cases c <;>
    simp [Command.Insts.CoreCmpPartialEqCommand.eq, Command.read_discriminant,
      core.cmp.impls.PartialEqBool.eq, core.cmp.impls.PartialEqU64.eq,
      ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
      ids.VmId.Insts.CoreCmpPartialEqVmId.eq,
      ids.NetSlotId.Insts.CoreCmpPartialEqNetSlotId.eq,
      ids.FsId.Insts.CoreCmpPartialEqFsId.eq,
      ids.SnapshotId.Insts.CoreCmpPartialEqSnapshotId.eq,
      FilePolicyRef.Insts.CoreCmpPartialEqFilePolicyRef.eq,
      PolicyDigest.Insts.CoreCmpPartialEqPolicyDigest.eq,
      SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq,
      ManifestDigest.Insts.CoreCmpPartialEqManifestDigest.eq,
      lift, bind_tc_ok]
  · exact (option_eq_iff RestoreSource.Insts.CoreCmpPartialEqRestoreSource restore_source_eq_iff _ _).mpr rfl
  · exact (network_policy_eq_iff _ _).mpr rfl

private theorem ite_eq_tot {c : Prop} [Decidable c] (n : Result Bool)
    (hn : ∃ r, n = ok r) : ∃ r, (if c then n else ok false) = ok r := by
  by_cases hc : c
  · simp [hc, hn]
  · exact ⟨false, by simp [hc]⟩

private theorem partial_eq_bool_eq_tot (a b : Bool) :
    ∃ r, core.cmp.impls.PartialEqBool.eq a b = ok r :=
  ⟨_, rfl⟩

private theorem command_eq_tot (a b : Command) :
    ∃ r, Command.Insts.CoreCmpPartialEqCommand.eq a b = ok r := by
  unfold Command.Insts.CoreCmpPartialEqCommand.eq
  cases a <;> cases b <;>
    simp only [Command.read_discriminant] <;>
    split
  all_goals
    first
    | exact ⟨false, rfl⟩
    | (rename_i hDisc; exfalso; simp at hDisc)
    | (try simp only [core.cmp.impls.PartialEqU64.eq, lift, bind_tc_ok]
       repeat (first
         | apply eq_and_then_tot
         | apply ite_eq_tot
         | exact partial_eq_bool_eq_tot _ _
         | exact sandbox_id_eq_tot _ _
         | exact vm_id_eq_tot _ _
         | exact net_slot_id_eq_tot _ _
         | exact fs_id_eq_tot _ _
         | exact snapshot_id_eq_tot _ _
         | exact file_policy_ref_eq_tot _ _
         | exact snapshot_manifest_ref_eq_tot _ _
         | exact option_eq_tot RestoreSource.Insts.CoreCmpPartialEqRestoreSource restore_source_eq_tot _ _
         | exact network_policy_eq_tot _ _
         | exact ⟨_, rfl⟩)
       try (
         cases ‹NetworkPolicy› <;> cases ‹NetworkPolicy› <;>
         repeat (first
           | apply eq_and_then_tot
           | exact partial_eq_bool_eq_tot _ _
           | exact vec_eq_tot Endpoint.Insts.CoreCmpPartialEqEndpoint endpoint_eq_tot _ _
           | exact vec_eq_tot Ipv4Cidr.Insts.CoreCmpPartialEqIpv4Cidr ipv4_cidr_eq_tot _ _
           | exact ⟨_, rfl⟩)))

private theorem effect_id_eq_refl (id : EffectId) :
    EffectId.Insts.CoreCmpPartialEqEffectId.eq id id = ok true := by
  cases id with | mk log att =>
  cases log with | mk cmd =>
  simp [EffectId.Insts.CoreCmpPartialEqEffectId.eq,
    LogicalEffectId.Insts.CoreCmpPartialEqLogicalEffectId.eq,
    command_eq_refl, bind_tc_ok]

private theorem effect_id_eq_tot (a b : EffectId) :
    ∃ r, EffectId.Insts.CoreCmpPartialEqEffectId.eq a b = ok r := by
  cases a with | mk log1 att1 =>
  cases b with | mk log2 att2 =>
  cases log1 with | mk cmd1 =>
  cases log2 with | mk cmd2 =>
  unfold EffectId.Insts.CoreCmpPartialEqEffectId.eq
    LogicalEffectId.Insts.CoreCmpPartialEqLogicalEffectId.eq
  dsimp only
  rcases command_eq_tot cmd1 cmd2 with ⟨r, hr⟩
  rw [hr, bind_tc_ok]
  cases r
  · exact ⟨false, rfl⟩
  · by_cases ha : att1 = att2
    · exact ⟨true, by simp [ha]⟩
    · exact ⟨false, by simp [ha]⟩

/-! ### Store lemmas (`get`, `contains_key`, `put` -> `get`) -/

private theorem store_get_ok {K V : Type}
    (inst : core.cmp.PartialEq K K)
    (hEqTot : ∀ a b : K, ∃ r : Bool, inst.eq a b = ok r)
    (s : store.Store K V) (key : K) :
    ∃ o, store.Store.get inst s key = ok o := by
  unfold store.Store.get store.Store.get_loop
  have hSpec :
      loop (fun index1 => store.Store.get_loop.body inst s key index1) 0#usize ⦃ fun _ => True ⦄ := by
    refine loop.spec_decr_nat
      (measure := fun idx : Std.Usize => (alloc.vec.Vec.len s.entries).val - idx.val)
      (inv := fun idx : Std.Usize => idx.val ≤ (alloc.vec.Vec.len s.entries).val)
      (post := fun _ => True)
      _ 0#usize ?_ (Nat.zero_le _)
    intro idx hInv
    unfold store.Store.get_loop.body
    by_cases hLt : idx < alloc.vec.Vec.len s.entries
    · rw [if_pos hLt]
      have hLtVal : idx.val < s.entries.length := by simpa [alloc.vec.Vec.len_val] using hLt
      have hIdxSpec :
          WP.spec
            (alloc.vec.Vec.index (core.slice.index.SliceIndexUsizeSlice (K × V)) s.entries idx)
            (fun x => x = s.entries.val[idx.val]) := by
        rw [alloc.vec.Vec.index_slice_index]
        exact alloc.vec.Vec.index_usize_spec s.entries idx hLtVal
      rcases wp_spec_exists hIdxSpec with ⟨⟨k0, v0⟩, hIdxEq, _⟩
      rw [hIdxEq, bind_tc_ok]
      rcases hEqTot k0 key with ⟨bEq, hbEq⟩
      change
        (do
          let b ← inst.eq k0 key
          if b = true then ok (ControlFlow.done (some v0))
          else do
            let index1 ← idx + 1#usize
            ok (ControlFlow.cont index1)) ⦃ _ ⦄
      rw [hbEq, bind_tc_ok]
      cases bEq
      · simp only [Bool.false_eq_true, ↓reduceIte]
        have hLenLe : s.entries.length ≤ Usize.max := alloc.vec.Vec.property s.entries
        have hOne : (1#usize).val = 1 := by simp
        have hAddBound : idx.val + (1#usize).val ≤ UScalar.max UScalarTy.Usize := by
          simp only [Usize.max, UScalar.max, Usize.numBits] at hLenLe ⊢
          omega
        rcases wp_spec_exists (UScalar.add_spec (x := idx) (y := 1#usize) hAddBound) with
          ⟨idx1, hAddEq, hAddVal⟩
        have hAddEq' : idx + 1#usize = ok idx1 := hAddEq
        rw [hAddEq', bind_tc_ok]
        refine WP.spec.ret ⟨?_, ?_⟩ <;>
          (have hIdx1Val : idx1.val = idx.val + 1 := by simpa using hAddVal;
           simp only [alloc.vec.Vec.len_val]; omega)
      · simp only [↓reduceIte]
        exact WP.spec.ret trivial
    · rw [if_neg hLt]
      exact WP.spec.ret trivial
  rcases wp_spec_exists hSpec with ⟨o, ho, _⟩
  exact ⟨o, ho⟩

private theorem store_contains_key_iff {K V : Type}
    (inst : core.cmp.PartialEq K K)
    (hEqTot : ∀ a b : K, ∃ r : Bool, inst.eq a b = ok r)
    (s : store.Store K V) (key : K) :
    (store.Store.contains_key inst s key = ok true ↔
      ∃ v, store.Store.get inst s key = ok (some v)) ∧
    (store.Store.contains_key inst s key = ok false ↔
      store.Store.get inst s key = ok none) := by
  unfold store.Store.contains_key
  rcases store_get_ok inst hEqTot s key with ⟨o, ho⟩
  rw [ho, bind_tc_ok]
  cases o <;> simp [core.option.Option.is_some]

private theorem store_get_loop_hit_at {K V : Type}
    (inst : core.cmp.PartialEq K K)
    (entries : alloc.vec.Vec (K × V))
    (k : K) (v : V) (idx : Nat)
    (hBound : idx < entries.val.length)
    (hBefore : ∀ j : Nat, j < idx → ∃ p, entries.val[j]? = some p ∧ inst.eq p.1 k = ok false)
    (hAt : ∃ k0, entries.val[idx]? = some (k0, v) ∧ inst.eq k0 k = ok true) :
    store.Store.get_loop inst { entries := entries } k 0#usize = ok (some v) := by
  suffices hGen : ∀ (fuel : Nat) (i : Std.Usize),
      i.val ≤ idx →
      idx - i.val = fuel →
      store.Store.get_loop inst { entries := entries } k i = ok (some v) from
    hGen idx 0#usize (Nat.zero_le _) (by simp)
  intro fuel
  induction fuel with
  | zero =>
    intro i hLe hDiff
    have hIEq : i.val = idx := by omega
    unfold store.Store.get_loop
    unfold loop
    unfold store.Store.get_loop.body
    have hLtVal : i.val < entries.length := by simpa [alloc.vec.Vec.length] using hIEq ▸ hBound
    have hLt : i < alloc.vec.Vec.len entries := by
      have hLen : (alloc.vec.Vec.len entries).val = entries.length := alloc.vec.Vec.len_val entries
      scalar_tac
    rw [if_pos hLt]
    have hIdxSpec :
        WP.spec
          (alloc.vec.Vec.index (core.slice.index.SliceIndexUsizeSlice (K × V)) entries i)
          (fun x => x = entries.val[i.val]) := by
      rw [alloc.vec.Vec.index_slice_index]
      exact alloc.vec.Vec.index_usize_spec entries i hLtVal
    rcases wp_spec_exists hIdxSpec with ⟨⟨k0, v0⟩, hIdxEq, hIdxVal⟩
    rw [hIdxEq, bind_tc_ok]
    rcases hAt with ⟨kAt, hAtEq, hEqAt⟩
    have hPair : (k0, v0) = (kAt, v) := by
      have h1 : entries.val[i.val]? = some (k0, v0) := by
        rw [List.getElem?_eq_getElem hLtVal]
        exact congrArg some hIdxVal.symm
      rw [hIEq, hAtEq] at h1
      exact Option.some.inj h1.symm
    cases hPair
    change (do
      let b ← inst.eq k0 k
      if b = true then ok (ControlFlow.done (some v))
      else do
        let index1 ← i + 1#usize
        ok (ControlFlow.cont index1)) >>= _ = ok (some v)
    simp [hEqAt, bind_tc_ok]
  | succ fuel ih =>
    intro i hLe hDiff
    have hILt : i.val < idx := by omega
    unfold store.Store.get_loop
    unfold loop
    unfold store.Store.get_loop.body
    have hLtVal : i.val < entries.length := by
      have : i.val < entries.val.length := Nat.lt_trans hILt hBound
      simpa [alloc.vec.Vec.length] using this
    have hLt : i < alloc.vec.Vec.len entries := by
      have hLen : (alloc.vec.Vec.len entries).val = entries.length := alloc.vec.Vec.len_val entries
      scalar_tac
    rw [if_pos hLt]
    have hIdxSpec :
        WP.spec
          (alloc.vec.Vec.index (core.slice.index.SliceIndexUsizeSlice (K × V)) entries i)
          (fun x => x = entries.val[i.val]) := by
      rw [alloc.vec.Vec.index_slice_index]
      exact alloc.vec.Vec.index_usize_spec entries i hLtVal
    rcases wp_spec_exists hIdxSpec with ⟨⟨k0, v0⟩, hIdxEq, hIdxVal⟩
    rw [hIdxEq, bind_tc_ok]
    rcases hBefore i.val hILt with ⟨p, hpEq, hpFalse⟩
    have hP : p = (k0, v0) := by
      have h1 : entries.val[i.val]? = some (k0, v0) := by
        rw [List.getElem?_eq_getElem hLtVal]
        exact congrArg some hIdxVal.symm
      rw [h1] at hpEq
      exact Option.some.inj hpEq.symm
    subst hP
    have hLenLe : entries.length ≤ Usize.max := alloc.vec.Vec.property entries
    have hOne : (1#usize).val = 1 := by simp
    have hAddBound : i.val + (1#usize).val ≤ UScalar.max UScalarTy.Usize := by
      simp only [Usize.max, UScalar.max, Usize.numBits] at hLenLe ⊢
      omega
    rcases wp_spec_exists (UScalar.add_spec (x := i) (y := 1#usize) hAddBound) with
      ⟨i1, hAddEq, hAddVal⟩
    have hI1Val : i1.val = i.val + 1 := by simpa using hAddVal
    have hAddEq' : i + 1#usize = ok i1 := hAddEq
    change (do
      let b ← inst.eq k0 k
      if b = true then ok (ControlFlow.done (some v0))
      else do
        let index1 ← i + 1#usize
        ok (ControlFlow.cont index1)) >>= _ = ok (some v)
    simp only [hpFalse, Bool.false_eq_true, ↓reduceIte, hAddEq', bind_tc_ok]
    exact ih i1 (by omega) (by omega)

private theorem store_put_get_self {K V : Type}
    (inst : core.cmp.PartialEq K K)
    (hRefl : ∀ k : K, inst.eq k k = ok true)
    (s s' : store.Store K V) (k : K) (v : V)
    (hPut : store.Store.put inst s k v = ok s') :
    store.Store.get inst s' k = ok (some v) := by
  unfold store.Store.put at hPut
  rcases bind_eq_ok hPut with ⟨vec', hLoop, hMk⟩
  have hS' : s' = { entries := vec' } := (Result.ok_injective hMk).symm
  subst hS'
  unfold store.Store.get
  suffices hGen : ∀ (fuel : Nat) (idx : Std.Usize),
      idx.val ≤ s.entries.val.length →
      s.entries.val.length - idx.val = fuel →
      (∀ j : Nat, j < idx.val → ∃ p, s.entries.val[j]? = some p ∧ inst.eq p.1 k = ok false) →
      store.Store.put_loop inst s k v idx = ok vec' →
      store.Store.get_loop inst { entries := vec' } k 0#usize = ok (some v) from
    hGen s.entries.val.length 0#usize (Nat.zero_le _) (by simp)
      (fun _ h => absurd h (Nat.not_lt_zero _)) hLoop
  intro fuel
  induction fuel with
  | zero =>
    intro idx hLe hDiff hBefore hL
    have hEqLen : idx.val = s.entries.val.length := by omega
    unfold store.Store.put_loop loop store.Store.put_loop.body at hL
    have hNotLt : ¬ (idx < alloc.vec.Vec.len s.entries) := by
      simp [hEqLen]
    rw [if_neg hNotLt] at hL
    rcases bind_eq_ok hL with ⟨cf, hBody, hDone⟩
    rcases bind_eq_ok hBody with ⟨vecP, hPush, hCf⟩
    have hCfEq : ControlFlow.done vecP = cf := Result.ok_injective hCf
    subst hCfEq
    have hDoneEq : vecP = vec' := Result.ok_injective hDone
    subst hDoneEq
    have hPushVal : vecP.val = s.entries.val ++ [(k, v)] := by
      have hPush' : alloc.vec.Vec.push s.entries (k, v) = ok vecP := hPush
      unfold alloc.vec.Vec.push at hPush'
      dsimp only at hPush'
      by_cases hC : ((s.entries.val.length + 1 ≤ U32.max || s.entries.val.length + 1 ≤ Usize.max) = true)
      · rw [dif_pos hC] at hPush'
        have hEq := Result.ok_injective hPush'
        rw [← hEq]
        simp [List.concat_eq_append]
      · rw [dif_neg hC] at hPush'
        exact absurd hPush' (by simp [fail])
    apply store_get_loop_hit_at inst vecP k v s.entries.val.length
    · rw [hPushVal]; simp
    · intro j hj
      rcases hBefore j (hEqLen ▸ hj) with ⟨p, hpEq, hpFalse⟩
      refine ⟨p, ?_, hpFalse⟩
      rw [hPushVal, List.getElem?_append_left hj]
      exact hpEq
    · refine ⟨k, ?_, hRefl k⟩
      rw [hPushVal, List.getElem?_append_right (Nat.le_refl _)]
      simp
  | succ fuel ih =>
    intro idx hLe hDiff hBefore hL
    have hLtVal : idx.val < s.entries.val.length := by omega
    unfold store.Store.put_loop loop store.Store.put_loop.body at hL
    have hLt : idx < alloc.vec.Vec.len s.entries := by
      have hLen : (alloc.vec.Vec.len s.entries).val = s.entries.length := alloc.vec.Vec.len_val s.entries
      scalar_tac
    rw [if_pos hLt] at hL
    rcases bind_eq_ok hL with ⟨cf, hBody, hContLoop⟩
    rcases bind_eq_ok hBody with ⟨⟨p0, p1⟩, hIdx, hL1⟩
    have hIdxSpec :
        WP.spec
          (alloc.vec.Vec.index (core.slice.index.SliceIndexUsizeSlice (K × V)) s.entries idx)
          (fun x => x = s.entries.val[idx.val]) := by
      rw [alloc.vec.Vec.index_slice_index]
      exact alloc.vec.Vec.index_usize_spec s.entries idx hLtVal
    rcases wp_spec_exists hIdxSpec with ⟨⟨k0, v0⟩, hIdxEq, hIdxVal⟩
    rw [hIdxEq] at hIdx
    have hPair : (p0, p1) = (k0, v0) := (Result.ok_injective hIdx).symm
    cases hPair
    rcases bind_eq_ok hL1 with ⟨b, hb, hL2⟩
    cases b
    · simp only [Bool.false_eq_true, ↓reduceIte] at hL2
      rcases bind_eq_ok hL2 with ⟨idx1, hAdd, hCf⟩
      have hCfEq : ControlFlow.cont idx1 = cf := Result.ok_injective hCf
      subst hCfEq
      have hCont : store.Store.put_loop inst s k v idx1 = ok vec' := hContLoop
      have hLenLe : s.entries.val.length ≤ Usize.max := alloc.vec.Vec.property s.entries
      have hOne : (1#usize).val = 1 := by simp
      have hAddBound : idx.val + (1#usize).val ≤ UScalar.max UScalarTy.Usize := by
        simp only [Usize.max, UScalar.max, Usize.numBits] at hLenLe ⊢
        omega
      rcases wp_spec_exists (UScalar.add_spec (x := idx) (y := 1#usize) hAddBound) with
        ⟨idx1', hAdd', hIdx1Val⟩
      have hAdd'' : idx + 1#usize = ok idx1' := hAdd'
      rw [hAdd''] at hAdd
      have hEqIdx1 : idx1' = idx1 := Result.ok_injective hAdd
      subst hEqIdx1
      have hI1Val : idx1'.val = idx.val + 1 := by simpa using hIdx1Val
      have hBefore' : ∀ j : Nat, j < idx1'.val →
          ∃ p, s.entries.val[j]? = some p ∧ inst.eq p.1 k = ok false := by
        intro j hj
        by_cases hjLt : j < idx.val
        · exact hBefore j hjLt
        · have hjEq : j = idx.val := by omega
          subst hjEq
          refine ⟨(p0, p1), ?_, hb⟩
          rw [List.getElem?_eq_getElem hLtVal]
          exact congrArg some hIdxVal.symm
      exact ih idx1' (by omega) (by omega) hBefore' hCont
    · simp only [↓reduceIte] at hL2
      rcases bind_eq_ok hL2 with ⟨⟨⟨t1, t1'⟩, back⟩, hIm, hCf⟩
      have hCfEq : ControlFlow.done (back (t1, v)) = cf := Result.ok_injective hCf
      subst hCfEq
      have hDone : ok (back (t1, v)) = ok vec' := hContLoop
      have hImSpec :
          WP.spec
            (alloc.vec.Vec.index_mut (core.slice.index.SliceIndexUsizeSlice (K × V)) s.entries idx)
            (fun r => r.1 = s.entries.val[idx.val] ∧
              r.2 = alloc.vec.Vec.set s.entries idx) := by
        rw [alloc.vec.Vec.index_mut_slice_index]
        exact alloc.vec.Vec.index_mut_usize_spec s.entries idx hLtVal
      rcases wp_spec_exists hImSpec with ⟨⟨⟨t1x, t1y⟩, backX⟩, hImEq, hXVal, hBackFun⟩
      rw [hImEq] at hIm
      have hImInj := Result.ok_injective hIm
      have hT1Eq : t1x = t1 := congrArg Prod.fst (congrArg Prod.fst hImInj)
      have hBackEq : backX = back := congrArg Prod.snd hImInj
      subst hBackEq
      have hVecEq : backX (t1, v) = vec' := Result.ok_injective hDone
      dsimp only at hBackFun
      rw [hBackFun] at hVecEq
      subst hVecEq
      apply store_get_loop_hit_at inst (alloc.vec.Vec.set s.entries idx (t1, v)) k v idx.val
      · simp [alloc.vec.Vec.set_val_eq, hLtVal]
      · intro j hj
        rcases hBefore j hj with ⟨p, hpEq, hpFalse⟩
        refine ⟨p, ?_, hpFalse⟩
        rw [alloc.vec.Vec.set_val_eq]
        have hjNe : idx.val ≠ j := Nat.ne_of_gt hj
        rw [List.getElem?_set_ne hjNe]
        exact hpEq
      · refine ⟨t1, ?_, ?_⟩
        · rw [alloc.vec.Vec.set_val_eq, List.getElem?_set_self hLtVal]
        · have hXEq : (t1x, t1y) = (p0, p1) := by
            dsimp only at hXVal
            exact hXVal.trans hIdxVal.symm
          have ht1k0 : t1x = p0 := congrArg Prod.fst hXEq
          rw [← hT1Eq, ht1k0]
          exact hb

/-! ### Clone identity & store preservation helpers -/

private theorem slice_clone_eq {T : Type} {cl : T → Result T} (s : Slice T)
    (hCl : ∀ x, cl x = ok x) :
    Slice.clone cl s = ok s := by
  have h := wp_spec_exists (Slice.clone_spec (s := s) (clone := cl) (fun x _ => by rw [hCl]))
  rcases h with ⟨s', hs', hEq⟩
  rw [hs', hEq]

private theorem vec_clone_eq {T : Type} (inst : core.clone.Clone T) (v : alloc.vec.Vec T)
    (hCl : ∀ x, inst.clone x = ok x) :
    alloc.vec.CloneVec.clone inst v = ok v := by
  unfold alloc.vec.CloneVec.clone
  cases v with
  | mk slice => simp only [slice_clone_eq slice hCl, bind_tc_ok]

private theorem store_clone_eq {K V : Type}
    (instK : core.clone.Clone K) (instV : core.clone.Clone V)
    (s : store.Store K V) :
    store.Store.Insts.CoreCloneClone.clone instK instV s = ok s := by
  unfold store.Store.Insts.CoreCloneClone.clone
  have h := vec_clone_eq (BuiltinClone (K × V)) s.entries (fun _ => rfl)
  cases s with
  | mk entries => simp only [h, bind_tc_ok]

private theorem option_clone_eq {T : Type} (inst : core.clone.Clone T) (o : Option T)
    (hCl : ∀ x, inst.clone x = ok x) :
    core.option.Option.Insts.CoreCloneClone.clone inst o = ok o := by
  unfold core.option.Option.Insts.CoreCloneClone.clone
  cases o with
  | none => rfl
  | some x => simp [hCl, bind_tc_ok]

private theorem endpoint_clone_eq (e : Endpoint) :
    Endpoint.Insts.CoreCloneClone.clone e = ok e := by
  unfold Endpoint.Insts.CoreCloneClone.clone
  cases e with
  | mk addr plen prot port =>
    cases prot <;>
      simp [alloc.string.String.Insts.CoreCloneClone.clone,
        core.clone.impls.CloneU64.clone,
        Protocol.Insts.CoreCloneClone.clone, lift, bind_tc_ok]

private theorem network_policy_clone_eq (p : NetworkPolicy) :
    NetworkPolicy.Insts.CoreCloneClone.clone p = ok p := by
  unfold NetworkPolicy.Insts.CoreCloneClone.clone
  cases p with
  | DenyAll => rfl
  | StaticAllowlist v =>
    have hv := vec_clone_eq Endpoint.Insts.CoreCloneClone v endpoint_clone_eq
    simp [hv, bind_tc_ok]
  | Ipv4 b v1 v2 =>
    have hv1 := vec_clone_eq Ipv4Cidr.Insts.CoreCloneClone v1 (fun _ => rfl)
    have hv2 := vec_clone_eq Ipv4Cidr.Insts.CoreCloneClone v2 (fun _ => rfl)
    simp [core.clone.impls.CloneBool.clone, hv1, hv2, lift, bind_tc_ok]

private theorem command_clone_eq (c : Command) :
    Command.Insts.CoreCloneClone.clone c = ok c := by
  unfold Command.Insts.CoreCloneClone.clone
  cases c with
  | InstallFence sb ep term =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone, core.clone.impls.CloneBool.clone, lift, bind_tc_ok]
  | PrepareVm sb ep gen vm sl src =>
    have hs := option_clone_eq RestoreSource.Insts.CoreCloneClone src (fun _ => rfl)
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone,
      ids.NetSlotId.Insts.CoreCloneClone.clone,
      hs, lift, bind_tc_ok]
  | ConfigureNetwork sb ep gen vm sl pol =>
    have hp := network_policy_clone_eq pol
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone,
      ids.NetSlotId.Insts.CoreCloneClone.clone,
      hp, lift, bind_tc_ok]
  | ActivateVm sb ep gen vm =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | FreezeVm sb ep gen vm =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | ApplyFilePolicy sb ep gen ws fp =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.FsId.Insts.CoreCloneClone.clone,
      FilePolicyRef.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | SealSnapshot sb ep gen vm ws sn man =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone,
      ids.FsId.Insts.CoreCloneClone.clone,
      ids.SnapshotId.Insts.CoreCloneClone.clone,
      SnapshotManifestRef.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | CommitSnapshot sb ep gen sn man =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.SnapshotId.Insts.CoreCloneClone.clone,
      SnapshotManifestRef.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | StopVm sb ep gen vm =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | AbortPrepare sb ep gen vm sl =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone,
      ids.NetSlotId.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | CleanupVm sb gen vm =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.VmId.Insts.CoreCloneClone.clone, lift, bind_tc_ok]
  | CleanupSlot sb gen sl =>
    simp [ids.SandboxId.Insts.CoreCloneClone.clone,
      core.clone.impls.CloneU64.clone,
      ids.NetSlotId.Insts.CoreCloneClone.clone, lift, bind_tc_ok]

private theorem logical_effect_id_clone_eq (l : LogicalEffectId) :
    LogicalEffectId.Insts.CoreCloneClone.clone l = ok l := by
  cases l with | mk cmd =>
  simp [LogicalEffectId.Insts.CoreCloneClone.clone, command_clone_eq, bind_tc_ok]

private theorem effect_id_clone_eq (id : EffectId) :
    EffectId.Insts.CoreCloneClone.clone id = ok id := by
  cases id with | mk log att =>
  simp [EffectId.Insts.CoreCloneClone.clone, logical_effect_id_clone_eq,
    core.clone.impls.CloneU64.clone, lift, bind_tc_ok]

private theorem window_state_clone_eq (w : maintenance.windows.WindowState) :
    maintenance.windows.WindowState.Insts.CoreCloneClone.clone w = ok w := by
  unfold maintenance.windows.WindowState.Insts.CoreCloneClone.clone
  cases w with
  | mk wl it tf op =>
    have hwl : maintenance.windows.WindowLimits.Insts.CoreCloneClone.clone wl = ok wl := rfl
    have hit := option_clone_eq core.clone.CloneU64 it (fun _ => rfl)
    have hop := vec_clone_eq maintenance.windows.WindowRecord.Insts.CoreCloneClone op (fun _ => rfl)
    simp [hwl, hit, hop, core.clone.impls.CloneU64.clone, lift, bind_tc_ok]

private theorem maintenance_state_clone_eq (m : maintenance.MaintenanceState) :
    maintenance.MaintenanceState.Insts.CoreCloneClone.clone m = ok m := by
  unfold maintenance.MaintenanceState.Insts.CoreCloneClone.clone
  cases m with
  | mk sf wf ret tf mrr mhs sl win =>
    have hsf := option_clone_eq core.clone.CloneU64 sf (fun _ => rfl)
    have hwf := option_clone_eq core.clone.CloneU64 wf (fun _ => rfl)
    have hret := store_clone_eq OperationKey.Insts.CoreCloneClone
      maintenance.retirement.RetainedOperation.Insts.CoreCloneClone ret
    have hsl := store_clone_eq maintenance.slots.HostSlotId.Insts.CoreCloneClone
      maintenance.slots.HostSlotRecord.Insts.CoreCloneClone sl
    have hwin := window_state_clone_eq win
    simp [hsf, hwf, hret, hsl, hwin, core.clone.impls.CloneU64.clone, lift, bind_tc_ok]

private theorem world_clone_eq (w : World) :
    World.Insts.CoreCloneClone.clone w = ok w := by
  unfold World.Insts.CoreCloneClone.clone
  cases w with
  | mk maint sb vms fs snaps slots afp wf ops plans ridx leff ekeys eff nvm nsl nsn nmd inf cup =>
    have hm := option_clone_eq maintenance.MaintenanceState.Insts.CoreCloneClone maint
      maintenance_state_clone_eq
    have hek := vec_clone_eq EffectId.Insts.CoreCloneClone ekeys effect_id_clone_eq
    have hinf := vec_clone_eq EffectId.Insts.CoreCloneClone inf effect_id_clone_eq
    simp [hm, store_clone_eq, hek, hinf,
      core.clone.impls.CloneU64.clone, core.clone.impls.CloneBool.clone, lift, bind_tc_ok]

private theorem commit_effect_sandboxes (world next : World) (cmd : Command)
    (h : transition.commit_effect world cmd = ok next) :
    next.sandboxes = world.sandboxes := by
  unfold transition.commit_effect at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨b, _, h⟩
  cases b
  · simp only [Bool.false_eq_true, ↓reduceIte] at h
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rcases bind_eq_ok h with ⟨_, _, h⟩
    rcases bind_eq_ok h with ⟨b1, _, h⟩
    cases b1
    · simp only [Bool.false_eq_true, ↓reduceIte] at h
      rcases bind_eq_ok h with ⟨_, _, h⟩
      rcases bind_eq_ok h with ⟨_, _, h⟩
      rw [← Result.ok_injective h]
    · simp only [↓reduceIte] at h
      rw [← Result.ok_injective h]
  · simp only [↓reduceIte] at h
    rw [← Result.ok_injective h]

private theorem enqueue_sandboxes (world next : World) (cmd : Command)
    (h : transition.enqueue world cmd = ok next) :
    next.sandboxes = world.sandboxes := by
  unfold transition.enqueue at h
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rcases bind_eq_ok h with ⟨w1, hw1, h⟩
  rcases bind_eq_ok h with ⟨_, _, h⟩
  rw [← Result.ok_injective h]
  exact commit_effect_sandboxes world w1 cmd hw1

/-! ### Store get_copy & effect_succeeded_check totality -/

private theorem store_get_copy_eq_get {K V : Type}
    (instEq : core.cmp.PartialEq K K) (instCopy : core.marker.Copy V)
    (s : store.Store K V) (key : K) :
    store.Store.get_copy instEq instCopy s key = store.Store.get instEq s key := by
  unfold store.Store.get_copy store.Store.get
  unfold store.Store.get_copy_loop store.Store.get_loop
  have hBody :
      (fun index1 => store.Store.get_copy_loop.body instEq s key index1) =
        (fun index1 => store.Store.get_loop.body instEq s key index1) := by
    funext idx
    rfl
  rw [hBody]

private theorem store_get_copy_ok {K V : Type}
    (instEq : core.cmp.PartialEq K K) (instCopy : core.marker.Copy V)
    (hEqTot : ∀ a b : K, ∃ r : Bool, instEq.eq a b = ok r)
    (s : store.Store K V) (key : K) :
    ∃ o, store.Store.get_copy instEq instCopy s key = ok o := by
  rw [store_get_copy_eq_get]
  exact store_get_ok instEq hEqTot s key

private theorem effect_succeeded_check_tot (world : World) (cmd : Command) :
    ∃ b, effect_succeeded_check world cmd = ok b := by
  unfold effect_succeeded_check
  rw [command_clone_eq, bind_tc_ok]
  rcases store_get_copy_ok LogicalEffectId.Insts.CoreCmpPartialEqLogicalEffectId
    LogicalEffectRecord.Insts.CoreMarkerCopy
    (fun a b => command_eq_tot a.command b.command)
    world.logical_effects { command := cmd } with ⟨o, ho⟩
  rw [ho, bind_tc_ok]
  rcases store_get_ok EffectId.Insts.CoreCmpPartialEqEffectId effect_id_eq_tot
    world.effects { logical := { command := cmd }, attempt := match o with | none => 0#u64 | some r => r.current_attempt } with ⟨o1, ho1⟩
  cases o with
  | none =>
    simp only [bind_tc_ok] at ho1 ⊢
    rw [ho1, bind_tc_ok]
    cases o1 with
    | none => exact ⟨false, rfl⟩
    | some es =>
      cases es with
      | Acknowledged eo => cases eo <;> exact ⟨_, rfl⟩
      | _ => exact ⟨false, rfl⟩
  | some record =>
    simp only [bind_tc_ok] at ho1 ⊢
    rw [ho1, bind_tc_ok]
    cases o1 with
    | none => exact ⟨false, rfl⟩
    | some es =>
      cases es with
      | Acknowledged eo => cases eo <;> exact ⟨_, rfl⟩
      | _ => exact ⟨false, rfl⟩

private theorem is_startup_command_tot (cmd : Command) :
    ∃ b, is_startup_command cmd = ok b := by
  cases cmd with
  | InstallFence _ _ b => cases b <;> exact ⟨_, rfl⟩
  | _ => exact ⟨_, rfl⟩

private theorem startup_dispatch_revoked_tot (world : World) (cmd : Command) :
    ∃ b, startup_dispatch_revoked world cmd = ok b := by
  unfold startup_dispatch_revoked
  rcases is_startup_command_tot cmd with ⟨b, hb⟩
  rw [hb, bind_tc_ok]
  cases b
  · exact ⟨false, rfl⟩
  · simp only [↓reduceIte]
    have hSb : ∃ sb, Command.sandbox cmd = ok sb := by cases cmd <;> exact ⟨_, rfl⟩
    rcases hSb with ⟨sb, hsb⟩
    rw [hsb, bind_tc_ok]
    unfold World.sandbox_record
    rcases store_get_ok SandboxId.Insts.CoreCmpPartialEqSandboxId sandbox_id_eq_tot
      world.sandboxes sb with ⟨o, ho⟩
    rw [ho, bind_tc_ok]
    cases o with
    | none => exact ⟨false, rfl⟩
    | some rec => exact ⟨rec.terminal, rfl⟩

/-! ### 1-6: Effect proofs -/

@[qedup.proof of := CommandResultPresentIff]
theorem command_result_present_iff_ok : CommandResultPresentIff := by
  intro world command
  unfold command_result_present
  cases command <;> dsimp only
  case InstallFence sandbox epoch term =>
    rcases store_get_ok SandboxId.Insts.CoreCmpPartialEqSandboxId sandbox_id_eq_tot
      world.worker_fences sandbox with ⟨o, ho⟩
    rw [ho, bind_tc_ok]
    cases o with
    | none => simp
    | some fence =>
      simp only [Result.ok.injEq, Option.some.injEq, exists_eq_left']
      by_cases hLe : epoch ≤ fence.epoch
      · have hLe' : epoch.val ≤ fence.epoch.val := hLe
        simp only [hLe, ↓reduceIte]
        cases term <;> cases hFt : fence.terminal <;> simp [Result.ok.injEq]
      · simp only [hLe, ↓reduceIte, Result.ok.injEq]
        constructor
        · intro h; cases h
        · rintro ⟨h1, _⟩; exact False.elim h1
  case PrepareVm sandbox _ generation vm slot _ =>
    rcases store_get_ok VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_tot world.vms vm with ⟨ovm, hovm⟩
    rcases store_get_ok NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_tot
      world.net_slots slot with ⟨osl, hosl⟩
    rw [hovm, bind_tc_ok, hosl, bind_tc_ok]
    cases ovm with
    | none => simp
    | some vmRec =>
      cases osl with
      | none => simp
      | some slotRec =>
        simp only [Result.ok.injEq]
        by_cases hSb1 : vmRec.sandbox = sandbox
        · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq vmRec.sandbox sandbox = ok true :=
            (sandbox_id_eq_iff _ _).mpr hSb1
          simp only [hb, bind_tc_ok, ↓reduceIte]
          by_cases hGen1 : vmRec.generation = generation
          · simp only [hGen1, ↓reduceIte]
            by_cases hSt : vmRec.status ≠ VmStatus.Reclaimed
            · have hb1 : core.cmp.PartialEq.ne.trait_default
                VmStatus.Insts.CoreCmpPartialEqVmStatus vmRec.status VmStatus.Reclaimed = ok true :=
                (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr hSt
              simp only [hb1, bind_tc_ok, ↓reduceIte]
              by_cases hSb2 : slotRec.sandbox = sandbox
              · have hb2 : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq slotRec.sandbox sandbox = ok true :=
                  (sandbox_id_eq_iff _ _).mpr hSb2
                simp only [hb2, bind_tc_ok, ↓reduceIte]
                by_cases hGen2 : slotRec.generation = generation
                · simp only [hGen2, ↓reduceIte]
                  by_cases hVm : slotRec.vm = vm
                  · have hb3 : ids.VmId.Insts.CoreCmpPartialEqVmId.eq slotRec.vm vm = ok true :=
                      (vm_id_eq_iff _ _).mpr hVm
                    simp only [hb3, bind_tc_ok, ↓reduceIte]
                    cases hRecl : slotRec.reclaimed <;> simp [hRecl, hSb1, hGen1, hSt, hSb2, hGen2, hVm]
                  · have hb3 : ids.VmId.Insts.CoreCmpPartialEqVmId.eq slotRec.vm vm = ok false := by
                      rcases vm_id_eq_tot slotRec.vm vm with ⟨r, hr⟩
                      cases r
                      · exact hr
                      · exact absurd ((vm_id_eq_iff _ _).mp hr) hVm
                    simp [hb3, bind_tc_ok, hVm]
                · simp [hGen2]
              · have hb2 : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq slotRec.sandbox sandbox = ok false := by
                  rcases sandbox_id_eq_tot slotRec.sandbox sandbox with ⟨r, hr⟩
                  cases r
                  · exact hr
                  · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb2
                simp [hb2, bind_tc_ok, hSb2]
            · have hb1 : core.cmp.PartialEq.ne.trait_default
                VmStatus.Insts.CoreCmpPartialEqVmStatus vmRec.status VmStatus.Reclaimed = ok false :=
                (partial_eq_ne_eq_false_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (not_not.mp hSt)
              simp [hb1, bind_tc_ok, hSt]
          · simp [hGen1]
        · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq vmRec.sandbox sandbox = ok false := by
            rcases sandbox_id_eq_tot vmRec.sandbox sandbox with ⟨r, hr⟩
            cases r
            · exact hr
            · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb1
          simp [hb, bind_tc_ok, hSb1]
  case ConfigureNetwork sandbox _ generation vm slot policy =>
    rcases store_get_ok NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_tot
      world.net_slots slot with ⟨osl, hosl⟩
    rw [hosl, bind_tc_ok]
    cases osl with
    | none => simp
    | some rec =>
      simp only [Result.ok.injEq, Option.some.injEq, exists_eq_left']
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hGen : rec.generation = generation
        · simp only [hGen, ↓reduceIte]
          by_cases hVm : rec.vm = vm
          · simp only [(vm_id_eq_iff _ _).mpr hVm, bind_tc_ok, ↓reduceIte]
            by_cases hPol : rec.policy = policy
            · have hb2 : NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq rec.policy policy = ok true :=
                (network_policy_eq_iff _ _).mpr hPol
              simp only [hb2, bind_tc_ok, ↓reduceIte, Result.ok.injEq]
              cases rec.configured <;> simp [hSb, hVm, hPol]
            · have hb2 : NetworkPolicy.Insts.CoreCmpPartialEqNetworkPolicy.eq rec.policy policy = ok false := by
                rcases network_policy_eq_tot rec.policy policy with ⟨r, hr⟩
                cases r
                · exact hr
                · exact absurd ((network_policy_eq_iff _ _).mp hr) hPol
              simp [hb2, bind_tc_ok, hPol]
          · have hb1 : ids.VmId.Insts.CoreCmpPartialEqVmId.eq rec.vm vm = ok false := by
              rcases vm_id_eq_tot rec.vm vm with ⟨r, hr⟩
              cases r
              · exact hr
              · exact absurd ((vm_id_eq_iff _ _).mp hr) hVm
            simp [hb1, bind_tc_ok, hVm]
        · simp [hGen]
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]
  case ActivateVm sandbox _ generation vm =>
    constructor
    · intro hOk
      rcases bind_eq_ok hOk with ⟨cont, hCont, hOk1⟩
      rcases bind_eq_ok hOk1 with ⟨ovm, hovm, hOk2⟩
      cases ovm with
      | none => simp at hOk2
      | some rec =>
        rcases bind_eq_ok hOk2 with ⟨bSb, hbSb, hOk3⟩
        cases bSb
        · simp at hOk3
        · have hSb := (sandbox_id_eq_iff _ _).mp hbSb
          simp only [↓reduceIte] at hOk3
          by_cases hGen : rec.generation = generation
          · simp only [hGen, ↓reduceIte] at hOk3
            refine ⟨cont, rec, hCont, hovm, hSb, hGen, ?_, ?_⟩
            · intro hPrep
              rw [hPrep] at hOk3
              cases cont <;> simp at hOk3
            · intro hC
              rw [hC] at hOk3
              simp only [↓reduceIte] at hOk3
              intro hFr
              rw [hFr] at hOk3
              simp at hOk3
          · simp [hGen] at hOk3
    · rintro ⟨cont, rec, hCont, hovm, hSb, hGen, hNePrep, hNotFr⟩
      rw [hCont, bind_tc_ok, hovm, bind_tc_ok]
      simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte, hGen]
      cases cont
      · simp only [Bool.false_eq_true, ↓reduceIte]
        cases hSt : rec.status with
        | Prepared => exact absurd hSt hNePrep
        | _ => rfl
      · simp only [↓reduceIte]
        have hNF : rec.status ≠ VmStatus.Frozen := hNotFr rfl
        cases hSt : rec.status with
        | Prepared => exact absurd hSt hNePrep
        | Frozen => exact absurd hSt hNF
        | _ => rfl
  case FreezeVm sandbox _ generation vm =>
    rcases store_get_ok VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_tot world.vms vm with ⟨ovm, hovm⟩
    rw [hovm, bind_tc_ok]
    cases ovm with
    | none => simp
    | some rec =>
      simp only [Result.ok.injEq, Option.some.injEq, exists_eq_left']
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hGen : rec.generation = generation
        · simp only [hGen, ↓reduceIte, hSb, true_and]
          cases rec.status <;> simp
        · simp [hGen]
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]
  case ApplyFilePolicy sandbox _ generation workspace policy =>
    rcases store_get_ok SandboxId.Insts.CoreCmpPartialEqSandboxId sandbox_id_eq_tot
      world.applied_file_policies sandbox with ⟨o, ho⟩
    rw [ho, bind_tc_ok]
    cases o with
    | none => simp
    | some rec =>
      simp only [Result.ok.injEq, Option.some.injEq, exists_eq_left']
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hLe : generation ≤ rec.generation
        · have hLe' : generation.val ≤ rec.generation.val := hLe
          simp only [hLe, ↓reduceIte]
          by_cases hWs : rec.workspace = workspace
          · have hb1 : ids.FsId.Insts.CoreCmpPartialEqFsId.eq rec.workspace workspace = ok true :=
              (fs_id_eq_iff _ _).mpr hWs
            simp only [hb1, bind_tc_ok, ↓reduceIte, file_policy_ref_eq_iff]
            simp [hSb, hWs]
          · have hb1 : ids.FsId.Insts.CoreCmpPartialEqFsId.eq rec.workspace workspace = ok false := by
              rcases fs_id_eq_tot rec.workspace workspace with ⟨r, hr⟩
              cases r
              · exact hr
              · exact absurd ((fs_id_eq_iff _ _).mp hr) hWs
            simp [hb1, bind_tc_ok, hWs]
        · constructor
          · intro h; simp only [hLe, ↓reduceIte] at h; exact absurd (Result.ok_injective h) (by decide)
          · rintro ⟨_, h2, _⟩; exact absurd h2 hLe
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]
  case SealSnapshot sandbox _ generation _ workspace snapshot manifest =>
    rcases store_get_ok SnapshotId.Insts.CoreCmpPartialEqSnapshotId snapshot_id_eq_tot
      world.snapshots snapshot with ⟨o, ho⟩
    rw [ho, bind_tc_ok]
    cases o with
    | none => simp
    | some rec =>
      simp only [Result.ok.injEq, Option.some.injEq, exists_eq_left']
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hGen : rec.source_generation = generation
        · simp only [hGen, ↓reduceIte]
          by_cases hWs : rec.workspace = workspace
          · have hb1 : ids.FsId.Insts.CoreCmpPartialEqFsId.eq rec.workspace workspace = ok true :=
              (fs_id_eq_iff _ _).mpr hWs
            simp only [hb1, bind_tc_ok, ↓reduceIte, snapshot_manifest_ref_eq_iff]
            simp [hSb, hWs]
          · have hb1 : ids.FsId.Insts.CoreCmpPartialEqFsId.eq rec.workspace workspace = ok false := by
              rcases fs_id_eq_tot rec.workspace workspace with ⟨r, hr⟩
              cases r
              · exact hr
              · exact absurd ((fs_id_eq_iff _ _).mp hr) hWs
            simp [hb1, bind_tc_ok, hWs]
        · simp [hGen]
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]
  case CommitSnapshot sandbox _ generation snapshot manifest =>
    rcases store_get_ok SnapshotId.Insts.CoreCmpPartialEqSnapshotId snapshot_id_eq_tot
      world.snapshots snapshot with ⟨o, ho⟩
    rw [ho, bind_tc_ok]
    cases o with
    | none => simp
    | some rec =>
      simp only [Result.ok.injEq, Option.some.injEq, exists_eq_left']
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hGen : rec.source_generation = generation
        · simp only [hGen, ↓reduceIte]
          by_cases hMan : rec.manifest = manifest
          · simp only [(snapshot_manifest_ref_eq_iff _ _).mpr hMan, bind_tc_ok, ↓reduceIte]
            by_cases hSt : rec.stage = SnapshotStage.Durable
            · have hb2 : SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq rec.stage SnapshotStage.Durable = ok true :=
                (snapshot_stage_eq_iff _ _).mpr hSt
              simp only [hb2, bind_tc_ok, ↓reduceIte, Result.ok.injEq]
              cases rec.immutable <;> simp [hSb, hMan, hSt]
            · have hb2 : SnapshotStage.Insts.CoreCmpPartialEqSnapshotStage.eq rec.stage SnapshotStage.Durable = ok false := by
                rcases snapshot_stage_eq_tot rec.stage SnapshotStage.Durable with ⟨r, hr⟩
                cases r
                · exact hr
                · exact absurd ((snapshot_stage_eq_iff _ _).mp hr) hSt
              simp [hb2, bind_tc_ok, hSt]
          · have hb1 : SnapshotManifestRef.Insts.CoreCmpPartialEqSnapshotManifestRef.eq rec.manifest manifest = ok false := by
              rcases snapshot_manifest_ref_eq_tot rec.manifest manifest with ⟨r, hr⟩
              cases r
              · exact hr
              · exact absurd ((snapshot_manifest_ref_eq_iff _ _).mp hr) hMan
            simp [hb1, bind_tc_ok, hMan]
        · simp [hGen]
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]
  case StopVm sandbox _ generation vm =>
    rcases store_get_ok VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_tot world.vms vm with ⟨ovm, hovm⟩
    rw [hovm, bind_tc_ok]
    cases ovm with
    | none => simp
    | some rec =>
      simp only [Result.ok.injEq, Option.some.injEq, exists_eq_left']
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hGen : rec.generation = generation
        · simp only [hGen, ↓reduceIte, hSb, true_and]
          cases rec.status <;> simp
        · simp [hGen]
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]
  case AbortPrepare sandbox _ generation vm slot =>
    rcases store_get_ok VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_tot world.vms vm with ⟨ovm, hovm⟩
    rcases store_get_ok NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_tot
      world.net_slots slot with ⟨osl, hosl⟩
    rw [hovm, bind_tc_ok, hosl, bind_tc_ok]
    cases ovm with
    | none => simp
    | some vmRec =>
      cases osl with
      | none => simp
      | some slotRec =>
        simp only [Result.ok.injEq]
        by_cases hSb1 : vmRec.sandbox = sandbox
        · simp only [(sandbox_id_eq_iff _ _).mpr hSb1, bind_tc_ok, ↓reduceIte]
          by_cases hGen1 : vmRec.generation = generation
          · simp only [hGen1, ↓reduceIte]
            by_cases hSt : vmRec.status = VmStatus.Reclaimed
            · simp only [(vm_status_eq_iff _ _).mpr hSt, bind_tc_ok, ↓reduceIte]
              by_cases hSb2 : slotRec.sandbox = sandbox
              · simp only [(sandbox_id_eq_iff _ _).mpr hSb2, bind_tc_ok, ↓reduceIte]
                by_cases hGen2 : slotRec.generation = generation
                · simp only [hGen2, ↓reduceIte]
                  by_cases hVm : slotRec.vm = vm
                  · have hb3 : ids.VmId.Insts.CoreCmpPartialEqVmId.eq slotRec.vm vm = ok true :=
                      (vm_id_eq_iff _ _).mpr hVm
                    simp only [hb3, bind_tc_ok, ↓reduceIte]
                    cases hRecl : slotRec.reclaimed <;> cases hAct : slotRec.active <;>
                      simp [hRecl, hAct, hSb1, hGen1, hSt, hSb2, hGen2, hVm]
                  · have hb3 : ids.VmId.Insts.CoreCmpPartialEqVmId.eq slotRec.vm vm = ok false := by
                      rcases vm_id_eq_tot slotRec.vm vm with ⟨r, hr⟩
                      cases r
                      · exact hr
                      · exact absurd ((vm_id_eq_iff _ _).mp hr) hVm
                    simp [hb3, bind_tc_ok, hVm]
                · simp [hGen2]
              · have hb2 : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq slotRec.sandbox sandbox = ok false := by
                  rcases sandbox_id_eq_tot slotRec.sandbox sandbox with ⟨r, hr⟩
                  cases r
                  · exact hr
                  · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb2
                simp [hb2, bind_tc_ok, hSb2]
            · have hb1 : VmStatus.Insts.CoreCmpPartialEqVmStatus.eq vmRec.status VmStatus.Reclaimed = ok false := by
                rcases vm_status_eq_tot vmRec.status VmStatus.Reclaimed with ⟨r, hr⟩
                cases r
                · exact hr
                · exact absurd ((vm_status_eq_iff _ _).mp hr) hSt
              simp [hb1, bind_tc_ok, hSt]
          · simp [hGen1]
        · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq vmRec.sandbox sandbox = ok false := by
            rcases sandbox_id_eq_tot vmRec.sandbox sandbox with ⟨r, hr⟩
            cases r
            · exact hr
            · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb1
          simp [hb, bind_tc_ok, hSb1]
  case CleanupVm sandbox generation vm =>
    rcases store_get_ok VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_tot world.vms vm with ⟨ovm, hovm⟩
    rw [hovm, bind_tc_ok]
    cases ovm with
    | none => simp
    | some rec =>
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hGen : rec.generation = generation
        · simp [hGen, vm_status_eq_iff, hSb]
        · simp [hGen]
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]
  case CleanupSlot sandbox generation slot =>
    rcases store_get_ok NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_tot
      world.net_slots slot with ⟨osl, hosl⟩
    rw [hosl, bind_tc_ok]
    cases osl with
    | none => simp
    | some rec =>
      by_cases hSb : rec.sandbox = sandbox
      · simp only [(sandbox_id_eq_iff _ _).mpr hSb, bind_tc_ok, ↓reduceIte]
        by_cases hGen : rec.generation = generation
        · simp [hGen, hSb]
        · simp [hGen]
      · have hb : ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq rec.sandbox sandbox = ok false := by
          rcases sandbox_id_eq_tot rec.sandbox sandbox with ⟨r, hr⟩
          cases r
          · exact hr
          · exact absurd ((sandbox_id_eq_iff _ _).mp hr) hSb
        simp [hb, bind_tc_ok, hSb]

@[qedup.proof of := EffectOutcomeValidIff]
theorem effect_outcome_valid_iff_ok : EffectOutcomeValidIff := by
  intro world command outcome
  unfold effect_outcome_valid
  cases outcome with
  | Succeeded _ => rfl
  | Failed _ =>
    dsimp only
    constructor
    · intro hOk
      rcases bind_eq_ok hOk with ⟨b, hb, hNot⟩
      cases b
      · exact hb
      · simp at hNot
    · intro hFalse
      simp [hFalse, bind_tc_ok]

@[qedup.proof of := IsStartupCommandIff]
theorem is_startup_command_iff_ok : IsStartupCommandIff := by
  intro command
  unfold is_startup_command
  cases command with
  | InstallFence _ _ b => cases b <;> simp
  | _ => simp

@[qedup.proof of := StartupDispatchRevokedIff]
theorem startup_dispatch_revoked_iff_ok : StartupDispatchRevokedIff := by
  intro world command
  unfold startup_dispatch_revoked
  rcases is_startup_command_tot command with ⟨b, hb⟩
  rw [hb, bind_tc_ok]
  cases b
  · simp [Bool.false_eq_true, ↓reduceIte]
  · simp only [↓reduceIte]
    have hSb : ∃ sb, Command.sandbox command = ok sb := by cases command <;> exact ⟨_, rfl⟩
    rcases hSb with ⟨sb, hsb⟩
    rw [hsb, bind_tc_ok]
    unfold World.sandbox_record
    rcases store_get_ok SandboxId.Insts.CoreCmpPartialEqSandboxId sandbox_id_eq_tot
      world.sandboxes sb with ⟨o, ho⟩
    rw [ho, bind_tc_ok]
    cases o with
    | none =>
      constructor
      · intro hF; exact absurd (Result.ok_injective hF) (by decide)
      · rintro ⟨_, sb', rec, hsb', hRec, _⟩
        have hEqSb : sb = sb' := Result.ok_injective hsb'
        subst hEqSb
        rw [ho] at hRec
        cases Result.ok_injective hRec
    | some rec =>
      constructor
      · intro hT
        have hT' : rec.terminal = true := Result.ok_injective hT
        exact ⟨trivial, sb, rec, rfl, ho, hT'⟩
      · rintro ⟨_, sb', rec', hsb', hRec', hT⟩
        have hEqSb : sb = sb' := Result.ok_injective hsb'
        subst hEqSb
        rw [ho] at hRec'
        have hEqRec : rec = rec' := Option.some.inj (Result.ok_injective hRec')
        subst hEqRec
        simp [hT]

private theorem dispatch_effect_puts_dispatched (world next : World) (id : EffectId)
    (h : dispatch_effect world id = ok next) :
    store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId next.effects id =
      ok (some EffectStatus.Dispatched) := by
  unfold dispatch_effect at h
  rw [world_clone_eq, bind_tc_ok] at h
  have hCmd : EffectId.command id = ok id.logical.command := rfl
  rw [hCmd, bind_tc_ok, command_clone_eq, bind_tc_ok] at h
  rcases bind_eq_ok h with ⟨s, hsPut, hRest⟩
  have hGetS : store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId s id =
      ok (some EffectStatus.Dispatched) :=
    store_put_get_self EffectId.Insts.CoreCmpPartialEqEffectId effect_id_eq_refl
      world.effects s id EffectStatus.Dispatched hsPut
  cases hC : id.logical.command with
  | CommitSnapshot sb ep gen sn man =>
    rw [hC] at hRest
    dsimp only at hRest
    rcases store_get_ok SandboxId.Insts.CoreCmpPartialEqSandboxId sandbox_id_eq_tot
      world.sandboxes sb with ⟨o, ho⟩
    rw [ho, bind_tc_ok] at hRest
    cases o with
    | none =>
      rw [← Result.ok_injective hRest]
      exact hGetS
    | some rec =>
      by_cases hEp : rec.epoch = ep <;> simp only [hEp, ↓reduceIte] at hRest
      · by_cases hGen : rec.generation = gen <;> simp only [hGen, ↓reduceIte] at hRest
        · cases hOp : rec.current_operation with
          | none =>
            rw [hOp] at hRest
            rw [← Result.ok_injective hRest]
            exact hGetS
          | some op =>
            rw [hOp] at hRest
            dsimp only at hRest
            rcases bind_eq_ok hRest with ⟨key, _, hRest1⟩
            rcases bind_eq_ok hRest1 with ⟨o1, _, hRest2⟩
            cases o1 with
            | none =>
              rw [← Result.ok_injective hRest2]
              exact hGetS
            | some stored =>
              rcases bind_eq_ok hRest2 with ⟨b, _, hRest3⟩
              cases b
              · simp only [Bool.false_eq_true, ↓reduceIte] at hRest3
                rw [← Result.ok_injective hRest3]
                exact hGetS
              · simp only [↓reduceIte] at hRest3
                rcases bind_eq_ok hRest3 with ⟨o2, _, hRest4⟩
                cases hIso : core.option.Option.is_some o2
                · simp only [hIso, Bool.false_eq_true, ↓reduceIte] at hRest4
                  rw [← Result.ok_injective hRest4]
                  exact hGetS
                · simp only [hIso, ↓reduceIte] at hRest4
                  repeat (rcases bind_eq_ok hRest4 with ⟨_, _, hRest4⟩)
                  rw [← Result.ok_injective hRest4]
                  exact hGetS
        · rw [← Result.ok_injective hRest]
          exact hGetS
      · rw [← Result.ok_injective hRest]
        exact hGetS
  | _ =>
    rw [hC] at hRest
    rw [← Result.ok_injective hRest]
    exact hGetS

private theorem handle_effect_dispatch_stop_eq (world : World) (id : EffectId)
    (sb : SandboxId) (ep gen : U64) (vm : VmId)
    (hStop : id.logical.command = Command.StopVm sb ep gen vm)
    {res : core.result.Result EffectDecision EffectReject}
    (hElig : dispatch_eligible world id = ok res) :
    handle_effect_dispatch world id = ok res := by
  unfold handle_effect_dispatch dispatch_stop
  have hCmd : EffectId.command id = ok id.logical.command := rfl
  rw [hCmd, bind_tc_ok, hStop]
  dsimp only
  rw [effect_id_clone_eq, bind_tc_ok, hElig, bind_tc_ok]
  simp only [bind_tc_ok]

private theorem handle_effect_dispatch_stop_inv (world : World) (id : EffectId)
    (sb : SandboxId) (ep gen : U64) (vm : VmId)
    (hStop : id.logical.command = Command.StopVm sb ep gen vm)
    {res : core.result.Result EffectDecision EffectReject}
    (hDis : handle_effect_dispatch world id = ok res) :
    dispatch_eligible world id = ok res := by
  unfold handle_effect_dispatch dispatch_stop at hDis
  have hCmd : EffectId.command id = ok id.logical.command := rfl
  rw [hCmd, bind_tc_ok, hStop] at hDis
  dsimp only at hDis
  rw [effect_id_clone_eq, bind_tc_ok] at hDis
  rcases bind_eq_ok hDis with ⟨o, ho, hMatch⟩
  rcases bind_eq_ok ho with ⟨r, hr, hSome⟩
  have hEqO : some r = o := Result.ok_injective hSome
  subst hEqO
  have hEqR : r = res := Result.ok_injective hMatch
  subst hEqR
  exact hr

private theorem handle_effect_dispatch_non_stop (world : World) (id : EffectId)
    (hNotStop : ∀ sb ep gen vm, id.logical.command ≠ Command.StopVm sb ep gen vm) :
    dispatch_stop world id = ok none := by
  unfold dispatch_stop
  have hCmd : EffectId.command id = ok id.logical.command := rfl
  rw [hCmd, bind_tc_ok]
  cases hC : id.logical.command
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · exact absurd hC (hNotStop _ _ _ _)
  · rfl
  · rfl
  · rfl

@[qedup.proof of := HandleEffectDispatchContract]
theorem handle_effect_dispatch_contract_ok : HandleEffectDispatchContract := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro world id hNotStop hDis
    unfold handle_effect_dispatch
    rw [handle_effect_dispatch_non_stop world id hNotStop, bind_tc_ok, hDis, bind_tc_ok]
    simp
  · intro world id hRoute hDown
    have hElig : dispatch_eligible world id = ok (core.result.Result.Err EffectReject.ControllerDown) := by
      unfold dispatch_eligible; simp [hDown]
    rcases hRoute with ⟨sb, ep, gen, vm, hStop⟩ | hNotDis
    · exact handle_effect_dispatch_stop_eq world id sb ep gen vm hStop hElig
    · cases hC : id.logical.command with
      | StopVm sb ep gen vm =>
        exact handle_effect_dispatch_stop_eq world id sb ep gen vm hC hElig
      | _ =>
        unfold handle_effect_dispatch
        have hNon : dispatch_stop world id = ok none := by
          apply handle_effect_dispatch_non_stop
          intro _ _ _ _ hEq; rw [hC] at hEq; cases hEq
        rw [hNon, bind_tc_ok, hNotDis, bind_tc_ok]
        simp [hElig]
  · intro world id hRoute hUp hNone
    have hElig : dispatch_eligible world id = ok (core.result.Result.Err EffectReject.EffectNotFound) := by
      unfold dispatch_eligible
      simp [hUp, hNone, bind_tc_ok]
    rcases hRoute with ⟨sb, ep, gen, vm, hStop⟩ | hNotDis
    · exact handle_effect_dispatch_stop_eq world id sb ep gen vm hStop hElig
    · cases hC : id.logical.command with
      | StopVm sb ep gen vm =>
        exact handle_effect_dispatch_stop_eq world id sb ep gen vm hC hElig
      | _ =>
        unfold handle_effect_dispatch
        have hNon : dispatch_stop world id = ok none := by
          apply handle_effect_dispatch_non_stop
          intro _ _ _ _ hEq; rw [hC] at hEq; cases hEq
        rw [hNon, bind_tc_ok, hNotDis, bind_tc_ok]
        simp [hElig]
  · intro world id st hRoute hUp hSome hBad
    have hElig : dispatch_eligible world id = ok (core.result.Result.Err EffectReject.NotDispatchable) := by
      unfold dispatch_eligible
      simp only [hUp, ↓reduceIte, hSome, bind_tc_ok]
      cases st with
      | Committed | OutcomeUnknown =>
        dsimp only
        have hCmd : EffectId.command id = ok id.logical.command := rfl
        rw [hCmd, bind_tc_ok]
        rcases startup_dispatch_revoked_tot world id.logical.command with ⟨bRev, hbRev⟩
        rw [hbRev, bind_tc_ok]
        cases bRev
        · simp only [Bool.false_eq_true, ↓reduceIte]
          rcases hBad with ⟨h1, h2⟩ | hRev | hCap
          · first | exact absurd rfl h1 | exact absurd rfl h2
          · simp [hRev] at hbRev
          · simp [hCap, bind_tc_ok]
        · simp
      | _ => rfl
    rcases hRoute with ⟨sb, ep, gen, vm, hStop⟩ | hNotDis
    · exact handle_effect_dispatch_stop_eq world id sb ep gen vm hStop hElig
    · cases hC : id.logical.command with
      | StopVm sb ep gen vm =>
        exact handle_effect_dispatch_stop_eq world id sb ep gen vm hC hElig
      | _ =>
        unfold handle_effect_dispatch
        have hNon : dispatch_stop world id = ok none := by
          apply handle_effect_dispatch_non_stop
          intro _ _ _ _ hEq; rw [hC] at hEq; cases hEq
        rw [hNon, bind_tc_ok, hNotDis, bind_tc_ok]
        simp [hElig]
  · intro world id dec
    constructor
    · intro hOk
      have hRouteAndElig :
          ((∃ sb ep gen vm, id.logical.command = Command.StopVm sb ep gen vm) ∨
            maintenance.released_execution.discharged world id = ok false) ∧
          dispatch_eligible world id = ok (core.result.Result.Ok dec) := by
        cases hC : id.logical.command with
        | StopVm sb ep gen vm =>
          exact ⟨Or.inl ⟨sb, ep, gen, vm, rfl⟩,
            handle_effect_dispatch_stop_inv world id sb ep gen vm hC hOk⟩
        | _ =>
          unfold handle_effect_dispatch at hOk
          have hNon : dispatch_stop world id = ok none := by
            apply handle_effect_dispatch_non_stop
            intro _ _ _ _ hEq; rw [hC] at hEq; cases hEq
          rw [hNon, bind_tc_ok] at hOk
          rcases bind_eq_ok hOk with ⟨b, hb, hOk1⟩
          cases b
          · simp only [Bool.false_eq_true, ↓reduceIte] at hOk1
            exact ⟨Or.inr hb, hOk1⟩
          · simp at hOk1
      rcases hRouteAndElig with ⟨hRoute, hElig⟩
      unfold dispatch_eligible at hElig
      cases hUp : world.controller_up
      · simp [hUp] at hElig
      · simp only [hUp, ↓reduceIte] at hElig
        rcases bind_eq_ok hElig with ⟨o, ho, hElig1⟩
        cases o with
        | none => simp at hElig1
        | some st =>
          dsimp only at hElig1
          have hStAnd :
              (st = EffectStatus.Committed ∨ st = EffectStatus.OutcomeUnknown) ∧
              startup_dispatch_revoked world id.logical.command = ok false ∧
              capture.continuation.capture_dispatch_allowed world id = ok true ∧
              dec.event = Event.DispatchEffect id ∧
              dispatch_effect world id = ok dec.next := by
            have hCmd : EffectId.command id = ok id.logical.command := rfl
            have hBodyOk :
                (do
                  let c ← EffectId.command id
                  let b ← startup_dispatch_revoked world c
                  if b = true then ok (core.result.Result.Err EffectReject.NotDispatchable)
                    else do
                      let b1 ← capture.continuation.capture_dispatch_allowed world id
                      if b1 = true then do
                          let ei ← EffectId.Insts.CoreCloneClone.clone id
                          let w ← dispatch_effect world id
                          ok (core.result.Result.Ok { event := Event.DispatchEffect ei, next := w })
                        else ok (core.result.Result.Err EffectReject.NotDispatchable)) =
                  ok (core.result.Result.Ok dec) →
                startup_dispatch_revoked world id.logical.command = ok false ∧
                capture.continuation.capture_dispatch_allowed world id = ok true ∧
                dec.event = Event.DispatchEffect id ∧
                dispatch_effect world id = ok dec.next := by
              intro hB
              rcases bind_eq_ok hB with ⟨c, hc, hElig2⟩
              have hcEq : c = id.logical.command := Result.ok_injective (hc.symm.trans hCmd)
              subst hcEq
              rcases bind_eq_ok hElig2 with ⟨bRev, hbRev, hElig3⟩
              cases bRev
              · simp only [Bool.false_eq_true, ↓reduceIte] at hElig3
                rcases bind_eq_ok hElig3 with ⟨bCap, hbCap, hElig4⟩
                cases bCap
                · simp at hElig4
                · simp only [↓reduceIte] at hElig4
                  rcases bind_eq_ok hElig4 with ⟨ei, hei, hElig5⟩
                  rw [effect_id_clone_eq] at hei
                  have heiEq : ei = id := (Result.ok_injective hei).symm
                  rcases bind_eq_ok hElig5 with ⟨w, hw, hElig6⟩
                  have hDec := core.result.Result.Ok.inj (Result.ok_injective hElig6)
                  rw [← hDec, heiEq]
                  exact ⟨hbRev, hbCap, rfl, hw⟩
              · simp at hElig3
            cases st with
            | Committed => exact ⟨Or.inl rfl, hBodyOk hElig1⟩
            | OutcomeUnknown => exact ⟨Or.inr rfl, hBodyOk hElig1⟩
            | _ => simp at hElig1
          rcases hStAnd with ⟨hSt, hRev, hCap, hEv, hNext⟩
          exact ⟨hRoute, rfl, ⟨st, ho, hSt⟩, hRev, hCap, hEv, hNext,
            dispatch_effect_puts_dispatched world dec.next id hNext⟩
    · rintro ⟨hRoute, hUp, ⟨st, ho, hSt⟩, hRev, hCap, hEv, hNext, _⟩
      have hElig : dispatch_eligible world id = ok (core.result.Result.Ok dec) := by
        unfold dispatch_eligible
        simp only [hUp, ↓reduceIte, ho, bind_tc_ok]
        have hBranch :
            (do
               let c ← EffectId.command id
               let b ← startup_dispatch_revoked world c
               if b = true then ok (core.result.Result.Err EffectReject.NotDispatchable)
               else
                 let b1 ← capture.continuation.capture_dispatch_allowed world id
                 if b1 = true then
                   let ei ← EffectId.Insts.CoreCloneClone.clone id
                   let w ← dispatch_effect world id
                   ok (core.result.Result.Ok { event := Event.DispatchEffect ei, next := w })
                 else ok (core.result.Result.Err EffectReject.NotDispatchable)) =
            ok (core.result.Result.Ok dec) := by
          have hCmd : EffectId.command id = ok id.logical.command := rfl
          rw [hCmd, bind_tc_ok, hRev, bind_tc_ok]
          simp only [Bool.false_eq_true, ↓reduceIte, hCap, bind_tc_ok, effect_id_clone_eq, hNext]
          cases dec
          dsimp only at hEv
          rw [hEv]
        rcases hSt with hC | hU
        · rw [hC]; exact hBranch
        · rw [hU]; exact hBranch
      rcases hRoute with ⟨sb, ep, gen, vm, hStop⟩ | hNotDis
      · exact handle_effect_dispatch_stop_eq world id sb ep gen vm hStop hElig
      · cases hC : id.logical.command with
        | StopVm sb ep gen vm =>
          exact handle_effect_dispatch_stop_eq world id sb ep gen vm hC hElig
        | _ =>
          unfold handle_effect_dispatch
          have hNon : dispatch_stop world id = ok none := by
            apply handle_effect_dispatch_non_stop
            intro _ _ _ _ hEq; rw [hC] at hEq; cases hEq
          rw [hNon, bind_tc_ok, hNotDis, bind_tc_ok]
          exact hElig

@[qedup.proof of := HandleEffectTimeoutContract]
theorem handle_effect_timeout_contract_ok : HandleEffectTimeoutContract := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro world id hDis
    unfold handle_effect_timeout
    simp [hDis, bind_tc_ok]
  · intro world id hNotDis hNone
    unfold handle_effect_timeout
    simp [hNotDis, hNone, bind_tc_ok]
  · intro world id st hNotDis hSome hNeD hNeU
    unfold handle_effect_timeout
    simp only [hNotDis, Bool.false_eq_true, ↓reduceIte, hSome, bind_tc_ok]
    cases st with
    | Dispatched => exact absurd rfl hNeD
    | OutcomeUnknown => exact absurd rfl hNeU
    | _ => rfl
  · intro world id dec
    constructor
    · intro hOk
      unfold handle_effect_timeout at hOk
      rcases bind_eq_ok hOk with ⟨bDis, hbDis, hOk1⟩
      cases bDis
      · simp only [Bool.false_eq_true, ↓reduceIte] at hOk1
        rcases bind_eq_ok hOk1 with ⟨o, ho, hOk2⟩
        cases o with
        | none => simp at hOk2
        | some st =>
          cases st with
          | Dispatched =>
            rcases bind_eq_ok hOk2 with ⟨ei, hei, hOk3⟩
            rw [effect_id_clone_eq] at hei
            have heiEq : ei = id := (Result.ok_injective hei).symm
            rcases bind_eq_ok hOk3 with ⟨w, hw, hOk4⟩
            have hDec := core.result.Result.Ok.inj (Result.ok_injective hOk4)
            rw [← hDec, heiEq]
            have hGetW : store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId w.effects id =
                ok (some EffectStatus.OutcomeUnknown) := by
              unfold mark_effect_outcome_unknown at hw
              rw [world_clone_eq, bind_tc_ok] at hw
              rcases bind_eq_ok hw with ⟨s, hs, hMk⟩
              rw [← Result.ok_injective hMk]
              exact store_put_get_self EffectId.Insts.CoreCmpPartialEqEffectId effect_id_eq_refl
                world.effects s id EffectStatus.OutcomeUnknown hs
            exact ⟨hbDis, EffectStatus.Dispatched, ho, Or.inl ⟨rfl, rfl, hw, hGetW⟩⟩
          | OutcomeUnknown =>
            rcases bind_eq_ok hOk2 with ⟨w, hw, hOk3⟩
            rw [world_clone_eq] at hw
            have hwEq : w = world := (Result.ok_injective hw).symm
            have hDec := core.result.Result.Ok.inj (Result.ok_injective hOk3)
            rw [← hDec, hwEq]
            exact ⟨hbDis, EffectStatus.OutcomeUnknown, ho, Or.inr ⟨rfl, rfl, rfl⟩⟩
          | _ => simp at hOk2
      · simp at hOk1
    · rintro ⟨hNotDis, st, hSome, hBr⟩
      unfold handle_effect_timeout
      simp only [hNotDis, Bool.false_eq_true, ↓reduceIte, hSome, bind_tc_ok]
      rcases hBr with ⟨hD, hEv, hMark, _⟩ | ⟨hU, hEv, hNext⟩
      · subst hD
        simp only [effect_id_clone_eq, bind_tc_ok, hMark]
        cases dec; dsimp only at hEv; rw [hEv]
      · subst hU
        simp only [world_clone_eq, bind_tc_ok]
        cases dec; dsimp only at hEv hNext; rw [hEv, hNext]

/-! ### 7, 14-19: Pure & simple resource predicates -/

@[qedup.proof of := StoppableVmStatusIff]
theorem stoppable_vm_status_iff_ok : StoppableVmStatusIff := by
  intro status
  unfold scheduler.stoppable_vm_status
  cases status <;> simp

@[qedup.proof of := FenceCanAdvanceIff]
theorem fence_can_advance_iff_ok : FenceCanAdvanceIff := by
  intro old epoch terminal
  unfold fence_can_advance
  cases old with
  | none => simp
  | some fence =>
    by_cases hLe : fence.epoch ≤ epoch
    · cases fence.terminal <;> cases terminal <;> simp [hLe]
    · simp [hLe]

@[qedup.proof of := RevocationPhaseIff]
theorem revocation_phase_iff_ok : RevocationPhaseIff := by
  intro phase
  unfold revocation_phase
  cases phase <;> simp

@[qedup.proof of := OperationIsCompensatingIff]
theorem operation_is_compensating_iff_ok : OperationIsCompensatingIff := by
  intro status
  unfold operation_is_compensating
  cases status <;> simp

@[qedup.proof of := VmReclaimedIff]
theorem vm_reclaimed_iff_ok : VmReclaimedIff := by
  intro world vm
  unfold vm_reclaimed World.vm_record
  rcases store_get_ok VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_tot world.vms vm with ⟨o, ho⟩
  rw [ho, bind_tc_ok]
  cases o with
  | none => simp
  | some rec =>
    simp [vm_status_eq_iff]

@[qedup.proof of := SlotReclaimedIff]
theorem slot_reclaimed_iff_ok : SlotReclaimedIff := by
  intro world slot
  unfold slot_reclaimed World.slot_record
  rcases store_get_ok NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_tot
    world.net_slots slot with ⟨o, ho⟩
  rw [ho, bind_tc_ok]
  cases o with
  | none => simp
  | some rec => simp

@[qedup.proof of := VmNeedsStopIff]
theorem vm_needs_stop_iff_ok : VmNeedsStopIff := by
  intro world vm
  unfold vm_needs_stop World.vm_record
  rcases store_get_ok VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_tot world.vms vm with ⟨o, ho⟩
  rw [ho, bind_tc_ok]
  cases o with
  | none => simp
  | some rec =>
    cases hSt : rec.status with
    | Prepared =>
      have h1 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Prepared VmStatus.Stopped = ok true :=
        (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (by intro h; cases h)
      have h2 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Prepared VmStatus.Reclaimed = ok true :=
        (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (by intro h; cases h)
      simp [hSt, h1, h2, bind_tc_ok]
    | Executing =>
      have h1 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Executing VmStatus.Stopped = ok true :=
        (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (by intro h; cases h)
      have h2 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Executing VmStatus.Reclaimed = ok true :=
        (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (by intro h; cases h)
      simp [hSt, h1, h2, bind_tc_ok]
    | Frozen =>
      have h1 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Frozen VmStatus.Stopped = ok true :=
        (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (by intro h; cases h)
      have h2 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Frozen VmStatus.Reclaimed = ok true :=
        (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (by intro h; cases h)
      simp [hSt, h1, h2, bind_tc_ok]
    | Stopped =>
      have h1 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Stopped VmStatus.Stopped = ok false :=
        (partial_eq_ne_eq_false_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr rfl
      simp [hSt, h1, bind_tc_ok, Result.ok.injEq]
    | Reclaimed =>
      have h1 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Reclaimed VmStatus.Stopped = ok true :=
        (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr (by intro h; cases h)
      have h2 : core.cmp.PartialEq.ne.trait_default VmStatus.Insts.CoreCmpPartialEqVmStatus
          VmStatus.Reclaimed VmStatus.Reclaimed = ok false :=
        (partial_eq_ne_eq_false_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr rfl
      simp [hSt, h1, h2, bind_tc_ok, Result.ok.injEq]

/-! ### 12-13: Terminal stop relations -/

@[qedup.proof of := ActivationStopIff]
theorem activation_stop_iff_ok : ActivationStopIff := by
  constructor
  · intro effectId cmd
    unfold activation_stop
    have hCmd : EffectId.command effectId = ok effectId.logical.command := rfl
    rw [hCmd, bind_tc_ok]
    cases effectId.logical.command <;> simp
    tauto
  · intro effectId
    unfold activation_stop
    have hCmd : EffectId.command effectId = ok effectId.logical.command := rfl
    rw [hCmd, bind_tc_ok]
    cases effectId.logical.command <;> simp

@[qedup.proof of := ActivationStopCoveredIff]
theorem activation_stop_covered_iff_ok : ActivationStopCoveredIff := by
  constructor
  · intro effectId cov cmd
    unfold activation_stop_covered
    have hCmd : EffectId.command effectId = ok effectId.logical.command := rfl
    rw [hCmd, bind_tc_ok]
    cases hC : effectId.logical.command with
    | ActivateVm sb ep gen vm =>
      dsimp only
      by_cases hSb : cov.operation.sandbox = sb
      · have hNe : core.cmp.PartialEq.ne.trait_default
          ids.SandboxId.Insts.CoreCmpPartialEqSandboxId cov.operation.sandbox sb = ok false :=
          (partial_eq_ne_eq_false_iff _ sandbox_id_eq_iff sandbox_id_eq_tot _ _).mpr hSb
        simp only [hNe, Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
        by_cases hLe : ep ≤ cov.epoch
        · have hNotLt : ¬ (cov.epoch < ep) := by scalar_tac
          have hLe' : ep.val ≤ cov.epoch.val := hLe
          simp only [hNotLt, ↓reduceIte, Result.ok.injEq, Option.some.injEq]
          constructor
          · intro hEq
            exact ⟨sb, ep, gen, vm, rfl, hSb, hLe, hEq.symm⟩
          · rintro ⟨sb', ep', gen', vm', h1, _, _, h4⟩
            cases h1
            exact h4.symm
        · have hLt : cov.epoch < ep := by scalar_tac
          have hLe' : ¬ (ep.val ≤ cov.epoch.val) := hLe
          simp [hLt, hLe', hSb.symm, Result.ok.injEq]
      · have hNe : core.cmp.PartialEq.ne.trait_default
          ids.SandboxId.Insts.CoreCmpPartialEqSandboxId cov.operation.sandbox sb = ok true :=
          (partial_eq_ne_eq_true_iff _ sandbox_id_eq_iff sandbox_id_eq_tot _ _).mpr hSb
        simp [hNe, bind_tc_ok, Ne.symm hSb, Result.ok.injEq]
    | _ => simp
  · intro effectId cov
    unfold activation_stop_covered
    have hCmd : EffectId.command effectId = ok effectId.logical.command := rfl
    rw [hCmd, bind_tc_ok]
    cases hC : effectId.logical.command with
    | ActivateVm sb ep gen vm =>
      dsimp only
      by_cases hSb : cov.operation.sandbox = sb
      · have hNe : core.cmp.PartialEq.ne.trait_default
          ids.SandboxId.Insts.CoreCmpPartialEqSandboxId cov.operation.sandbox sb = ok false :=
          (partial_eq_ne_eq_false_iff _ sandbox_id_eq_iff sandbox_id_eq_tot _ _).mpr hSb
        simp only [hNe, Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
        by_cases hLe : ep ≤ cov.epoch
        · have hNotLt : ¬ (cov.epoch < ep) := by scalar_tac
          have hLe' : ep.val ≤ cov.epoch.val := hLe
          simp [hNotLt, hSb, hLe', Result.ok.injEq]
        · have hLt : cov.epoch < ep := by scalar_tac
          have hLe' : ¬ (ep.val ≤ cov.epoch.val) := hLe
          simp [hLt, hLe', hSb.symm]
      · have hNe : core.cmp.PartialEq.ne.trait_default
          ids.SandboxId.Insts.CoreCmpPartialEqSandboxId cov.operation.sandbox sb = ok true :=
          (partial_eq_ne_eq_true_iff _ sandbox_id_eq_iff sandbox_id_eq_tot _ _).mpr hSb
        simp [hNe, bind_tc_ok, Ne.symm hSb]
    | _ => simp

/-! ### Slice.contains helpers -/

private theorem list_anyM_eq_true_iff {α : Type} (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (x : α) : ∀ (l : List α),
    List.anyM (inst.eq x) l = ok true ↔ x ∈ l
  | [] => by simp [List.anyM, pure_eq_ok]
  | y :: ys => by
    simp only [List.anyM, List.mem_cons]
    rcases hTot x y with ⟨b, hb⟩
    rw [hb, bind_tc_ok]
    cases b
    · dsimp only
      rw [list_anyM_eq_true_iff inst hEq hTot x ys]
      constructor
      · intro hy; exact Or.inr hy
      · rintro (rfl | hy)
        · have ht := (hEq x x).mpr rfl
          rw [ht] at hb
          exact absurd (Result.ok_injective hb) (by decide)
        · exact hy
    · simp only [pure_eq_ok, true_iff]
      exact Or.inl ((hEq x y).mp hb)

private theorem list_anyM_tot {α : Type} (inst : core.cmp.PartialEq α α)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (x : α) : ∀ (l : List α), ∃ r : Bool, List.anyM (inst.eq x) l = ok r
  | [] => ⟨false, rfl⟩
  | y :: ys => by
    rcases hTot x y with ⟨b, hb⟩
    cases b
    · rcases list_anyM_tot inst hTot x ys with ⟨r, hr⟩
      exact ⟨r, by simp [List.anyM, hb, hr, bind_tc_ok]⟩
    · exact ⟨true, by simp [List.anyM, hb, bind_tc_ok, pure_eq_ok]⟩

private theorem slice_contains_iff {α : Type} (inst : core.cmp.PartialEq α α)
    (hEq : ∀ a b : α, inst.eq a b = ok true ↔ a = b)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (s : Slice α) (x : α) :
    core.slice.Slice.contains inst s x = ok true ↔ x ∈ s.val := by
  unfold core.slice.Slice.contains
  exact list_anyM_eq_true_iff inst hEq hTot x s.val

private theorem slice_contains_tot {α : Type} (inst : core.cmp.PartialEq α α)
    (hTot : ∀ a b : α, ∃ r : Bool, inst.eq a b = ok r)
    (s : Slice α) (x : α) :
    ∃ r : Bool, core.slice.Slice.contains inst s x = ok r := by
  unfold core.slice.Slice.contains
  exact list_anyM_tot inst hTot x s.val

/-! ### 8-9: Scheduler proofs (`handle_schedule_abort_prepare`, `prepare_abort_dispatch_allowed`) -/

private theorem u64_eq_of_val_eq {a b : Std.U64} (h : a.val = b.val) : a = b := by
  rcases a with ⟨bv1⟩
  rcases b with ⟨bv2⟩
  exact congrArg UScalar.mk (BitVec.eq_of_toNat_eq h)

@[qedup.proof of := HandleScheduleAbortPrepareContract]
theorem handle_schedule_abort_prepare_contract_ok : HandleScheduleAbortPrepareContract := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro world sb gen vm slot hDown
    unfold handle_schedule_abort_prepare
    simp [hDown]
  · intro world sb gen vm slot hUp hNone
    unfold handle_schedule_abort_prepare
    simp [hUp, hNone, core.option.Option.ok_or,
      core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
      core.convert.FromSame.from, bind_tc_ok]
  · intro world sb gen vm slot rec hUp hSome hBad
    unfold handle_schedule_abort_prepare
    simp only [hUp, ↓reduceIte, hSome, core.option.Option.ok_or,
      core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
    by_cases hp : rec.phase = Phase.Revoking
    · have hNe : core.cmp.PartialEq.ne.trait_default
        Phase.Insts.CoreCmpPartialEqPhase rec.phase Phase.Revoking = ok false :=
        (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mpr hp
      simp only [hNe, Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
      rcases hBad with h | h
      · exact absurd hp h
      · simp [h]
    · have hNe : core.cmp.PartialEq.ne.trait_default
        Phase.Insts.CoreCmpPartialEqPhase rec.phase Phase.Revoking = ok true :=
        (partial_eq_ne_eq_true_iff _ phase_eq_iff phase_eq_tot _ _).mpr hp
      simp [hNe, bind_tc_ok]
  · intro world sb gen vm slot rec hUp hSome hp ht hOpNone
    unfold handle_schedule_abort_prepare
    have hNe : core.cmp.PartialEq.ne.trait_default
        Phase.Insts.CoreCmpPartialEqPhase rec.phase Phase.Revoking = ok false :=
      (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mpr hp
    simp [hUp, hSome, hNe, ht, hOpNone, core.option.Option.ok_or,
      core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
      core.convert.FromSame.from, bind_tc_ok]
  · intro world sb gen vm slot rec op hUp hSome hp ht hOpSome hBad
    unfold handle_schedule_abort_prepare
    have hNe : core.cmp.PartialEq.ne.trait_default
        Phase.Insts.CoreCmpPartialEqPhase rec.phase Phase.Revoking = ok false :=
      (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mpr hp
    simp only [hUp, ↓reduceIte, hSome, hNe, Bool.false_eq_true, ht, hOpSome,
      core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok]
    cases hk : op.kind with
    | Pause | Kill => simp
    | Create =>
      dsimp only
      cases hs : op.status with
      | Compensating f =>
        exfalso
        rcases hBad with ⟨h1, _⟩ | hAll
        · rw [hk] at h1; exact absurd rfl h1
        · exact absurd hs (hAll f)
      | _ => simp
    | Resume =>
      dsimp only
      cases hs : op.status with
      | Compensating f =>
        exfalso
        rcases hBad with ⟨_, h2⟩ | hAll
        · rw [hk] at h2; exact absurd rfl h2
        · exact absurd hs (hAll f)
      | _ => simp
  · intro world sb gen vm slot dec
    constructor
    · intro hOk
      unfold handle_schedule_abort_prepare at hOk
      cases hUp : world.controller_up
      · simp [hUp] at hOk
      · simp only [hUp, ↓reduceIte] at hOk
        rcases bind_eq_ok hOk with ⟨oSb, hoSb, hOk1⟩
        cases oSb with
        | none =>
          simp [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch,
            core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
            core.convert.FromSame.from, bind_tc_ok] at hOk1
        | some rec =>
          simp only [core.option.Option.ok_or, core.result.Result.Insts.CoreOpsTry.branch,
            bind_tc_ok] at hOk1
          rcases bind_eq_ok hOk1 with ⟨bPh, hbPh, hOk2⟩
          cases bPh
          · simp only [Bool.false_eq_true, ↓reduceIte] at hOk2
            have hPh := (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mp hbPh
            cases hTerm : rec.terminal
            · simp [hTerm] at hOk2
            · simp only [hTerm, ↓reduceIte] at hOk2
              cases hOp : rec.current_operation with
              | none =>
                simp [hOp, core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
                  core.convert.FromSame.from, bind_tc_ok] at hOk2
              | some op =>
                simp only [hOp, bind_tc_ok] at hOk2
                rcases bind_eq_ok hOk2 with ⟨⟨ok1, b1⟩, hb1, hOk3⟩
                have hb1Match : ok1 = op.kind ∧
                    (b1 = true ↔ (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume)) := by
                  cases hk : op.kind <;> rw [hk] at hb1 <;> simp at hb1 <;>
                    rcases hb1 with ⟨rfl, rfl⟩ <;> simp
                rcases hb1Match with ⟨hok1, hb1Iff⟩
                subst hok1
                cases b1
                · simp at hOk3
                · simp at hOk3
                  have hKind : op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume := hb1Iff.mp rfl
                  rcases bind_eq_ok hOk3 with ⟨b2, hb2, hOk4⟩
                  have hStat : b2 = true ↔ ∃ f, op.status = OperationStatus.Compensating f := by
                    cases hs : op.status <;> rw [hs] at hb2
                    · have hb2' := Result.ok_injective hb2
                      exact ⟨fun h => absurd (hb2'.trans h) (by decide), by rintro ⟨_, hc⟩; cases hc⟩
                    · have hb2' := Result.ok_injective hb2
                      exact ⟨fun h => absurd (hb2'.trans h) (by decide), by rintro ⟨_, hc⟩; cases hc⟩
                    · have hb2' := Result.ok_injective hb2
                      exact ⟨fun _ => ⟨_, rfl⟩, fun _ => hb2'.symm⟩
                    · have hb2' := Result.ok_injective hb2
                      exact ⟨fun h => absurd (hb2'.trans h) (by decide), by rintro ⟨_, hc⟩; cases hc⟩
                    · have hb2' := Result.ok_injective hb2
                      exact ⟨fun h => absurd (hb2'.trans h) (by decide), by rintro ⟨_, hc⟩; cases hc⟩
                  cases b2
                  · simp at hOk4
                  · simp only [↓reduceIte] at hOk4
                    have hComp : ∃ f, op.status = OperationStatus.Compensating f := hStat.mp rfl
                    rcases bind_eq_ok hOk4 with ⟨key, hkey, hOk5⟩
                    have hKeyEq : key = { sandbox := sb, operation := op.id } :=
                      (Result.ok_injective hkey).symm
                    subst hKeyEq
                    rcases bind_eq_ok hOk5 with ⟨oPlan, hoPlan, hOk6⟩
                    cases oPlan with
                    | none =>
                      simp [core.result.Result.Insts.CoreOpsTryTraitFromResidualResultInfallible.from_residual,
                        core.convert.FromSame.from, bind_tc_ok] at hOk6
                    | some plan =>
                      simp only [bind_tc_ok] at hOk6
                      rcases bind_eq_ok hOk6 with ⟨bK, hbK, hOk7⟩
                      cases bK
                      · simp only [Bool.false_eq_true, ↓reduceIte] at hOk7
                        have hPK := (partial_eq_ne_eq_false_iff _ operation_key_eq_iff operation_key_eq_tot _ _).mp hbK
                        by_cases hPEp : plan.epoch = rec.epoch
                        · simp only [hPEp, ↓reduceIte] at hOk7
                          by_cases hPGen : plan.generation = gen
                          · simp only [hPGen, ↓reduceIte] at hOk7
                            by_cases hRGen : rec.generation = gen
                            · simp only [hRGen, ↓reduceIte] at hOk7
                              cases hSeal : plan.sealed
                              · simp [hSeal] at hOk7
                              · simp only [hSeal, ↓reduceIte] at hOk7
                                rcases bind_eq_ok hOk7 with ⟨b4, hb4, hOk8⟩
                                cases b4
                                · simp only [Bool.false_eq_true, ↓reduceIte] at hOk8
                                  have hPVm := (partial_eq_ne_eq_false_iff _
                                    (option_eq_iff _ vm_id_eq_iff)
                                    (option_eq_tot _ vm_id_eq_tot) _ _).mp hb4
                                  rcases bind_eq_ok hOk8 with ⟨b5, hb5, hOk9⟩
                                  cases b5
                                  · simp only [Bool.false_eq_true, ↓reduceIte] at hOk9
                                    have hPSl := (partial_eq_ne_eq_false_iff _
                                      (option_eq_iff _ net_slot_id_eq_iff)
                                      (option_eq_tot _ net_slot_id_eq_tot) _ _).mp hb5
                                    rcases bind_eq_ok hOk9 with ⟨b6, hb6, hOk10⟩
                                    cases b6
                                    · simp at hOk10
                                    · simp only [↓reduceIte] at hOk10
                                      have hInVms : vm ∈ plan.stop_vms.val := by
                                        simpa [alloc.vec.Vec.deref] using
                                          (slice_contains_iff VmId.Insts.CoreCmpPartialEqVmId
                                            vm_id_eq_iff vm_id_eq_tot (alloc.vec.Vec.deref plan.stop_vms) vm).mp hb6
                                      rcases bind_eq_ok hOk10 with ⟨b7, hb7, hOk11⟩
                                      cases b7
                                      · simp at hOk11
                                      · simp only [↓reduceIte] at hOk11
                                        have hInSlots : slot ∈ plan.close_slots.val := by
                                          simpa [alloc.vec.Vec.deref] using
                                            (slice_contains_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId
                                              net_slot_id_eq_iff net_slot_id_eq_tot
                                              (alloc.vec.Vec.deref plan.close_slots) slot).mp hb7
                                        rcases bind_eq_ok hOk11 with ⟨b8, hb8, hOk12⟩
                                        cases b8
                                        · simp only [Bool.false_eq_true, ↓reduceIte] at hOk12
                                          rcases bind_eq_ok hOk12 with ⟨b9, hb9, hOk13⟩
                                          cases b9
                                          · simp only [Bool.false_eq_true, ↓reduceIte] at hOk13
                                            have hFenceAndDone :
                                                (op.kind = OperationKind.Resume →
                                                  resume_prepare_unresolved world sb plan = ok false) ∧
                                                store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId
                                                  world.worker_fences sb =
                                                  ok (some { epoch := rec.epoch, terminal := true }) ∧
                                                effect_succeeded_check world
                                                  (Command.InstallFence sb rec.epoch true) = ok true ∧
                                                dec.event = Event.ScheduleAbortPrepare sb gen vm slot ∧
                                                (∃ w1, World.Insts.CoreCloneClone.clone world = ok w1 ∧
                                                  transition.enqueue w1
                                                    (Command.AbortPrepare sb rec.epoch gen vm slot) = ok dec.next) := by
                                              have hTail :
                                                  (do
                                                    let o2 ← store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId
                                                      world.worker_fences sb
                                                    let b12 ← core.cmp.PartialEq.ne.trait_default
                                                      (core.option.Option.Insts.CoreCmpPartialEqOption
                                                        (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
                                                      o2 (some { epoch := rec.epoch, terminal := true })
                                                    if b12 = true then ok (core.result.Result.Err SchedulerReject.FenceNotInstalled)
                                                    else
                                                      let b13 ← effect_succeeded_check world (Command.InstallFence sb rec.epoch true)
                                                      if b13 = true then
                                                        let next ← World.Insts.CoreCloneClone.clone world
                                                        let next1 ← transition.enqueue next (Command.AbortPrepare sb rec.epoch gen vm slot)
                                                        ok (core.result.Result.Ok { event := Event.ScheduleAbortPrepare sb gen vm slot, next := next1 })
                                                      else ok (core.result.Result.Err SchedulerReject.FenceNotInstalled)) =
                                                  ok (core.result.Result.Ok dec) →
                                                  store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId
                                                    world.worker_fences sb =
                                                    ok (some { epoch := rec.epoch, terminal := true }) ∧
                                                  effect_succeeded_check world
                                                    (Command.InstallFence sb rec.epoch true) = ok true ∧
                                                  dec.event = Event.ScheduleAbortPrepare sb gen vm slot ∧
                                                  (∃ w1, World.Insts.CoreCloneClone.clone world = ok w1 ∧
                                                    transition.enqueue w1
                                                      (Command.AbortPrepare sb rec.epoch gen vm slot) = ok dec.next) := by
                                                intro hT
                                                rcases bind_eq_ok hT with ⟨o2, ho2, hT1⟩
                                                rcases bind_eq_ok hT1 with ⟨b12, hb12, hT2⟩
                                                cases b12
                                                · simp only [Bool.false_eq_true, ↓reduceIte] at hT2
                                                  have hFenceEq : o2 = some { epoch := rec.epoch, terminal := true } :=
                                                    (partial_eq_ne_eq_false_iff _
                                                      (option_eq_iff _ worker_fence_eq_iff)
                                                      (option_eq_tot _ worker_fence_eq_tot) _ _).mp hb12
                                                  subst hFenceEq
                                                  rcases bind_eq_ok hT2 with ⟨b13, hb13, hT3⟩
                                                  cases b13
                                                  · simp at hT3
                                                  · simp only [↓reduceIte] at hT3
                                                    rcases bind_eq_ok hT3 with ⟨w1, hw1, hT4⟩
                                                    rcases bind_eq_ok hT4 with ⟨next1, hEnq, hDone⟩
                                                    have hDec := core.result.Result.Ok.inj (Result.ok_injective hDone)
                                                    rw [← hDec]
                                                    exact ⟨ho2, hb13, rfl, ⟨w1, hw1, hEnq⟩⟩
                                                · simp at hT2
                                              rcases bind_eq_ok hOk13 with ⟨b10, hb10, hOk14⟩
                                              cases b10
                                              · simp only [Bool.false_eq_true, ↓reduceIte] at hOk14
                                                have hNotRes : op.kind ≠ OperationKind.Resume := by
                                                  intro hR
                                                  rw [hR, (operation_kind_eq_iff _ _).mpr rfl] at hb10
                                                  cases Result.ok_injective hb10
                                                exact ⟨fun hR => absurd hR hNotRes, hTail hOk14⟩
                                              · simp only [↓reduceIte] at hOk14
                                                have hIsRes : op.kind = OperationKind.Resume :=
                                                  (operation_kind_eq_iff _ _).mp hb10
                                                rcases bind_eq_ok hOk14 with ⟨b11, hb11, hOk15⟩
                                                cases b11
                                                · simp only [Bool.false_eq_true, ↓reduceIte] at hOk15
                                                  exact ⟨fun _ => hb11, hTail hOk15⟩
                                                · simp at hOk15
                                            rcases hFenceAndDone with ⟨hRes, hFence, hFenceEff, hEv, ⟨w1, hw1, hEnq⟩⟩
                                            refine ⟨rfl, rec, op, plan, hoSb, hPh, hTerm, hOp, hKind, hComp,
                                              hoPlan, hPK, hPEp, hPGen, hRGen, hSeal, hPVm, hPSl,
                                              hInVms, hInSlots, hb8, hb9, hRes, hFence, hFenceEff, hEv,
                                              ⟨w1, hw1, hEnq⟩, ?_⟩
                                            rw [enqueue_sandboxes w1 dec.next _ hEnq]
                                            rw [world_clone_eq] at hw1
                                            rw [← Result.ok_injective hw1]
                                          · simp at hOk13
                                        · simp at hOk12
                                  · simp at hOk9
                                · simp at hOk8
                            · have hNeVal : rec.generation.val ≠ gen.val :=
                                fun h => hRGen (u64_eq_of_val_eq h)
                              simp only [hNeVal, ↓reduceIte] at hOk7
                              simp at hOk7
                          · have hNeVal : plan.generation.val ≠ gen.val :=
                              fun h => hPGen (u64_eq_of_val_eq h)
                            simp only [hNeVal, ↓reduceIte] at hOk7
                            simp at hOk7
                        · have hNeVal : plan.epoch.val ≠ rec.epoch.val :=
                            fun h => hPEp (u64_eq_of_val_eq h)
                          simp only [hNeVal, ↓reduceIte] at hOk7
                          simp at hOk7
                      · simp at hOk7
          · simp at hOk2
    · rintro ⟨hUp, rec, op, plan, hoSb, hPh, hTerm, hOp, hKind, ⟨f, hComp⟩,
        hoPlan, hPK, hPEp, hPGen, hRGen, hSeal, hPVm, hPSl,
        hInVms, hInSlots, hNoVm, hNoSlot, hRes, hFence, hFenceEff, hEv,
        ⟨w1, hw1, hEnq⟩, _⟩
      unfold handle_schedule_abort_prepare
      have hNePh : core.cmp.PartialEq.ne.trait_default
          Phase.Insts.CoreCmpPartialEqPhase rec.phase Phase.Revoking = ok false :=
        (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mpr hPh
      have hNeKey : core.cmp.PartialEq.ne.trait_default
          OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key { sandbox := sb, operation := op.id } = ok false :=
        (partial_eq_ne_eq_false_iff _ operation_key_eq_iff operation_key_eq_tot _ _).mpr hPK
      have hNeVm : core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption VmId.Insts.CoreCmpPartialEqVmId)
          plan.vm (some vm) = ok false :=
        (partial_eq_ne_eq_false_iff _ (option_eq_iff _ vm_id_eq_iff) (option_eq_tot _ vm_id_eq_tot) _ _).mpr hPVm
      have hNeSl : core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption NetSlotId.Insts.CoreCmpPartialEqNetSlotId)
          plan.slot (some slot) = ok false :=
        (partial_eq_ne_eq_false_iff _ (option_eq_iff _ net_slot_id_eq_iff) (option_eq_tot _ net_slot_id_eq_tot) _ _).mpr hPSl
      have hC1 : core.slice.Slice.contains VmId.Insts.CoreCmpPartialEqVmId
          (alloc.vec.Vec.deref plan.stop_vms) vm = ok true :=
        (slice_contains_iff VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_iff vm_id_eq_tot _ _).mpr
          (by simpa [alloc.vec.Vec.deref] using hInVms)
      have hC2 : core.slice.Slice.contains NetSlotId.Insts.CoreCmpPartialEqNetSlotId
          (alloc.vec.Vec.deref plan.close_slots) slot = ok true :=
        (slice_contains_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_iff net_slot_id_eq_tot _ _).mpr
          (by simpa [alloc.vec.Vec.deref] using hInSlots)
      have hNeFence : core.cmp.PartialEq.ne.trait_default
          (core.option.Option.Insts.CoreCmpPartialEqOption
            (core.cmp.PartialEqShared WorkerFence.Insts.CoreCmpPartialEqWorkerFence))
          (some { epoch := rec.epoch, terminal := true })
          (some { epoch := rec.epoch, terminal := true }) = ok false :=
        (partial_eq_ne_eq_false_iff _ (option_eq_iff _ worker_fence_eq_iff)
          (option_eq_tot _ worker_fence_eq_tot) _ _).mpr rfl
      have hKindSplit :
          (match op.kind with
           | OperationKind.Create => ok (OperationKind.Create, true)
           | OperationKind.Pause => ok (OperationKind.Pause, false)
           | OperationKind.Resume => ok (OperationKind.Resume, true)
           | OperationKind.Kill => ok (OperationKind.Kill, false)) = ok (op.kind, true) := by
        cases hKind with
        | inl hC => simp [hC]
        | inr hR => simp [hR]
      simp only [hUp, ↓reduceIte, hoSb, core.option.Option.ok_or,
        core.result.Result.Insts.CoreOpsTry.branch, bind_tc_ok, hNePh, Bool.false_eq_true,
        hTerm, hOp, hComp, transition.operation_key, hoPlan, hNeKey,
        hPEp, hPGen, hRGen, bne_self_eq_false, hSeal, hNeVm, hNeSl, hC1, hC2, hNoVm, hNoSlot]
      rcases hKind with hC | hR
      · simp only [hC, OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
          OperationKind.read_discriminant, bind_tc_ok]
        simp [hFence, hNeFence, hFenceEff, hw1, hEnq, bind_tc_ok]
        cases dec; dsimp only at hEv; rw [hEv]
      · simp only [hR, OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
          OperationKind.read_discriminant, bind_tc_ok, hRes hR]
        simp [hFence, hNeFence, hFenceEff, hw1, hEnq, bind_tc_ok]
        cases dec; dsimp only at hEv; rw [hEv]

@[qedup.proof of := PrepareAbortDispatchAllowedIff]
theorem prepare_abort_dispatch_allowed_iff_ok : PrepareAbortDispatchAllowedIff := by
  intro world command
  unfold prepare_abort_dispatch_allowed
  constructor
  · intro hOk
    rcases bind_eq_ok hOk with ⟨bAb, hbAb, hOk1⟩
    cases bAb
    · simp at hOk1
    · simp only [↓reduceIte] at hOk1
      rcases bind_eq_ok hOk1 with ⟨sb, hsb, hOk2⟩
      rcases bind_eq_ok hOk2 with ⟨bUnc, hbUnc, hOk3⟩
      cases bUnc
      · simp at hOk3
      · simp only [↓reduceIte] at hOk3
        rcases bind_eq_ok hOk3 with ⟨oRec, hoRec, hOk4⟩
        cases oRec with
        | none => simp at hOk4
        | some rec =>
          refine ⟨hbAb, sb, rec, hsb, hbUnc, hoRec, ?_⟩
          cases hC : command with
          | InstallFence sb' ep' term' =>
            rw [hC] at hsb hOk4
            have hSbEq : sb' = sb := Result.ok_injective hsb
            subst hSbEq
            cases term'
            · simp at hOk4
            · simp only [↓reduceIte] at hOk4
              exact Or.inl ⟨ep', rfl, by simpa using Result.ok_injective hOk4⟩
          | AbortPrepare sb' ep' gen' vm' sl' =>
            rw [hC] at hsb hOk4
            have hSbEq : sb' = sb := Result.ok_injective hsb
            rw [hSbEq] at hOk4
            dsimp only at hOk4
            cases hOp : rec.current_operation with
            | none => simp [hOp] at hOk4
            | some op =>
              rw [hOp] at hOk4
              dsimp only at hOk4
              rcases bind_eq_ok hOk4 with ⟨ok1, hok1, hOk5⟩
              have hOk1Eq : ok1 = { sandbox := sb, operation := op.id } :=
                (Result.ok_injective hok1).symm
              subst hOk1Eq
              rcases bind_eq_ok hOk5 with ⟨oPlan, hoPlan, hOk6⟩
              cases oPlan with
              | none => simp at hOk6
              | some plan =>
                by_cases hEp : ep' = plan.epoch
                · simp only [hEp, ↓reduceIte] at hOk6
                  by_cases hGen : gen' = plan.generation
                  · simp only [hGen, ↓reduceIte] at hOk6
                    rcases bind_eq_ok hOk6 with ⟨bVm, hbVm, hOk7⟩
                    cases bVm
                    · simp at hOk7
                    · simp only [↓reduceIte] at hOk7
                      have hVm := (option_eq_iff VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_iff _ _).mp hbVm
                      have hSl := (option_eq_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_iff _ _).mp hOk7
                      exact Or.inr ⟨ep', gen', vm', sl', op, plan, by rw [hSbEq], rfl, hoPlan, hEp, hGen, hVm, hSl⟩
                  · simp [hGen] at hOk6
                · simp [hEp] at hOk6
          | _ => rw [hC] at hOk4; simp at hOk4
  · rintro ⟨hAb, sb, rec, hsb, hUnc, hoRec, hBr⟩
    simp only [hAb, ↓reduceIte, hsb, hUnc, hoRec, bind_tc_ok]
    rcases hBr with ⟨ep, hCmd, hEp⟩ | ⟨ep, gen, vm, sl, op, plan, hCmd, hOp, hoPlan, hEp, hGen, hVm, hSl⟩
    · subst hCmd hEp
      simp
    · subst hCmd hEp hGen
      simp [hOp, transition.operation_key, hoPlan,
        (option_eq_iff VmId.Insts.CoreCmpPartialEqVmId vm_id_eq_iff _ _).mpr hVm,
        (option_eq_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId net_slot_id_eq_iff _ _).mpr hSl, bind_tc_ok]

/-! ### 10-11: Terminal C7 proofs (`startup_effect_in_current_abort_direct`, `activation_in_current_abort_direct`) -/

private theorem startup_effect_tail_iff
    (world : World) (effectId : EffectId) (sandbox : SandboxId) (epoch generation : Std.U64)
    (record : SandboxRecord) (op : Operation) (logical : LogicalEffectRecord)
    (origKey : OperationKey) (original : OperationLedgerRecord) (plan : OperationPlan) :
    (do
     let b3 ← ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq op.id origKey.operation
     let abort_relation_ok ← abort_epoch_relation_ok b3 op record.epoch epoch
     let b4 ← is_non_terminal_fence_command effectId.logical.command
     if b4 = true then
       if record.terminal = true then
         let b5 ← core.cmp.PartialEq.ne.trait_default
           Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
         if b5 = true then ok false
         else if abort_relation_ok = true then
           let b6 ← is_startup_operation_kind original.operation.kind
           if b6 = true then
             let b7 ← core.cmp.PartialEq.ne.trait_default
               ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sandbox
             if b7 = true then ok false
             else
               let b8 ← core.cmp.PartialEq.ne.trait_default
                 OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey
               if b8 = true then ok false
               else if (record.generation != generation) = true then ok false
               else if (plan.generation != generation) = true then ok false
               else if (plan.epoch != epoch) = true then ok false
               else
                 let b9 ← startup_command_matches world effectId.logical.command plan record
                 if b9 = true then
                   if logical.current_attempt = effectId.attempt then
                     let b10 := core.option.Option.is_none logical.result
                     if b10 = true then
                       let o5 ← World.effect_status world effectId
                       is_unresolved_effect_status o5
                     else ok false
                   else ok false
                 else ok false
           else ok false
         else ok false
       else ok false
     else if plan.sealed = true then
       if record.terminal = true then
         let b5 ← core.cmp.PartialEq.ne.trait_default
           Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
         if b5 = true then ok false
         else if abort_relation_ok = true then
           let b6 ← is_startup_operation_kind original.operation.kind
           if b6 = true then
             let b7 ← core.cmp.PartialEq.ne.trait_default
               ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sandbox
             if b7 = true then ok false
             else
               let b8 ← core.cmp.PartialEq.ne.trait_default
                 OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey
               if b8 = true then ok false
               else if (record.generation != generation) = true then ok false
               else if (plan.generation != generation) = true then ok false
               else if (plan.epoch != epoch) = true then ok false
               else
                 let b9 ← startup_command_matches world effectId.logical.command plan record
                 if b9 = true then
                   if logical.current_attempt = effectId.attempt then
                     let b10 := core.option.Option.is_none logical.result
                     if b10 = true then
                       let o5 ← World.effect_status world effectId
                       is_unresolved_effect_status o5
                     else ok false
                   else ok false
                 else ok false
           else ok false
         else ok false
       else ok false
     else ok false) = ok true ↔
    ∃ status : Option EffectStatus,
      ((op.id = origKey.operation ∧
        (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
        (∃ f, op.status = OperationStatus.Compensating f) ∧
        record.epoch = epoch) ∨
       (op.id ≠ origKey.operation ∧
        op.kind = OperationKind.Kill ∧
        epoch < record.epoch)) ∧
      (is_non_terminal_fence_command effectId.logical.command = ok true ∨ plan.sealed = true) ∧
      record.terminal = true ∧
      record.phase = Phase.Revoking ∧
      (original.operation.kind = OperationKind.Create ∨
        original.operation.kind = OperationKind.Resume) ∧
      origKey.sandbox = sandbox ∧
      plan.key = origKey ∧
      record.generation = generation ∧
      plan.generation = generation ∧
      plan.epoch = epoch ∧
      startup_command_matches world effectId.logical.command plan record = ok true ∧
      logical.current_attempt = effectId.attempt ∧
      logical.result = none ∧
      store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects effectId = ok status ∧
      (status = some EffectStatus.Dispatched ∨ status = some EffectStatus.OutcomeUnknown) := by
  have hAbortRel : ∀ b3 : Bool, (b3 = true ↔ op.id = origKey.operation) →
      ∃ r, abort_epoch_relation_ok b3 op record.epoch epoch = ok r ∧
        (r = true ↔
          ((op.id = origKey.operation ∧
            (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
            (∃ f, op.status = OperationStatus.Compensating f) ∧
            record.epoch = epoch) ∨
           (op.id ≠ origKey.operation ∧
            op.kind = OperationKind.Kill ∧
            epoch < record.epoch))) := by
    intro b3 hb3
    unfold abort_epoch_relation_ok is_startup_operation_kind is_compensating_status
    cases b3
    · simp only [Bool.false_eq_true] at hb3
      have hNe : op.id ≠ origKey.operation := by intro h; exact absurd (hb3.mpr h) (by decide)
      try dsimp only
      cases hk : op.kind with
      | Kill =>
        dsimp only
        by_cases hLt : epoch < record.epoch
        · have hLt' : epoch.val < record.epoch.val := hLt
          exact ⟨true, by simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
            OperationKind.read_discriminant, hLt'], by simp [hNe, hLt]⟩
        · have hNotLt' : ¬ (epoch.val < record.epoch.val) := hLt
          exact ⟨false, by simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
            OperationKind.read_discriminant, hNotLt'], by simp [hNe, hLt]⟩
      | _ => exact ⟨false, by simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
        OperationKind.read_discriminant], by simp [hNe]⟩
    · have hEq : op.id = origKey.operation := hb3.mp rfl
      try dsimp only
      cases hk : op.kind with
      | Pause | Kill => exact ⟨false, by simp, by simp [hEq]⟩
      | Create | Resume =>
        dsimp only
        cases hs : op.status with
        | Compensating f =>
          dsimp only
          by_cases hEp : record.epoch = epoch
          · exact ⟨true, by simp [hEp], by simp [hEq, hEp]⟩
          · exact ⟨false, by simp [hEp], by simp [hEq, hEp]⟩
        | _ => exact ⟨false, by simp, by simp [hEq]⟩
  have hb3Tot : ∃ b3, ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq op.id origKey.operation = ok b3 :=
    ⟨_, rfl⟩
  rcases hb3Tot with ⟨b3, hb3⟩
  rw [hb3, bind_tc_ok]
  rcases hAbortRel b3 (by
    rcases operation_id_eq_iff op.id origKey.operation with ⟨hf, hb'⟩
    exact ⟨fun h => hf (by rw [hb3, h]), fun h => Result.ok_injective (hb3.symm.trans (hb' h))⟩) with ⟨rAb, hrAb, hrAbIff⟩
  rw [hrAb, bind_tc_ok]
  have hNonTermTot : ∃ b4, is_non_terminal_fence_command effectId.logical.command = ok b4 := by
    cases effectId.logical.command <;> exact ⟨_, rfl⟩
  rcases hNonTermTot with ⟨b4, hb4⟩
  rw [hb4, bind_tc_ok]
  have hCommon : ∀ (guardOk : Bool),
      (guardOk = true ↔
        (is_non_terminal_fence_command effectId.logical.command = ok true ∨ plan.sealed = true)) →
      ((if guardOk = true then
          if record.terminal = true then
            do
            let b5 ← core.cmp.PartialEq.ne.trait_default
              Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
            if b5 = true then ok false
            else if rAb = true then
              let b6 ← is_startup_operation_kind original.operation.kind
              if b6 = true then
                let b7 ← core.cmp.PartialEq.ne.trait_default
                  ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sandbox
                if b7 = true then ok false
                else
                  let b8 ← core.cmp.PartialEq.ne.trait_default
                    OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey
                  if b8 = true then ok false
                  else if (record.generation != generation) = true then ok false
                  else if (plan.generation != generation) = true then ok false
                  else if (plan.epoch != epoch) = true then ok false
                  else
                    let b9 ← startup_command_matches world effectId.logical.command plan record
                    if b9 = true then
                      if logical.current_attempt = effectId.attempt then
                        let b10 := core.option.Option.is_none logical.result
                        if b10 = true then
                          let o5 ← World.effect_status world effectId
                          is_unresolved_effect_status o5
                        else ok false
                      else ok false
                    else ok false
              else ok false
            else ok false
          else ok false
        else ok false) = ok true ↔
       ∃ status : Option EffectStatus,
         ((op.id = origKey.operation ∧
           (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
           (∃ f, op.status = OperationStatus.Compensating f) ∧
           record.epoch = epoch) ∨
          (op.id ≠ origKey.operation ∧
           op.kind = OperationKind.Kill ∧
           epoch < record.epoch)) ∧
         (is_non_terminal_fence_command effectId.logical.command = ok true ∨ plan.sealed = true) ∧
         record.terminal = true ∧
         record.phase = Phase.Revoking ∧
         (original.operation.kind = OperationKind.Create ∨
           original.operation.kind = OperationKind.Resume) ∧
         origKey.sandbox = sandbox ∧
         plan.key = origKey ∧
         record.generation = generation ∧
         plan.generation = generation ∧
         plan.epoch = epoch ∧
         startup_command_matches world effectId.logical.command plan record = ok true ∧
         logical.current_attempt = effectId.attempt ∧
         logical.result = none ∧
         store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects effectId = ok status ∧
         (status = some EffectStatus.Dispatched ∨ status = some EffectStatus.OutcomeUnknown)) := by
    intro guardOk hGuardIff
    cases guardOk
    · simp only [Bool.false_eq_true, ↓reduceIte]
      constructor
      · intro h; exact absurd (Result.ok_injective h) (by decide)
      · rintro ⟨_, _, hG, _⟩
        exact absurd (hGuardIff.mpr hG) (by decide)
    · simp only [↓reduceIte]
      have hGTrue : is_non_terminal_fence_command effectId.logical.command = ok true ∨ plan.sealed = true :=
        hGuardIff.mp rfl
      constructor
      · intro hOk
        cases hTerm : record.terminal
        · simp [hTerm] at hOk
        · simp only [hTerm, ↓reduceIte] at hOk
          rcases bind_eq_ok hOk with ⟨b5, hb5, hOk2⟩
          cases b5
          · simp only [Bool.false_eq_true, ↓reduceIte] at hOk2
            have hPh := (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mp hb5
            cases rAb
            · simp at hOk2
            · simp only [↓reduceIte] at hOk2
              have hAb := hrAbIff.mp rfl
              rcases bind_eq_ok hOk2 with ⟨b6, hb6, hOk3⟩
              cases b6
              · simp at hOk3
              · simp only [↓reduceIte] at hOk3
                have hOrigK : original.operation.kind = OperationKind.Create ∨
                    original.operation.kind = OperationKind.Resume := by
                  cases hk : original.operation.kind <;> rw [hk] at hb6 <;>
                    simp [is_startup_operation_kind, Result.ok.injEq] at hb6 <;> simp
                rcases bind_eq_ok hOk3 with ⟨b7, hb7, hOk4⟩
                cases b7
                · simp only [Bool.false_eq_true, ↓reduceIte] at hOk4
                  have hOSb := (partial_eq_ne_eq_false_iff _ sandbox_id_eq_iff sandbox_id_eq_tot _ _).mp hb7
                  rcases bind_eq_ok hOk4 with ⟨b8, hb8, hOk5⟩
                  cases b8
                  · simp only [Bool.false_eq_true, ↓reduceIte] at hOk5
                    have hPK := (partial_eq_ne_eq_false_iff _ operation_key_eq_iff operation_key_eq_tot _ _).mp hb8
                    by_cases hRGen : record.generation = generation
                    · simp only [hRGen, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk5
                      by_cases hPGen : plan.generation = generation
                      · simp only [hPGen, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk5
                        by_cases hPEp : plan.epoch = epoch
                        · simp only [hPEp, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk5
                          rcases bind_eq_ok hOk5 with ⟨cm, hcm, hOk6⟩
                          cases cm
                          · simp at hOk6
                          · simp only [↓reduceIte] at hOk6
                            by_cases hAtt : logical.current_attempt = effectId.attempt
                            · simp only [hAtt, ↓reduceIte] at hOk6
                              cases hRes : logical.result
                              · simp only [hRes, core.option.Option.is_none] at hOk6
                                rcases bind_eq_ok hOk6 with ⟨st, hst, hUnres⟩
                                unfold World.effect_status at hst
                                rw [store_get_copy_eq_get] at hst
                                refine ⟨st, hAb, hGTrue, rfl, hPh, hOrigK, hOSb, hPK, hRGen, hPGen,
                                  hPEp, hcm, hAtt, rfl, hst, ?_⟩
                                cases st with
                                | none => simp [is_unresolved_effect_status] at hUnres
                                | some es =>
                                  cases es <;> simp [is_unresolved_effect_status] at hUnres <;> simp
                              · simp [hRes, core.option.Option.is_none] at hOk6
                            · simp [hAtt] at hOk6
                        · simp [hPEp] at hOk5
                      · simp [hPGen] at hOk5
                    · simp [hRGen] at hOk5
                  · simp at hOk5
                · simp at hOk4
          · simp at hOk2
      · rintro ⟨st, hAb, _, hTerm, hPh, hOrigK, hOSb, hPK, hRGen, hPGen, hPEp,
          hcm, hAtt, hRes, hGet, hSt⟩
        have hB5 : core.cmp.PartialEq.ne.trait_default
            Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking = ok false :=
          (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mpr hPh
        have hB6 : is_startup_operation_kind original.operation.kind = ok true := by
          cases hOrigK with
          | inl hC => simp [is_startup_operation_kind, hC]
          | inr hR => simp [is_startup_operation_kind, hR]
        have hB7 : core.cmp.PartialEq.ne.trait_default
            ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sandbox = ok false :=
          (partial_eq_ne_eq_false_iff _ sandbox_id_eq_iff sandbox_id_eq_tot _ _).mpr hOSb
        have hB8 : core.cmp.PartialEq.ne.trait_default
            OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey = ok false :=
          (partial_eq_ne_eq_false_iff _ operation_key_eq_iff operation_key_eq_tot _ _).mpr hPK
        have hRabTrue : rAb = true := hrAbIff.mpr hAb
        have hGetCopy : World.effect_status world effectId = ok st := by
          unfold World.effect_status
          rw [store_get_copy_eq_get]
          exact hGet
        simp only [hTerm, ↓reduceIte, hB5, Bool.false_eq_true, hRabTrue, hB6, hB7, hB8,
          hRGen, hPGen, hPEp, bne_self_eq_false, hcm, hAtt, hRes, core.option.Option.is_none,
          hGetCopy, bind_tc_ok]
        rcases hSt with rfl | rfl <;> rfl
  cases b4
  · simp only [Bool.false_eq_true, ↓reduceIte]
    simpa [hb4, Result.ok.injEq, Bool.false_eq_true] using
      hCommon plan.sealed (by simp [hb4, Result.ok.injEq, Bool.false_eq_true])
  · simp only [↓reduceIte]
    simpa [hb4] using hCommon true (by simp [hb4])

@[qedup.proof of := StartupEffectInCurrentAbortIff]
theorem startup_effect_in_current_abort_iff_ok : StartupEffectInCurrentAbortIff := by
  intro world effectId
  unfold startup_effect_in_current_abort_direct
  have hCmd : EffectId.command effectId = ok effectId.logical.command := rfl
  rw [hCmd, bind_tc_ok]
  constructor
  · intro hOk
    rcases bind_eq_ok hOk with ⟨oSc, hoSc, hOk1⟩
    cases oSc with
    | none => simp at hOk1
    | some t =>
      rcases t with ⟨sb, ep, gen⟩
      dsimp only at hOk1
      rcases bind_eq_ok hOk1 with ⟨oRec, hoRec, hOk2⟩
      unfold World.sandbox_record at hoRec
      cases oRec with
      | none => simp at hOk2
      | some record =>
        dsimp only at hOk2
        cases hOp : record.current_operation with
        | none => simp [hOp] at hOk2
        | some op =>
          rw [hOp] at hOk2
          dsimp only at hOk2
          rcases bind_eq_ok hOk2 with ⟨oLog, hoLog, hOk3⟩
          unfold World.logical_effect at hoLog
          rw [store_get_copy_eq_get] at hoLog
          cases oLog with
          | none => simp at hOk3
          | some logical =>
            dsimp only at hOk3
            cases hOrig : logical.origin with
            | Maintenance _ => simp [hOrig] at hOk3
            | Operation origKey =>
              rw [hOrig] at hOk3
              dsimp only at hOk3
              rcases bind_eq_ok hOk3 with ⟨oOrig, hoOrig, hOk4⟩
              unfold World.operation_record at hoOrig
              cases oOrig with
              | none => simp at hOk4
              | some original =>
                rcases bind_eq_ok hOk4 with ⟨oPlan, hoPlan, hOk5⟩
                unfold World.operation_plan at hoPlan
                cases oPlan with
                | none => simp at hOk5
                | some plan =>
                  rcases bind_eq_ok hOk5 with ⟨bRes, hbRes, hOk6⟩
                  have hbResIff : bRes = true ↔ original.operation.kind = OperationKind.Resume := by
                    rw [← operation_kind_eq_iff, hbRes, Result.ok.injEq]
                  have hRest : ∀ (hPrepRes :
                        original.operation.kind = OperationKind.Resume →
                        is_prepare_command effectId.logical.command = ok true →
                        resumed_prepare_origin world original plan effectId.logical.command record = ok true),
                      (do
                        let b3 ← ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq op.id origKey.operation
                        let abort_relation_ok ← abort_epoch_relation_ok b3 op record.epoch ep
                        let b4 ← is_non_terminal_fence_command effectId.logical.command
                        if b4 = true then
                          if record.terminal = true then
                            let b5 ← core.cmp.PartialEq.ne.trait_default
                              Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                            if b5 = true then ok false
                            else if abort_relation_ok = true then
                              let b6 ← is_startup_operation_kind original.operation.kind
                              if b6 = true then
                                let b7 ← core.cmp.PartialEq.ne.trait_default
                                  ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sb
                                if b7 = true then ok false
                                else
                                  let b8 ← core.cmp.PartialEq.ne.trait_default
                                    OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey
                                  if b8 = true then ok false
                                  else if (record.generation != gen) = true then ok false
                                  else if (plan.generation != gen) = true then ok false
                                  else if (plan.epoch != ep) = true then ok false
                                  else
                                    let b9 ← startup_command_matches world effectId.logical.command plan record
                                    if b9 = true then
                                      if logical.current_attempt = effectId.attempt then
                                        let b10 := core.option.Option.is_none logical.result
                                        if b10 = true then
                                          let o5 ← World.effect_status world effectId
                                          is_unresolved_effect_status o5
                                        else ok false
                                      else ok false
                                    else ok false
                              else ok false
                            else ok false
                          else ok false
                        else if plan.sealed = true then
                          if record.terminal = true then
                            let b5 ← core.cmp.PartialEq.ne.trait_default
                              Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                            if b5 = true then ok false
                            else if abort_relation_ok = true then
                              let b6 ← is_startup_operation_kind original.operation.kind
                              if b6 = true then
                                let b7 ← core.cmp.PartialEq.ne.trait_default
                                  ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sb
                                if b7 = true then ok false
                                else
                                  let b8 ← core.cmp.PartialEq.ne.trait_default
                                    OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey
                                  if b8 = true then ok false
                                  else if (record.generation != gen) = true then ok false
                                  else if (plan.generation != gen) = true then ok false
                                  else if (plan.epoch != ep) = true then ok false
                                  else
                                    let b9 ← startup_command_matches world effectId.logical.command plan record
                                    if b9 = true then
                                      if logical.current_attempt = effectId.attempt then
                                        let b10 := core.option.Option.is_none logical.result
                                        if b10 = true then
                                          let o5 ← World.effect_status world effectId
                                          is_unresolved_effect_status o5
                                        else ok false
                                      else ok false
                                    else ok false
                              else ok false
                            else ok false
                          else ok false
                        else ok false) = ok true →
                      ∃ (sandbox : SandboxId) (epoch generation : Std.U64)
                        (record : SandboxRecord) (op : Operation)
                        (logical : LogicalEffectRecord) (origKey : OperationKey)
                        (original : OperationLedgerRecord) (plan : OperationPlan)
                        (status : Option EffectStatus),
                        startup_command_scope world effectId.logical.command =
                          ok (some (sandbox, epoch, generation)) ∧
                        store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
                          ok (some record) ∧
                        record.current_operation = some op ∧
                        store.Store.get LogicalEffectId.Insts.CoreCmpPartialEqLogicalEffectId
                          world.logical_effects effectId.logical = ok (some logical) ∧
                        logical.origin = EffectOrigin.Operation origKey ∧
                        store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
                          world.operations origKey = ok (some original) ∧
                        store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
                          world.operation_plans origKey = ok (some plan) ∧
                        (original.operation.kind = OperationKind.Resume →
                          is_prepare_command effectId.logical.command = ok true →
                          resumed_prepare_origin world original plan effectId.logical.command record = ok true) ∧
                        ((op.id = origKey.operation ∧
                          (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
                          (∃ f, op.status = OperationStatus.Compensating f) ∧
                          record.epoch = epoch) ∨
                         (op.id ≠ origKey.operation ∧
                          op.kind = OperationKind.Kill ∧
                          epoch < record.epoch)) ∧
                        (is_non_terminal_fence_command effectId.logical.command = ok true ∨
                          plan.sealed = true) ∧
                        record.terminal = true ∧
                        record.phase = Phase.Revoking ∧
                        (original.operation.kind = OperationKind.Create ∨
                          original.operation.kind = OperationKind.Resume) ∧
                        origKey.sandbox = sandbox ∧
                        plan.key = origKey ∧
                        record.generation = generation ∧
                        plan.generation = generation ∧
                        plan.epoch = epoch ∧
                        startup_command_matches world effectId.logical.command plan record = ok true ∧
                        logical.current_attempt = effectId.attempt ∧
                        logical.result = none ∧
                        store.Store.get EffectId.Insts.CoreCmpPartialEqEffectId world.effects effectId =
                          ok status ∧
                        (status = some EffectStatus.Dispatched ∨ status = some EffectStatus.OutcomeUnknown) := by
                    intro hPrepRes hTail
                    rcases (startup_effect_tail_iff world effectId sb ep gen record op logical origKey original plan).mp hTail with
                      ⟨st, hAb, hNonTerm, hTerm, hPh, hOrigK, hOSb, hPK, hRGen, hPGen, hPEp, hcm, hAtt, hRes, hStGet, hSt⟩
                    exact ⟨sb, ep, gen, record, op, logical, origKey, original, plan, st,
                      hoSc, hoRec, hOp, hoLog, hOrig, hoOrig, hoPlan, hPrepRes, hAb, hNonTerm, hTerm,
                      hPh, hOrigK, hOSb, hPK, hRGen, hPGen, hPEp, hcm, hAtt, hRes, hStGet, hSt⟩
                  cases bRes
                  · simp only [Bool.false_eq_true, ↓reduceIte] at hOk6
                    have hNotRes : original.operation.kind ≠ OperationKind.Resume := by
                      intro hR; exact absurd (hbResIff.mpr hR) (by decide)
                    exact hRest (fun hR _ => absurd hR hNotRes) hOk6
                  · simp only [↓reduceIte] at hOk6
                    have hIsRes : original.operation.kind = OperationKind.Resume := hbResIff.mp rfl
                    rcases bind_eq_ok hOk6 with ⟨bPrep, hbPrep, hOk7⟩
                    cases bPrep
                    · simp only [Bool.false_eq_true, ↓reduceIte] at hOk7
                      have hNotPrep : is_prepare_command effectId.logical.command ≠ ok true := by
                        intro hP; rw [hP] at hbPrep; exact absurd (Result.ok_injective hbPrep) (by decide)
                      exact hRest (fun _ hP => absurd hP hNotPrep) hOk7
                    · simp only [↓reduceIte] at hOk7
                      rcases bind_eq_ok hOk7 with ⟨b2, hb2, hOk8⟩
                      cases b2
                      · simp at hOk8
                      · simp only [↓reduceIte] at hOk8
                        exact hRest (fun _ _ => hb2) hOk8
  · rintro ⟨sb, ep, gen, record, op, logical, origKey, original, plan, st,
      hoSc, hoRec, hOp, hoLog, hOrig, hoOrig, hoPlan, hPrepRes, hAb, hNonTerm, hTerm,
      hPh, hOrigK, hOSb, hPK, hRGen, hPGen, hPEp, hcm, hAtt, hRes, hStGet, hSt⟩
    have hoSc' : startup_command_scope world effectId.logical.command = ok (some (sb, ep, gen)) := hoSc
    have hoRec' : World.sandbox_record world sb = ok (some record) := hoRec
    have hoLog' : World.logical_effect world effectId.logical = ok (some logical) := by
      unfold World.logical_effect; rw [store_get_copy_eq_get]; exact hoLog
    have hoOrig' : World.operation_record world origKey = ok (some original) := hoOrig
    have hoPlan' : World.operation_plan world origKey = ok (some plan) := hoPlan
    have hTail :
        (do
          let b3 ← ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq op.id origKey.operation
          let abort_relation_ok ← abort_epoch_relation_ok b3 op record.epoch ep
          let b4 ← is_non_terminal_fence_command effectId.logical.command
          if b4 = true then
            if record.terminal = true then
              let b5 ← core.cmp.PartialEq.ne.trait_default
                Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
              if b5 = true then ok false
              else if abort_relation_ok = true then
                let b6 ← is_startup_operation_kind original.operation.kind
                if b6 = true then
                  let b7 ← core.cmp.PartialEq.ne.trait_default
                    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sb
                  if b7 = true then ok false
                  else
                    let b8 ← core.cmp.PartialEq.ne.trait_default
                      OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey
                    if b8 = true then ok false
                    else if (record.generation != gen) = true then ok false
                    else if (plan.generation != gen) = true then ok false
                    else if (plan.epoch != ep) = true then ok false
                    else
                      let b9 ← startup_command_matches world effectId.logical.command plan record
                      if b9 = true then
                        if logical.current_attempt = effectId.attempt then
                          let b10 := core.option.Option.is_none logical.result
                          if b10 = true then
                            let o5 ← World.effect_status world effectId
                            is_unresolved_effect_status o5
                          else ok false
                        else ok false
                      else ok false
                else ok false
              else ok false
            else ok false
          else if plan.sealed = true then
            if record.terminal = true then
              let b5 ← core.cmp.PartialEq.ne.trait_default
                Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
              if b5 = true then ok false
              else if abort_relation_ok = true then
                let b6 ← is_startup_operation_kind original.operation.kind
                if b6 = true then
                  let b7 ← core.cmp.PartialEq.ne.trait_default
                    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId origKey.sandbox sb
                  if b7 = true then ok false
                  else
                    let b8 ← core.cmp.PartialEq.ne.trait_default
                      OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key origKey
                    if b8 = true then ok false
                    else if (record.generation != gen) = true then ok false
                    else if (plan.generation != gen) = true then ok false
                    else if (plan.epoch != ep) = true then ok false
                    else
                      let b9 ← startup_command_matches world effectId.logical.command plan record
                      if b9 = true then
                        if logical.current_attempt = effectId.attempt then
                          let b10 := core.option.Option.is_none logical.result
                          if b10 = true then
                            let o5 ← World.effect_status world effectId
                            is_unresolved_effect_status o5
                          else ok false
                        else ok false
                      else ok false
                else ok false
              else ok false
            else ok false
          else ok false) = ok true :=
      (startup_effect_tail_iff world effectId sb ep gen record op logical origKey original plan).mpr
        ⟨st, hAb, hNonTerm, hTerm, hPh, hOrigK, hOSb, hPK, hRGen, hPGen, hPEp, hcm, hAtt, hRes, hStGet, hSt⟩
    rw [hoSc', bind_tc_ok]
    change (do
      let o1 ← World.sandbox_record world sb
      match o1 with
      | none => ok false
      | some record =>
        match record.current_operation with
        | none => ok false
        | some operation => do
          let o2 ← World.logical_effect world effectId.logical
          match o2 with
          | none => ok false
          | some logical =>
            match logical.origin with
            | EffectOrigin.Operation original_key =>
              let o3 ← World.operation_record world original_key
              match o3 with
              | none => ok false
              | some original =>
                let o4 ← World.operation_plan world original_key
                match o4 with
                | none => ok false
                | some plan =>
                  let b ← OperationKind.Insts.CoreCmpPartialEqOperationKind.eq
                    original.operation.kind OperationKind.Resume
                  if b = true then
                    let b1 ← is_prepare_command effectId.logical.command
                    if b1 = true then
                      let b2 ← resumed_prepare_origin world original plan effectId.logical.command record
                      if b2 = true then
                        let b3 ← ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq
                          operation.id original_key.operation
                        let abort_relation_ok ← abort_epoch_relation_ok b3 operation record.epoch ep
                        let b4 ← is_non_terminal_fence_command effectId.logical.command
                        if b4 = true then
                          if record.terminal = true then
                            let b5 ← core.cmp.PartialEq.ne.trait_default
                              Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                            if b5 = true then ok false
                            else if abort_relation_ok = true then
                              let b6 ← is_startup_operation_kind original.operation.kind
                              if b6 = true then
                                let b7 ← core.cmp.PartialEq.ne.trait_default
                                  ids.SandboxId.Insts.CoreCmpPartialEqSandboxId original_key.sandbox sb
                                if b7 = true then ok false
                                else
                                  let b8 ← core.cmp.PartialEq.ne.trait_default
                                    OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key original_key
                                  if b8 = true then ok false
                                  else if (record.generation != gen) = true then ok false
                                  else if (plan.generation != gen) = true then ok false
                                  else if (plan.epoch != ep) = true then ok false
                                  else
                                    let b9 ← startup_command_matches world effectId.logical.command plan record
                                    if b9 = true then
                                      if logical.current_attempt = effectId.attempt then
                                        let b10 := core.option.Option.is_none logical.result
                                        if b10 = true then
                                          let o5 ← World.effect_status world effectId
                                          is_unresolved_effect_status o5
                                        else ok false
                                      else ok false
                                    else ok false
                              else ok false
                            else ok false
                          else ok false
                        else if plan.sealed = true then
                          if record.terminal = true then
                            let b5 ← core.cmp.PartialEq.ne.trait_default
                              Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                            if b5 = true then ok false
                            else if abort_relation_ok = true then
                              let b6 ← is_startup_operation_kind original.operation.kind
                              if b6 = true then
                                let b7 ← core.cmp.PartialEq.ne.trait_default
                                  ids.SandboxId.Insts.CoreCmpPartialEqSandboxId original_key.sandbox sb
                                if b7 = true then ok false
                                else
                                  let b8 ← core.cmp.PartialEq.ne.trait_default
                                    OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key original_key
                                  if b8 = true then ok false
                                  else if (record.generation != gen) = true then ok false
                                  else if (plan.generation != gen) = true then ok false
                                  else if (plan.epoch != ep) = true then ok false
                                  else
                                    let b9 ← startup_command_matches world effectId.logical.command plan record
                                    if b9 = true then
                                      if logical.current_attempt = effectId.attempt then
                                        let b10 := core.option.Option.is_none logical.result
                                        if b10 = true then
                                          let o5 ← World.effect_status world effectId
                                          is_unresolved_effect_status o5
                                        else ok false
                                      else ok false
                                    else ok false
                              else ok false
                            else ok false
                          else ok false
                        else ok false
                      else ok false
                    else
                      let b2 ← ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq
                        operation.id original_key.operation
                      let abort_relation_ok ← abort_epoch_relation_ok b2 operation record.epoch ep
                      let b3 ← is_non_terminal_fence_command effectId.logical.command
                      if b3 = true then
                        if record.terminal = true then
                          let b4 ← core.cmp.PartialEq.ne.trait_default
                            Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                          if b4 = true then ok false
                          else if abort_relation_ok = true then
                            let b5 ← is_startup_operation_kind original.operation.kind
                            if b5 = true then
                              let b6 ← core.cmp.PartialEq.ne.trait_default
                                ids.SandboxId.Insts.CoreCmpPartialEqSandboxId original_key.sandbox sb
                              if b6 = true then ok false
                              else
                                let b7 ← core.cmp.PartialEq.ne.trait_default
                                  OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key original_key
                                if b7 = true then ok false
                                else if (record.generation != gen) = true then ok false
                                else if (plan.generation != gen) = true then ok false
                                else if (plan.epoch != ep) = true then ok false
                                else
                                  let b8 ← startup_command_matches world effectId.logical.command plan record
                                  if b8 = true then
                                    if logical.current_attempt = effectId.attempt then
                                      let b9 := core.option.Option.is_none logical.result
                                      if b9 = true then
                                        let o5 ← World.effect_status world effectId
                                        is_unresolved_effect_status o5
                                      else ok false
                                    else ok false
                                  else ok false
                            else ok false
                          else ok false
                        else ok false
                      else if plan.sealed = true then
                        if record.terminal = true then
                          let b4 ← core.cmp.PartialEq.ne.trait_default
                            Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                          if b4 = true then ok false
                          else if abort_relation_ok = true then
                            let b5 ← is_startup_operation_kind original.operation.kind
                            if b5 = true then
                              let b6 ← core.cmp.PartialEq.ne.trait_default
                                ids.SandboxId.Insts.CoreCmpPartialEqSandboxId original_key.sandbox sb
                              if b6 = true then ok false
                              else
                                let b7 ← core.cmp.PartialEq.ne.trait_default
                                  OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key original_key
                                if b7 = true then ok false
                                else if (record.generation != gen) = true then ok false
                                else if (plan.generation != gen) = true then ok false
                                else if (plan.epoch != ep) = true then ok false
                                else
                                  let b8 ← startup_command_matches world effectId.logical.command plan record
                                  if b8 = true then
                                    if logical.current_attempt = effectId.attempt then
                                      let b9 := core.option.Option.is_none logical.result
                                      if b9 = true then
                                        let o5 ← World.effect_status world effectId
                                        is_unresolved_effect_status o5
                                      else ok false
                                    else ok false
                                  else ok false
                            else ok false
                          else ok false
                        else ok false
                      else ok false
                  else
                    let b2 ← ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq
                      operation.id original_key.operation
                    let abort_relation_ok ← abort_epoch_relation_ok b2 operation record.epoch ep
                    let b3 ← is_non_terminal_fence_command effectId.logical.command
                    if b3 = true then
                      if record.terminal = true then
                        let b4 ← core.cmp.PartialEq.ne.trait_default
                          Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                        if b4 = true then ok false
                        else if abort_relation_ok = true then
                          let b5 ← is_startup_operation_kind original.operation.kind
                          if b5 = true then
                            let b6 ← core.cmp.PartialEq.ne.trait_default
                              ids.SandboxId.Insts.CoreCmpPartialEqSandboxId original_key.sandbox sb
                            if b6 = true then ok false
                            else
                              let b7 ← core.cmp.PartialEq.ne.trait_default
                                OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key original_key
                              if b7 = true then ok false
                              else if (record.generation != gen) = true then ok false
                              else if (plan.generation != gen) = true then ok false
                              else if (plan.epoch != ep) = true then ok false
                              else
                                let b8 ← startup_command_matches world effectId.logical.command plan record
                                if b8 = true then
                                  if logical.current_attempt = effectId.attempt then
                                    let b9 := core.option.Option.is_none logical.result
                                    if b9 = true then
                                      let o5 ← World.effect_status world effectId
                                      is_unresolved_effect_status o5
                                    else ok false
                                  else ok false
                                else ok false
                          else ok false
                        else ok false
                      else ok false
                    else if plan.sealed = true then
                      if record.terminal = true then
                        let b4 ← core.cmp.PartialEq.ne.trait_default
                          Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                        if b4 = true then ok false
                        else if abort_relation_ok = true then
                          let b5 ← is_startup_operation_kind original.operation.kind
                          if b5 = true then
                            let b6 ← core.cmp.PartialEq.ne.trait_default
                              ids.SandboxId.Insts.CoreCmpPartialEqSandboxId original_key.sandbox sb
                            if b6 = true then ok false
                            else
                              let b7 ← core.cmp.PartialEq.ne.trait_default
                                OperationKey.Insts.CoreCmpPartialEqOperationKey plan.key original_key
                              if b7 = true then ok false
                              else if (record.generation != gen) = true then ok false
                              else if (plan.generation != gen) = true then ok false
                              else if (plan.epoch != ep) = true then ok false
                              else
                                let b8 ← startup_command_matches world effectId.logical.command plan record
                                if b8 = true then
                                  if logical.current_attempt = effectId.attempt then
                                    let b9 := core.option.Option.is_none logical.result
                                    if b9 = true then
                                      let o5 ← World.effect_status world effectId
                                      is_unresolved_effect_status o5
                                    else ok false
                                  else ok false
                                else ok false
                          else ok false
                        else ok false
                      else ok false
                    else ok false
            | EffectOrigin.Maintenance _ => ok false) = ok true
    rw [hoRec', bind_tc_ok]
    dsimp only
    rw [hOp]
    dsimp only
    rw [hoLog', bind_tc_ok]
    dsimp only
    rw [hOrig]
    dsimp only
    rw [hoOrig', bind_tc_ok]
    dsimp only
    rw [hoPlan', bind_tc_ok]
    dsimp only
    cases hOrigK with
    | inl hCreate =>
      have hNeRes : OperationKind.Insts.CoreCmpPartialEqOperationKind.eq
          original.operation.kind OperationKind.Resume = ok false := by
        simp [hCreate, OperationKind.Insts.CoreCmpPartialEqOperationKind.eq, OperationKind.read_discriminant]
      simpa [hNeRes, bind_tc_ok] using hTail
    | inr hResume =>
      have hEqRes : OperationKind.Insts.CoreCmpPartialEqOperationKind.eq
          original.operation.kind OperationKind.Resume = ok true :=
        (operation_kind_eq_iff _ _).mpr hResume
      have hPrepTot : ∃ b, is_prepare_command effectId.logical.command = ok b := by
        cases effectId.logical.command <;> exact ⟨_, rfl⟩
      rcases hPrepTot with ⟨bPrep, hbPrep⟩
      cases bPrep
      · simpa [hEqRes, hbPrep, bind_tc_ok] using hTail
      · have hPrepOk := hPrepRes hResume hbPrep
        simpa [hEqRes, hbPrep, hPrepOk, bind_tc_ok] using hTail

private theorem activation_plans_and_resources_ok_iff
    (world : World) (record : SandboxRecord) (plan currentPlan : OperationPlan)
    (logical : LogicalEffectRecord) (effectId : EffectId) (origKey : OperationKey)
    (sandbox : SandboxId) (epoch generation : Std.U64) (vm : VmId) (slot : NetSlotId) :
    activation_plans_and_resources_ok world record plan currentPlan logical effectId
      origKey sandbox epoch generation vm slot = ok true ↔
      plan.key = origKey ∧
      plan.sealed = true ∧
      plan.epoch = epoch ∧
      plan.generation = generation ∧
      plan.vm = some vm ∧
      plan.slot = some slot ∧
      vm ∈ plan.stop_vms.val ∧
      slot ∈ plan.close_slots.val ∧
      vm ∈ currentPlan.stop_vms.val ∧
      slot ∈ currentPlan.close_slots.val ∧
      logical.current_attempt = effectId.attempt ∧
      logical.result = none ∧
      activation_resources_match world record sandbox generation vm slot = ok true := by
  unfold activation_plans_and_resources_ok
  constructor
  · intro hOk
    rcases bind_eq_ok hOk with ⟨b, hb, hOk1⟩
    cases b
    · simp only [Bool.false_eq_true, ↓reduceIte] at hOk1
      have hPK := (partial_eq_ne_eq_false_iff _ operation_key_eq_iff operation_key_eq_tot _ _).mp hb
      cases hSeal : plan.sealed
      · simp [hSeal] at hOk1
      · simp only [hSeal, ↓reduceIte] at hOk1
        by_cases hEp : plan.epoch = epoch
        · simp only [hEp, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk1
          by_cases hGen : plan.generation = generation
          · simp only [hGen, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk1
            rcases bind_eq_ok hOk1 with ⟨b1, hb1, hOk2⟩
            cases b1
            · simp only [Bool.false_eq_true, ↓reduceIte] at hOk2
              have hVm := (partial_eq_ne_eq_false_iff _
                (option_eq_iff _ vm_id_eq_iff) (option_eq_tot _ vm_id_eq_tot) _ _).mp hb1
              rcases bind_eq_ok hOk2 with ⟨b2, hb2, hOk3⟩
              cases b2
              · simp only [Bool.false_eq_true, ↓reduceIte] at hOk3
                have hSl := (partial_eq_ne_eq_false_iff _
                  (option_eq_iff _ net_slot_id_eq_iff) (option_eq_tot _ net_slot_id_eq_tot) _ _).mp hb2
                rcases bind_eq_ok hOk3 with ⟨b3, hb3, hOk4⟩
                cases b3
                · simp at hOk4
                · simp only [↓reduceIte] at hOk4
                  have hIn1 := (slice_contains_iff VmId.Insts.CoreCmpPartialEqVmId
                    vm_id_eq_iff vm_id_eq_tot (alloc.vec.Vec.deref plan.stop_vms) vm).mp hb3
                  rcases bind_eq_ok hOk4 with ⟨b4, hb4, hOk5⟩
                  cases b4
                  · simp at hOk5
                  · simp only [↓reduceIte] at hOk5
                    have hIn2 := (slice_contains_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId
                      net_slot_id_eq_iff net_slot_id_eq_tot (alloc.vec.Vec.deref plan.close_slots) slot).mp hb4
                    rcases bind_eq_ok hOk5 with ⟨b5, hb5, hOk6⟩
                    cases b5
                    · simp at hOk6
                    · simp only [↓reduceIte] at hOk6
                      have hIn3 := (slice_contains_iff VmId.Insts.CoreCmpPartialEqVmId
                        vm_id_eq_iff vm_id_eq_tot (alloc.vec.Vec.deref currentPlan.stop_vms) vm).mp hb5
                      rcases bind_eq_ok hOk6 with ⟨b6, hb6, hOk7⟩
                      cases b6
                      · simp at hOk7
                      · simp only [↓reduceIte] at hOk7
                        have hIn4 := (slice_contains_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId
                          net_slot_id_eq_iff net_slot_id_eq_tot
                          (alloc.vec.Vec.deref currentPlan.close_slots) slot).mp hb6
                        by_cases hAtt : logical.current_attempt = effectId.attempt
                        · simp only [hAtt, ↓reduceIte] at hOk7
                          cases hRes : logical.result
                          · simp only [hRes, core.option.Option.is_none] at hOk7
                            exact ⟨hPK, rfl, hEp, hGen, hVm, hSl,
                              by simpa [alloc.vec.Vec.deref] using hIn1,
                              by simpa [alloc.vec.Vec.deref] using hIn2,
                              by simpa [alloc.vec.Vec.deref] using hIn3,
                              by simpa [alloc.vec.Vec.deref] using hIn4,
                              hAtt, rfl, hOk7⟩
                          · simp [hRes, core.option.Option.is_none] at hOk7
                        · simp [hAtt] at hOk7
              · simp at hOk3
            · simp at hOk2
          · simp [hGen] at hOk1
        · simp [hEp] at hOk1
    · simp at hOk1
  · rintro ⟨hPK, hSeal, hEp, hGen, hVm, hSl, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
    have hb := (partial_eq_ne_eq_false_iff OperationKey.Insts.CoreCmpPartialEqOperationKey
      operation_key_eq_iff operation_key_eq_tot _ _).mpr hPK
    have hb1 := (partial_eq_ne_eq_false_iff
      (core.option.Option.Insts.CoreCmpPartialEqOption VmId.Insts.CoreCmpPartialEqVmId)
      (option_eq_iff _ vm_id_eq_iff) (option_eq_tot _ vm_id_eq_tot) _ _).mpr hVm
    have hb2 := (partial_eq_ne_eq_false_iff
      (core.option.Option.Insts.CoreCmpPartialEqOption NetSlotId.Insts.CoreCmpPartialEqNetSlotId)
      (option_eq_iff _ net_slot_id_eq_iff) (option_eq_tot _ net_slot_id_eq_tot) _ _).mpr hSl
    have hb3 := (slice_contains_iff VmId.Insts.CoreCmpPartialEqVmId
      vm_id_eq_iff vm_id_eq_tot (alloc.vec.Vec.deref plan.stop_vms) vm).mpr
      (by simpa [alloc.vec.Vec.deref] using hIn1)
    have hb4 := (slice_contains_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId
      net_slot_id_eq_iff net_slot_id_eq_tot (alloc.vec.Vec.deref plan.close_slots) slot).mpr
      (by simpa [alloc.vec.Vec.deref] using hIn2)
    have hb5 := (slice_contains_iff VmId.Insts.CoreCmpPartialEqVmId
      vm_id_eq_iff vm_id_eq_tot (alloc.vec.Vec.deref currentPlan.stop_vms) vm).mpr
      (by simpa [alloc.vec.Vec.deref] using hIn3)
    have hb6 := (slice_contains_iff NetSlotId.Insts.CoreCmpPartialEqNetSlotId
      net_slot_id_eq_iff net_slot_id_eq_tot (alloc.vec.Vec.deref currentPlan.close_slots) slot).mpr
      (by simpa [alloc.vec.Vec.deref] using hIn4)
    simp only [hb, Bool.false_eq_true, ↓reduceIte, hSeal, hEp, hGen, bne_self_eq_false,
      hb1, hb2, hb3, hb4, hb5, hb6, hAtt, hRes, core.option.Option.is_none, Option.isNone,
      hResMatch, bind_tc_ok]

private theorem activation_slot_tail_iff
    (world : World) (record : SandboxRecord) (op : Operation)
    (plan currentPlan : OperationPlan) (logical : LogicalEffectRecord)
    (effectId : EffectId) (origKey : OperationKey)
    (sandbox : SandboxId) (epoch generation : Std.U64) (vm : VmId) :
    (match plan.slot with
     | none => ok false
     | some slot => do
       let b3 ← core.cmp.PartialEq.ne.trait_default
         Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
       if b3 = true then ok false
       else if record.terminal = true then
         if (op.epoch != record.epoch) = true then ok false
         else if (record.generation != generation) = true then ok false
         else
           let b4 ← core.cmp.PartialEq.ne.trait_default
             (core.option.Option.Insts.CoreCmpPartialEqOption VmId.Insts.CoreCmpPartialEqVmId)
             record.current_vm (some vm)
           if b4 = true then ok false
           else
             let b5 ← core.cmp.PartialEq.ne.trait_default
               (core.option.Option.Insts.CoreCmpPartialEqOption NetSlotId.Insts.CoreCmpPartialEqNetSlotId)
               record.net_slot plan.slot
             if b5 = true then ok false
             else
               activation_plans_and_resources_ok world record plan currentPlan logical
                 effectId origKey sandbox epoch generation vm slot
       else ok false) = ok true ↔
      ∃ slot : NetSlotId,
        plan.slot = some slot ∧
        record.phase = Phase.Revoking ∧
        record.terminal = true ∧
        op.epoch = record.epoch ∧
        record.generation = generation ∧
        record.current_vm = some vm ∧
        record.net_slot = some slot ∧
        plan.key = origKey ∧
        plan.sealed = true ∧
        plan.epoch = epoch ∧
        plan.generation = generation ∧
        plan.vm = some vm ∧
        vm ∈ plan.stop_vms.val ∧
        slot ∈ plan.close_slots.val ∧
        vm ∈ currentPlan.stop_vms.val ∧
        slot ∈ currentPlan.close_slots.val ∧
        logical.current_attempt = effectId.attempt ∧
        logical.result = none ∧
        activation_resources_match world record sandbox generation vm slot = ok true := by
  cases hPlSl : plan.slot with
  | none =>
    constructor
    · intro h; exact absurd (Result.ok_injective h) (by decide)
    · rintro ⟨_, h, _⟩; cases h
  | some slot =>
    dsimp only
    constructor
    · intro hOk
      rcases bind_eq_ok hOk with ⟨b3, hb3, hOk1⟩
      cases b3
      · simp only [Bool.false_eq_true, ↓reduceIte] at hOk1
        have hPh := (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mp hb3
        cases hTerm : record.terminal
        · simp [hTerm] at hOk1
        · simp only [hTerm, ↓reduceIte] at hOk1
          by_cases hOpEp : op.epoch = record.epoch
          · simp only [hOpEp, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk1
            by_cases hRGen : record.generation = generation
            · simp only [hRGen, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk1
              rcases bind_eq_ok hOk1 with ⟨b4, hb4, hOk2⟩
              cases b4
              · simp only [Bool.false_eq_true, ↓reduceIte] at hOk2
                have hCurVm := (partial_eq_ne_eq_false_iff _
                  (option_eq_iff _ vm_id_eq_iff) (option_eq_tot _ vm_id_eq_tot) _ _).mp hb4
                rcases bind_eq_ok hOk2 with ⟨b5, hb5, hOk3⟩
                cases b5
                · simp only [Bool.false_eq_true, ↓reduceIte] at hOk3
                  have hNetSl := (partial_eq_ne_eq_false_iff _
                    (option_eq_iff _ net_slot_id_eq_iff) (option_eq_tot _ net_slot_id_eq_tot) _ _).mp hb5
                  rcases (activation_plans_and_resources_ok_iff world record plan currentPlan
                    logical effectId origKey sandbox epoch generation vm slot).mp hOk3 with
                    ⟨hPK, hSeal, hPEp, hPGen, hPVm, _, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
                  exact ⟨slot, rfl, hPh, rfl, hOpEp, hRGen, hCurVm, hNetSl,
                    hPK, hSeal, hPEp, hPGen, hPVm, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
                · simp at hOk3
              · simp at hOk2
            · simp [hRGen] at hOk1
          · simp [hOpEp] at hOk1
      · simp at hOk1
    · rintro ⟨slot', hSl', hPh, hTerm, hOpEp, hRGen, hCurVm, hNetSl,
        hPK, hSeal, hPEp, hPGen, hPVm, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
      have hSlEq : slot = slot' := Option.some.inj hSl'
      subst hSlEq
      have hb3 := (partial_eq_ne_eq_false_iff Phase.Insts.CoreCmpPartialEqPhase
        phase_eq_iff phase_eq_tot _ _).mpr hPh
      have hb4 := (partial_eq_ne_eq_false_iff
        (core.option.Option.Insts.CoreCmpPartialEqOption VmId.Insts.CoreCmpPartialEqVmId)
        (option_eq_iff _ vm_id_eq_iff) (option_eq_tot _ vm_id_eq_tot) _ _).mpr hCurVm
      have hb5 := (partial_eq_ne_eq_false_iff
        (core.option.Option.Insts.CoreCmpPartialEqOption NetSlotId.Insts.CoreCmpPartialEqNetSlotId)
        (option_eq_iff _ net_slot_id_eq_iff) (option_eq_tot _ net_slot_id_eq_tot) _ _).mpr
        (by simpa [hPlSl] using hNetSl)
      have hTailOk := (activation_plans_and_resources_ok_iff world record plan currentPlan
        logical effectId origKey sandbox epoch generation vm slot).mpr
        ⟨hPK, hSeal, hPEp, hPGen, hPVm, hPlSl, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
      simp only [hb3, Bool.false_eq_true, ↓reduceIte, hTerm, hOpEp, hRGen, bne_self_eq_false,
        hb4, hb5, hTailOk, bind_tc_ok]

@[qedup.proof of := ActivationInCurrentAbortIff]
theorem activation_in_current_abort_iff_ok : ActivationInCurrentAbortIff := by
  intro world effectId
  unfold activation_in_current_abort_direct
  have hCmd : EffectId.command effectId = ok effectId.logical.command := rfl
  rw [hCmd, bind_tc_ok]
  cases hC : effectId.logical.command with
  | ActivateVm sb ep gen vm =>
    dsimp only
    constructor
    · intro hOk
      rcases bind_eq_ok hOk with ⟨oRec, hoRec, hOk1⟩
      cases oRec with
      | none => simp at hOk1
      | some record =>
        dsimp only at hOk1
        cases hOp : record.current_operation with
        | none => simp [hOp] at hOk1
        | some op =>
          rw [hOp] at hOk1
          dsimp only at hOk1
          rcases bind_eq_ok hOk1 with ⟨oLog, hoLog, hOk2⟩
          cases oLog with
          | none => simp at hOk2
          | some logical =>
            dsimp only at hOk2
            cases hOrig : logical.origin with
            | Maintenance _ => simp [hOrig] at hOk2
            | Operation origKey =>
              rw [hOrig] at hOk2
              dsimp only at hOk2
              rcases bind_eq_ok hOk2 with ⟨oPlan, hoPlan, hOk3⟩
              cases oPlan with
              | none => simp at hOk3
              | some plan =>
                rcases bind_eq_ok hOk3 with ⟨oCurPlan, hoCurPlan, hOk4⟩
                cases oCurPlan with
                | none => simp at hOk4
                | some currentPlan =>
                  rcases bind_eq_ok hOk4 with ⟨oOrig, hoOrig, hOk5⟩
                  unfold World.operation_record at hoOrig
                  cases oOrig with
                  | none => simp at hOk5
                  | some original =>
                    rcases bind_eq_ok hOk5 with ⟨resume, hResu, hOk6⟩
                    rcases bind_eq_ok hOk6 with ⟨bNotCreate, hbNotCreate, hOk7⟩
                    have hbNotCreateIff : bNotCreate = true ↔ original.operation.kind ≠ OperationKind.Create :=
                      ⟨fun hT => (partial_eq_ne_eq_true_iff OperationKind.Insts.CoreCmpPartialEqOperationKind
                          operation_kind_eq_iff operation_kind_eq_tot _ _).mp (by rw [hbNotCreate, hT]),
                       fun hNe => by
                         have hTrue := (partial_eq_ne_eq_true_iff OperationKind.Insts.CoreCmpPartialEqOperationKind
                           operation_kind_eq_iff operation_kind_eq_tot _ _).mpr hNe
                         exact Result.ok_injective (hbNotCreate.symm.trans hTrue)⟩
                    have hNotCreateEq : (bNotCreate = false) → original.operation.kind = OperationKind.Create := by
                      intro hbF
                      rw [hbF] at hbNotCreate
                      exact (partial_eq_ne_eq_false_iff _ operation_kind_eq_iff operation_kind_eq_tot _ _).mp hbNotCreate
                    have hAbortHelper : ∀ (b1 : Bool) (hb1 : OperationKey.Insts.CoreCmpPartialEqOperationKey.eq
                        origKey { sandbox := sb, operation := op.id } = ok b1),
                        ∃ rAb, abort_epoch_relation_ok b1 op record.epoch ep = ok rAb ∧
                          (rAb = true ↔
                            ((origKey = { sandbox := sb, operation := op.id } ∧
                              (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
                              (∃ f, op.status = OperationStatus.Compensating f) ∧
                              record.epoch = ep) ∨
                             (origKey ≠ { sandbox := sb, operation := op.id } ∧
                              op.kind = OperationKind.Kill ∧
                              ep < record.epoch))) := by
                      intro b1 hb1
                      have hb1Iff : b1 = true ↔ origKey = { sandbox := sb, operation := op.id } :=
                        ⟨fun h => (operation_key_eq_iff _ _).mp (by rw [hb1, h]),
                         fun h => Result.ok_injective (hb1.symm.trans ((operation_key_eq_iff _ _).mpr h))⟩
                      unfold abort_epoch_relation_ok is_startup_operation_kind is_compensating_status
                      cases b1
                      · simp only [Bool.false_eq_true] at hb1Iff
                        have hNe : origKey ≠ { sandbox := sb, operation := op.id } :=
                          fun h => absurd (hb1Iff.mpr h) (by decide)
                        try dsimp only
                        cases hk : op.kind with
                        | Kill =>
                          dsimp only
                          by_cases hLt : ep < record.epoch
                          · have hLt' : ep.val < record.epoch.val := hLt
                            exact ⟨true, by simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
                              OperationKind.read_discriminant, hLt'], by simp [hNe, hLt]⟩
                          · have hNotLt' : ¬ (ep.val < record.epoch.val) := hLt
                            exact ⟨false, by simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
                              OperationKind.read_discriminant, hNotLt'], by simp [hNe, hLt]⟩
                        | _ => exact ⟨false, by simp [OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
                          OperationKind.read_discriminant], by simp [hNe]⟩
                      · have hEq : origKey = { sandbox := sb, operation := op.id } := hb1Iff.mp rfl
                        try dsimp only
                        cases hk : op.kind with
                        | Pause | Kill => exact ⟨false, by simp, by simp [hEq]⟩
                        | Create | Resume =>
                          dsimp only
                          cases hs : op.status with
                          | Compensating f =>
                            dsimp only
                            by_cases hEpEq : record.epoch = ep
                            · exact ⟨true, by simp [hEpEq], by simp [hEq, hEpEq]⟩
                            · exact ⟨false, by simp [hEpEq], by simp [hEq, hEpEq]⟩
                          | _ => exact ⟨false, by simp, by simp [hEq]⟩
                    have hResumeBranch :
                        ∀ (rAb : Bool),
                        (rAb = true ↔
                          ((origKey = { sandbox := sb, operation := op.id } ∧
                            (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
                            (∃ f, op.status = OperationStatus.Compensating f) ∧
                            record.epoch = ep) ∨
                           (origKey ≠ { sandbox := sb, operation := op.id } ∧
                            op.kind = OperationKind.Kill ∧
                            ep < record.epoch))) →
                        (original.operation.kind = OperationKind.Create ∨ resume = true) →
                        (resume = true) →
                        (if rAb = true then
                            (do
                              let b2 ← core.cmp.PartialEq.ne.trait_default
                                OperationKey.Insts.CoreCmpPartialEqOperationKey
                                currentPlan.key { sandbox := sb, operation := op.id }
                              if b2 = true then ok false
                              else if currentPlan.sealed = true then
                                if (currentPlan.epoch != record.epoch) = true then ok false
                                else if (currentPlan.generation != gen) = true then ok false
                                else
                                  match plan.slot with
                                  | none => ok false
                                  | some slot =>
                                    (do
                                      let b3 ← core.cmp.PartialEq.ne.trait_default
                                        Phase.Insts.CoreCmpPartialEqPhase record.phase Phase.Revoking
                                      if b3 = true then ok false
                                      else if record.terminal = true then
                                        if (op.epoch != record.epoch) = true then ok false
                                        else if (record.generation != gen) = true then ok false
                                        else
                                          (do
                                            let b4 ← core.cmp.PartialEq.ne.trait_default
                                              (core.option.Option.Insts.CoreCmpPartialEqOption VmId.Insts.CoreCmpPartialEqVmId)
                                              record.current_vm (some vm)
                                            if b4 = true then ok false
                                            else
                                              (do
                                                let b5 ← core.cmp.PartialEq.ne.trait_default
                                                  (core.option.Option.Insts.CoreCmpPartialEqOption NetSlotId.Insts.CoreCmpPartialEqNetSlotId)
                                                  record.net_slot plan.slot
                                                if b5 = true then ok false
                                                else
                                                  activation_plans_and_resources_ok world record plan currentPlan logical
                                                    effectId origKey sb ep gen vm slot))
                                      else ok false)
                              else ok false)
                          else ok false) = ok true →
                        ∃ (sandbox : SandboxId) (epoch generation : Std.U64) (vm' : VmId)
                          (record : SandboxRecord) (op : Operation)
                          (logical : LogicalEffectRecord) (origKey : OperationKey)
                          (plan currentPlan : OperationPlan) (original : OperationLedgerRecord)
                          (slot : NetSlotId) (resume' : Bool),
                          Command.ActivateVm sb ep gen vm = Command.ActivateVm sandbox epoch generation vm' ∧
                          store.Store.get SandboxId.Insts.CoreCmpPartialEqSandboxId world.sandboxes sandbox =
                            ok (some record) ∧
                          record.current_operation = some op ∧
                          store.Store.get LogicalEffectId.Insts.CoreCmpPartialEqLogicalEffectId
                            world.logical_effects effectId.logical = ok (some logical) ∧
                          logical.origin = EffectOrigin.Operation origKey ∧
                          store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
                            world.operation_plans origKey = ok (some plan) ∧
                          store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
                            world.operation_plans { sandbox := sandbox, operation := op.id } =
                            ok (some currentPlan) ∧
                          store.Store.get OperationKey.Insts.CoreCmpPartialEqOperationKey
                            world.operations origKey = ok (some original) ∧
                          resume_activation_origin world original plan effectId = ok resume' ∧
                          (original.operation.kind = OperationKind.Create ∨ resume' = true) ∧
                          ((origKey = { sandbox := sandbox, operation := op.id } ∧
                            (op.kind = OperationKind.Create ∨ op.kind = OperationKind.Resume) ∧
                            (∃ f, op.status = OperationStatus.Compensating f) ∧
                            record.epoch = epoch) ∨
                           (origKey ≠ { sandbox := sandbox, operation := op.id } ∧
                            op.kind = OperationKind.Kill ∧
                            epoch < record.epoch)) ∧
                          (resume' = true →
                            currentPlan.key = { sandbox := sandbox, operation := op.id } ∧
                            currentPlan.sealed = true ∧
                            currentPlan.epoch = record.epoch ∧
                            currentPlan.generation = generation) ∧
                          plan.slot = some slot ∧
                          record.phase = Phase.Revoking ∧
                          record.terminal = true ∧
                          op.epoch = record.epoch ∧
                          record.generation = generation ∧
                          record.current_vm = some vm' ∧
                          record.net_slot = some slot ∧
                          plan.key = origKey ∧
                          plan.sealed = true ∧
                          plan.epoch = epoch ∧
                          plan.generation = generation ∧
                          plan.vm = some vm' ∧
                          vm' ∈ plan.stop_vms.val ∧
                          slot ∈ plan.close_slots.val ∧
                          vm' ∈ currentPlan.stop_vms.val ∧
                          slot ∈ currentPlan.close_slots.val ∧
                          logical.current_attempt = effectId.attempt ∧
                          logical.result = none ∧
                          activation_resources_match world record sandbox generation vm' slot = ok true := by
                      intro rAb hrAbIff hOrigOrRes hResTrue hRB2
                      cases rAb
                      · simp at hRB2
                      · simp only [↓reduceIte] at hRB2
                        have hAb := hrAbIff.mp rfl
                        rcases bind_eq_ok hRB2 with ⟨b2, hb2, hRB3⟩
                        cases b2
                        · simp only [Bool.false_eq_true, ↓reduceIte] at hRB3
                          have hCurKey := (partial_eq_ne_eq_false_iff _
                            operation_key_eq_iff operation_key_eq_tot _ _).mp hb2
                          cases hCurSeal : currentPlan.sealed
                          · simp [hCurSeal] at hRB3
                          · simp only [hCurSeal, ↓reduceIte] at hRB3
                            by_cases hCurEp : currentPlan.epoch = record.epoch
                            · simp only [hCurEp, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hRB3
                              by_cases hCurGen : currentPlan.generation = gen
                              · simp only [hCurGen, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hRB3
                                rcases (activation_slot_tail_iff world record op plan currentPlan
                                  logical effectId origKey sb ep gen vm).mp hRB3 with
                                  ⟨slot, hPlSl, hPh, hTerm, hOpEp, hRGen, hCurVm, hNetSl,
                                    hPK, hSeal, hPEp, hPGen, hPVm, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
                                exact ⟨sb, ep, gen, vm, record, op, logical, origKey, plan, currentPlan,
                                  original, slot, resume, rfl, hoRec, hOp, hoLog, hOrig, hoPlan, hoCurPlan,
                                  hoOrig, hResu, hOrigOrRes, hAb, fun _ => ⟨hCurKey, hCurSeal, hCurEp, hCurGen⟩,
                                  hPlSl, hPh, hTerm, hOpEp, hRGen, hCurVm, hNetSl,
                                  hPK, hSeal, hPEp, hPGen, hPVm, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
                              · simp [hCurGen] at hRB3
                            · simp [hCurEp] at hRB3
                        · simp at hRB3
                    cases bNotCreate
                    · simp only [Bool.false_eq_true, ↓reduceIte] at hOk7
                      have hCr := hNotCreateEq rfl
                      rcases bind_eq_ok hOk7 with ⟨b1, hb1, hOk8⟩
                      rcases hAbortHelper b1 hb1 with ⟨rAb, hrAb, hrAbIff⟩
                      rcases bind_eq_ok hOk8 with ⟨rAb', hrAb', hOk9⟩
                      have hRabEq : rAb = rAb' := Result.ok_injective (hrAb.symm.trans hrAb')
                      subst hRabEq
                      cases resume
                      · simp only [Bool.false_eq_true, ↓reduceIte] at hOk9
                        cases hPlSl : plan.slot with
                        | none => simp [hPlSl] at hOk9
                        | some slot =>
                          rw [hPlSl] at hOk9
                          dsimp only at hOk9
                          rcases bind_eq_ok hOk9 with ⟨b2, hb2, hOk10⟩
                          cases b2
                          · simp only [Bool.false_eq_true, ↓reduceIte] at hOk10
                            have hPh := (partial_eq_ne_eq_false_iff _ phase_eq_iff phase_eq_tot _ _).mp hb2
                            cases hTerm : record.terminal
                            · simp [hTerm] at hOk10
                            · simp only [hTerm, ↓reduceIte] at hOk10
                              cases rAb
                              · simp at hOk10
                              · simp only [↓reduceIte] at hOk10
                                have hAb := hrAbIff.mp rfl
                                by_cases hOpEp : op.epoch = record.epoch
                                · simp only [hOpEp, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk10
                                  by_cases hRGen : record.generation = gen
                                  · simp only [hRGen, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hOk10
                                    rcases bind_eq_ok hOk10 with ⟨b3, hb3, hOk11⟩
                                    cases b3
                                    · simp only [Bool.false_eq_true, ↓reduceIte] at hOk11
                                      have hCurVm := (partial_eq_ne_eq_false_iff _
                                        (option_eq_iff _ vm_id_eq_iff) (option_eq_tot _ vm_id_eq_tot) _ _).mp hb3
                                      rcases bind_eq_ok hOk11 with ⟨b4, hb4, hOk12⟩
                                      cases b4
                                      · simp only [Bool.false_eq_true, ↓reduceIte] at hOk12
                                        have hNetSl := (partial_eq_ne_eq_false_iff _
                                          (option_eq_iff _ net_slot_id_eq_iff)
                                          (option_eq_tot _ net_slot_id_eq_tot) _ _).mp hb4
                                        rcases (activation_plans_and_resources_ok_iff world record plan currentPlan
                                          logical effectId origKey sb ep gen vm slot).mp hOk12 with
                                          ⟨hPK, hSeal, hPEp, hPGen, hPVm, _, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
                                        exact ⟨sb, ep, gen, vm, record, op, logical, origKey, plan, currentPlan,
                                          original, slot, false, rfl, hoRec, hOp, hoLog, hOrig, hoPlan, hoCurPlan,
                                          hoOrig, hResu, Or.inl hCr, hAb, (fun hF => by cases hF),
                                          hPlSl, hPh, hTerm, hOpEp, hRGen, hCurVm, hNetSl,
                                          hPK, hSeal, hPEp, hPGen, hPVm, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
                                      · simp at hOk12
                                    · simp at hOk11
                                  · simp [hRGen] at hOk10
                                · simp [hOpEp] at hOk10
                          · simp at hOk10
                      · simp only [↓reduceIte] at hOk9
                        exact hResumeBranch rAb hrAbIff (Or.inl hCr) rfl hOk9
                    · simp only [↓reduceIte] at hOk7
                      cases resume
                      · simp at hOk7
                      · simp only [↓reduceIte] at hOk7
                        rcases bind_eq_ok hOk7 with ⟨b1, hb1, hOk8⟩
                        rcases hAbortHelper b1 hb1 with ⟨rAb, hrAb, hrAbIff⟩
                        rcases bind_eq_ok hOk8 with ⟨rAb', hrAb', hOk9⟩
                        have hRabEq : rAb = rAb' := Result.ok_injective (hrAb.symm.trans hrAb')
                        subst hRabEq
                        exact hResumeBranch rAb hrAbIff (Or.inr rfl) rfl hOk9
    · rintro ⟨sb', ep', gen', vm', record, op, logical, origKey, plan, currentPlan,
        original, slot, resume, hCmd', hoRec, hOp, hoLog, hOrig, hoPlan, hoCurPlan,
        hoOrig, hResu, hOrigOrRes, hAb, hResTrue, hPlSl, hPh, hTerm, hOpEp, hRGen, hCurVm, hNetSl,
        hPK, hSeal, hPEp, hPGen, hPVm, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
      cases hCmd'
      have hb1Tot : ∃ b1, OperationKey.Insts.CoreCmpPartialEqOperationKey.eq
          origKey { sandbox := sb, operation := op.id } = ok b1 := operation_key_eq_tot _ _
      rcases hb1Tot with ⟨b1, hb1⟩
      have hb1Iff : b1 = true ↔ origKey = { sandbox := sb, operation := op.id } :=
        ⟨fun h => (operation_key_eq_iff _ _).mp (by rw [hb1, h]),
         fun h => Result.ok_injective (hb1.symm.trans ((operation_key_eq_iff _ _).mpr h))⟩
      have hrAbTrue : abort_epoch_relation_ok b1 op record.epoch ep = ok true := by
        unfold abort_epoch_relation_ok is_startup_operation_kind is_compensating_status
        rcases hAb with ⟨hEq, hKind, ⟨f, hComp⟩, hEp⟩ | ⟨hNe, hKill, hLt⟩
        · have hb1T : b1 = true := hb1Iff.mpr hEq
          rcases hKind with hCr | hRe
          · simp [hb1T, hCr, hComp, hEp]
          · simp [hb1T, hRe, hComp, hEp]
        · have hb1F : b1 = false := by
            cases b1
            · rfl
            · exact absurd (hb1Iff.mp rfl) hNe
          have hLt' : ep.val < record.epoch.val := hLt
          simp [hb1F, hKill, OperationKind.Insts.CoreCmpPartialEqOperationKind.eq,
            OperationKind.read_discriminant, hLt']
      have hoOrig' : World.operation_record world origKey = ok (some original) := hoOrig
      have hTailSlot := (activation_slot_tail_iff world record op plan currentPlan
        logical effectId origKey sb ep gen vm).mpr
        ⟨slot, hPlSl, hPh, hTerm, hOpEp, hRGen, hCurVm, hNetSl,
          hPK, hSeal, hPEp, hPGen, hPVm, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
      have hNeCreate : ∃ bNC, core.cmp.PartialEq.ne.trait_default
          OperationKind.Insts.CoreCmpPartialEqOperationKind
          original.operation.kind OperationKind.Create = ok bNC ∧
          (bNC = true ↔ original.operation.kind ≠ OperationKind.Create) := by
        by_cases hIsCr : original.operation.kind = OperationKind.Create
        · exact ⟨false, (partial_eq_ne_eq_false_iff OperationKind.Insts.CoreCmpPartialEqOperationKind
            operation_kind_eq_iff operation_kind_eq_tot _ _).mpr hIsCr,
            ⟨(fun h => by cases h), fun hNe => absurd hIsCr hNe⟩⟩
        · exact ⟨true, (partial_eq_ne_eq_true_iff OperationKind.Insts.CoreCmpPartialEqOperationKind
            operation_kind_eq_iff operation_kind_eq_tot _ _).mpr hIsCr,
            ⟨fun _ => hIsCr, fun _ => rfl⟩⟩
      rcases hNeCreate with ⟨bNC, hbNC, hbNCIff⟩
      simp only [hoRec, bind_tc_ok, hOp, hoLog, hOrig, hoPlan, hoCurPlan, hoOrig', hResu, hbNC]
      cases resume
      · have hCr : original.operation.kind = OperationKind.Create := by
          rcases hOrigOrRes with h | h
          · exact h
          · cases h
        have hbNCF : bNC = false := by
          cases bNC
          · rfl
          · exact absurd hCr (hbNCIff.mp rfl)
        have hPhNe := (partial_eq_ne_eq_false_iff Phase.Insts.CoreCmpPartialEqPhase
          phase_eq_iff phase_eq_tot _ _).mpr hPh
        have hVmNe := (partial_eq_ne_eq_false_iff
          (core.option.Option.Insts.CoreCmpPartialEqOption VmId.Insts.CoreCmpPartialEqVmId)
          (option_eq_iff _ vm_id_eq_iff) (option_eq_tot _ vm_id_eq_tot) _ _).mpr hCurVm
        have hSlNe := (partial_eq_ne_eq_false_iff
          (core.option.Option.Insts.CoreCmpPartialEqOption NetSlotId.Insts.CoreCmpPartialEqNetSlotId)
          (option_eq_iff _ net_slot_id_eq_iff) (option_eq_tot _ net_slot_id_eq_tot) _ _).mpr
          (by simpa [hPlSl] using hNetSl)
        have hResMatchOk := (activation_plans_and_resources_ok_iff world record plan currentPlan
          logical effectId origKey sb ep gen vm slot).mpr
          ⟨hPK, hSeal, hPEp, hPGen, hPVm, hPlSl, hIn1, hIn2, hIn3, hIn4, hAtt, hRes, hResMatch⟩
        simp only [hbNCF, Bool.false_eq_true, ↓reduceIte, hb1, hrAbTrue, bind_tc_ok,
          hPlSl, hPhNe, hTerm, hOpEp, hRGen, bne_self_eq_false, hVmNe, hSlNe, hResMatchOk]
      · rcases hResTrue rfl with ⟨hCurKey, hCurSeal, hCurEp, hCurGen⟩
        have hCurKeyNe := (partial_eq_ne_eq_false_iff OperationKey.Insts.CoreCmpPartialEqOperationKey
          operation_key_eq_iff operation_key_eq_tot _ _).mpr hCurKey
        cases bNC
        · simp only [Bool.false_eq_true, ↓reduceIte, hb1, hrAbTrue, bind_tc_ok,
            hCurKeyNe, hCurSeal, hCurEp, hCurGen, bne_self_eq_false]
          exact hTailSlot
        · simp only [↓reduceIte, hb1, hrAbTrue, bind_tc_ok,
            hCurKeyNe, hCurSeal, hCurEp, hCurGen, bne_self_eq_false]
          exact hTailSlot
  | _ =>
    constructor
    · intro hOk; exact absurd (Result.ok_injective hOk) (by decide)
    · rintro ⟨_, _, _, _, _, _, _, _, _, _, _, _, _, hEq, _⟩
      cases hEq

/-! ### 20: Workflow H6 proof (`pause_step`) -/

private theorem capture_accepts_registration_tot (h : CaptureHandoff) :
    ∃ r, CaptureHandoff.accepts_registration h = ok r := by
  unfold CaptureHandoff.accepts_registration
  cases he : h.eligibility <;> cases hw : h.capture_work <;>
    cases hu : h.unload_source <;> cases hc : h.commit <;>
    simp [RestoreEligibility.Insts.CoreCmpPartialEqRestoreEligibility.eq,
      RestoreEligibility.read_discriminant, core.cmp.PartialEq.ne.trait_default,
      core.cmp.PartialEq.ne.default, CaptureCommit.Insts.CoreCmpPartialEqCaptureCommit.eq,
      CaptureCommit.read_discriminant, bind_tc_ok]

@[qedup.proof of := PauseStepH6Contract]
theorem pause_step_h6_contract_ok : PauseStepH6Contract := by
  refine ⟨?_, ?_, ?_⟩
  · intro world sandbox record plan hGuard
    unfold pause_step
    cases hCap : plan.capture with
    | none => simp
    | some h =>
      simp only [hCap] at hGuard ⊢
      rcases hGuard with ⟨hAcc, hMay⟩
      simp [hAcc, hMay, bind_tc_ok]
  · intro world sandbox record plan handoff hCap hMay
    have hBlockedOrPaused :
        pause_step world sandbox record plan =
          match plan.target_snapshot with
          | none => ok WorkflowStep.Blocked
          | some source =>
            match plan.vm with
            | none => ok WorkflowStep.Blocked
            | some vm =>
              (do
                let b ← effect_succeeded_check world (Command.StopVm sandbox plan.epoch plan.generation vm)
                if b = true then
                  workflow.apply (controller.ControllerInput.Publication
                    (publication.PublicationInput.Paused sandbox source))
                else ok WorkflowStep.Blocked) := by
      unfold pause_step
      rcases capture_accepts_registration_tot handoff with ⟨bAcc, hbAcc⟩
      cases bAcc
      · simp [hCap, hbAcc, hMay, bind_tc_ok]
        cases plan.target_snapshot <;> simp
        cases plan.vm <;> simp
      · simp [hCap, hbAcc, hMay, bind_tc_ok]
        rfl
    refine ⟨?_, ?_, ?_, ?_⟩
    · intro key hEq
      rw [hBlockedOrPaused] at hEq
      cases hTs : plan.target_snapshot with
      | none => simp [hTs] at hEq
      | some source =>
        cases hVm : plan.vm with
        | none => simp [hTs, hVm] at hEq
        | some vm =>
          rw [hTs, hVm] at hEq
          rcases bind_eq_ok hEq with ⟨b, _, hb⟩
          cases b <;> simp [workflow.apply] at hb
    · intro sb snap man hEq
      rw [hBlockedOrPaused] at hEq
      cases hTs : plan.target_snapshot with
      | none => simp [hTs] at hEq
      | some source =>
        cases hVm : plan.vm with
        | none => simp [hTs, hVm] at hEq
        | some vm =>
          rw [hTs, hVm] at hEq
          rcases bind_eq_ok hEq with ⟨b, _, hb⟩
          cases b <;> simp [workflow.apply] at hb
    · intro sb snap hEq
      rw [hBlockedOrPaused] at hEq
      cases hTs : plan.target_snapshot with
      | none => simp [hTs] at hEq
      | some source =>
        cases hVm : plan.vm with
        | none => simp [hTs, hVm] at hEq
        | some vm =>
          rw [hTs, hVm] at hEq
          rcases bind_eq_ok hEq with ⟨b, _, hb⟩
          cases b <;> simp [workflow.apply] at hb
    · cases hTs : plan.target_snapshot with
      | none =>
        refine Or.inr ⟨Or.inl rfl, ?_⟩
        rw [hBlockedOrPaused, hTs]
      | some source =>
        cases hVm : plan.vm with
        | none =>
          refine Or.inr ⟨Or.inr (Or.inl rfl), ?_⟩
          rw [hBlockedOrPaused, hTs, hVm]
        | some vm =>
          rcases effect_succeeded_check_tot world (Command.StopVm sandbox plan.epoch plan.generation vm) with
            ⟨bStop, hbStop⟩
          cases bStop
          · refine Or.inr ⟨Or.inr (Or.inr ⟨vm, rfl, hbStop⟩), ?_⟩
            rw [hBlockedOrPaused, hTs, hVm]
            simp [hbStop, bind_tc_ok]
          · refine Or.inl ⟨source, vm, rfl, rfl, hbStop, ?_⟩
            rw [hBlockedOrPaused, hTs, hVm]
            simp [hbStop, workflow.apply, bind_tc_ok]
  · intro world sandbox record plan handoff hCap hAcc hMay
    refine ⟨?_, ?_, ?_, ?_, ?_⟩
    · intro hTs
      unfold pause_step
      simp [hCap, hAcc, hMay, hTs, workflow.apply, bind_tc_ok]
    · intro source hTs hVm
      unfold pause_step
      simp [hCap, hAcc, hMay, hTs, hVm, bind_tc_ok]
    · intro source vm hTs hVm hNoPhys
      unfold pause_step
      have hRec : World.vm_record world vm = ok none := hNoPhys
      simp [hCap, hAcc, hMay, hTs, hVm, hRec, bind_tc_ok]
    · intro source vm physical hTs hVm hPhys hNotSched
      refine ⟨?_, ?_⟩
      · rintro (hNotFrozen | hUnres)
        · unfold pause_step
          have hRec : World.vm_record world vm = ok (some physical) := hPhys
          have hNe : core.cmp.PartialEq.ne.trait_default
              VmStatus.Insts.CoreCmpPartialEqVmStatus physical.status VmStatus.Frozen = ok true :=
            (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr hNotFrozen
          simp [hCap, hAcc, hMay, hTs, hVm, hRec, hNotSched, hNe, bind_tc_ok]
        · unfold pause_step
          have hRec : World.vm_record world vm = ok (some physical) := hPhys
          by_cases hFrozen : physical.status = VmStatus.Frozen
          · have hEq : core.cmp.PartialEq.ne.trait_default
                VmStatus.Insts.CoreCmpPartialEqVmStatus physical.status VmStatus.Frozen = ok false :=
              (partial_eq_ne_eq_false_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr hFrozen
            simp [hCap, hAcc, hMay, hTs, hVm, hRec, hNotSched, hEq, hUnres, bind_tc_ok]
          · have hNe : core.cmp.PartialEq.ne.trait_default
                VmStatus.Insts.CoreCmpPartialEqVmStatus physical.status VmStatus.Frozen = ok true :=
              (partial_eq_ne_eq_true_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr hFrozen
            simp [hCap, hAcc, hMay, hTs, hVm, hRec, hNotSched, hNe, bind_tc_ok]
      · intro hFrozen hNotUnres
        unfold pause_step
        have hRec : World.vm_record world vm = ok (some physical) := hPhys
        have hEq : core.cmp.PartialEq.ne.trait_default
            VmStatus.Insts.CoreCmpPartialEqVmStatus physical.status VmStatus.Frozen = ok false :=
          (partial_eq_ne_eq_false_iff _ vm_status_eq_iff vm_status_eq_tot _ _).mpr hFrozen
        simp [hCap, hAcc, hMay, hTs, hVm, hRec, hNotSched, hEq, hNotUnres, workflow.apply, bind_tc_ok]
    · intro source vm physical hTs hVm hPhys hSched
      have hRec : World.vm_record world vm = ok (some physical) := hPhys
      refine ⟨?_, ?_, ?_⟩
      · intro hNotSucc
        unfold pause_step
        simp [hCap, hAcc, hMay, hTs, hVm, hRec, hSched, hNotSucc, bind_tc_ok]
      · intro hSucc hNotCommitSched
        unfold pause_step
        simp [hCap, hAcc, hMay, hTs, hVm, hRec, hSched, hSucc, hNotCommitSched, workflow.apply, bind_tc_ok]
      · intro hSucc hCommitSched
        refine ⟨?_, ?_⟩
        · rintro (hNotCommitSucc | hNotStop)
          · unfold pause_step
            simp [hCap, hAcc, hMay, hTs, hVm, hRec, hSched, hSucc, hCommitSched, hNotCommitSucc, bind_tc_ok]
          · unfold pause_step
            rcases effect_succeeded_check_tot world
              (Command.CommitSnapshot sandbox plan.epoch plan.generation source.snapshot source.manifest) with
              ⟨bCom, hbCom⟩
            cases bCom
            · simp [hCap, hAcc, hMay, hTs, hVm, hRec, hSched, hSucc, hCommitSched, hbCom, bind_tc_ok]
            · simp [hCap, hAcc, hMay, hTs, hVm, hRec, hSched, hSucc, hCommitSched, hbCom, hNotStop, bind_tc_ok]
        · intro hCommitSucc hStop
          unfold pause_step
          simp [hCap, hAcc, hMay, hTs, hVm, hRec, hSched, hSucc, hCommitSched, hCommitSucc, hStop, workflow.apply, bind_tc_ok]

end Proofs.Units.ControllerCore.WorkflowEffects


