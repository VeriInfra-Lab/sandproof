import Qedup
import Aeneas
import Proofs.Units.ControllerService.StartupInventory.Contract

namespace Proofs.Units.ControllerService.StartupInventory

open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.host_contract
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.maintenance.slots
open Extracted.SandproofControllerService.startup_inventory

private theorem host_slot_contexts_equal_bool (lhs rhs : HostSlotContext) :
    (host_slot_contexts_equal lhs rhs = ok true ↔ lhs = rhs) ∧
    (host_slot_contexts_equal lhs rhs = ok false ↔ lhs ≠ rhs) := by
  rcases lhs with ⟨lp, lprev, ⟨lo, ls, lg, lv, ln⟩⟩
  rcases rhs with ⟨rp, rprev, ⟨ro, rs, rg, rv, rn⟩⟩
  unfold host_slot_contexts_equal
  cases lprev <;> cases rprev <;>
    simp only [bind_tc_ok]
  · by_cases hp : lp = rp <;> by_cases ho : lo = ro <;> by_cases hs : ls = rs <;>
      by_cases hg : lg = rg <;> by_cases hv : lv = rv <;> by_cases hn : ln = rn <;>
      simp [hp, ho, hs, hg, hv, hn]
  · by_cases hp : lp = rp <;> simp [hp]
  · by_cases hp : lp = rp <;> simp [hp]
  · rename_i lv_prev rv_prev
    by_cases hp : lp = rp <;> by_cases hprev : lv_prev = rv_prev <;>
      by_cases ho : lo = ro <;> by_cases hs : ls = rs <;>
      by_cases hg : lg = rg <;> by_cases hv : lv = rv <;> by_cases hn : ln = rn <;>
      simp [hp, hprev, ho, hs, hg, hv, hn]

private theorem host_slot_contexts_equal_eval (lhs rhs : HostSlotContext) :
    (lhs = rhs → host_slot_contexts_equal lhs rhs = ok true) ∧
    (lhs ≠ rhs → host_slot_contexts_equal lhs rhs = ok false) :=
  ⟨(host_slot_contexts_equal_bool lhs rhs).1.mpr,
   (host_slot_contexts_equal_bool lhs rhs).2.mpr⟩

@[qedup.proof of := HostSlotContextsEqualIff]
theorem host_slot_contexts_equal_iff_ok : HostSlotContextsEqualIff :=
  fun lhs rhs => (host_slot_contexts_equal_bool lhs rhs).1

@[qedup.proof of := ClassifySlotRecordUniquenessExhaustive]
theorem classify_slot_record_uniqueness_exhaustive_ok :
    ClassifySlotRecordUniquenessExhaustive := by
  intro p v
  cases p <;> cases v <;> simp [classify_slot_record_uniqueness]

@[qedup.proof of := ClassifyObservedSlotOwnershipExhaustive]
theorem classify_observed_slot_ownership_exhaustive_ok :
    ClassifyObservedSlotOwnershipExhaustive := by
  intro h
  cases h <;> simp [classify_observed_slot_ownership]

@[qedup.proof of := AuditHostSlotContextPairExhaustive]
theorem audit_host_slot_context_pair_exhaustive_ok :
    AuditHostSlotContextPairExhaustive := by
  intro durable durable_phase observed can_install
  dsimp only [AuditHostSlotContextPairExhaustive]
  cases durable_phase
  · cases observed with
    | none =>
      unfold audit_host_slot_context_pair
      cases hprev : durable.expected_previous <;> cases can_install <;> simp [hprev]
    | some pair =>
      rcases pair with ⟨obs, obs_phase⟩
      cases obs_phase
      · have heval :
            audit_host_slot_context_pair durable HostSlotPhase.Occupied
              (some (obs, HostSlotPhase.Occupied)) can_install =
            (do let b ← host_slot_contexts_equal durable obs
                if b then ok ContextPairAdmission.AdmitExactMatch
                else ok ContextPairAdmission.RejectBindingMismatch) := rfl
        rw [heval]
        by_cases heq : durable = obs
        · rw [(host_slot_contexts_equal_eval durable obs).1 heq]; simp [heq]
        · rw [(host_slot_contexts_equal_eval durable obs).2 heq]; simp [heq, Ne.symm heq]
      · unfold audit_host_slot_context_pair; simp
      · unfold audit_host_slot_context_pair
        dsimp only
        simp only [bind_tc_ok]
        have hpos_iff : durable.position.val = obs.position.val ↔ durable.position = obs.position :=
          ⟨fun h => by cases h1 : durable.position; cases h2 : obs.position; simp_all; exact BitVec.eq_of_toNat_eq h,
           fun h => congrArg UScalar.val h⟩
        by_cases hpos : durable.position = obs.position
        · have hposv : durable.position.val = obs.position.val := hpos_iff.mpr hpos
          cases hprev : durable.expected_previous with
          | none => simp [hpos, hposv, hprev]
          | some exp =>
            have hexp_iff : exp.val = obs.binding.vm.val ↔ exp = obs.binding.vm :=
              ⟨fun h => by cases h1 : exp; cases h2 : obs.binding.vm; simp_all; exact BitVec.eq_of_toNat_eq h,
               fun h => congrArg UScalar.val h⟩
            by_cases hexp : exp = obs.binding.vm
            · have hexpv : exp.val = obs.binding.vm.val := hexp_iff.mpr hexp
              by_cases hle : durable.binding.vm.val ≤ obs.binding.vm.val
              · have hle' : durable.binding.vm ≤ obs.binding.vm := by scalar_tac
                have hnotlt : ¬(obs.binding.vm.val < durable.binding.vm.val) := by omega
                cases can_install <;> simp [hpos, hposv, hprev, hexp, hexpv, hle, hle', hnotlt]
              · have hnotle' : ¬(durable.binding.vm ≤ obs.binding.vm) := by scalar_tac
                have hlt : obs.binding.vm.val < durable.binding.vm.val := by omega
                cases can_install <;> simp [hpos, hposv, hprev, hexp, hexpv, hle, hnotle', hlt]
            · have hnotexpv : ¬(exp.val = obs.binding.vm.val) := fun h => hexp (hexp_iff.mp h)
              simp [hpos, hposv, hprev, hexp, hnotexpv]
        · have hnotposv : ¬(durable.position.val = obs.position.val) := fun h => hpos (hpos_iff.mp h)
          simp [hpos, hnotposv]
  · cases observed with
    | none => unfold audit_host_slot_context_pair; simp
    | some pair =>
      rcases pair with ⟨obs, obs_phase⟩
      cases obs_phase
      · have heval :
            audit_host_slot_context_pair durable HostSlotPhase.Releasing
              (some (obs, HostSlotPhase.Occupied)) can_install =
            (do let b ← host_slot_contexts_equal durable obs
                if b then ok ContextPairAdmission.AdmitReleaseLagOccupied
                else ok ContextPairAdmission.RejectBindingMismatch) := rfl
        rw [heval]
        by_cases heq : durable = obs
        · rw [(host_slot_contexts_equal_eval durable obs).1 heq]; simp [heq]
        · rw [(host_slot_contexts_equal_eval durable obs).2 heq]; simp [heq, Ne.symm heq]
      · have heval :
            audit_host_slot_context_pair durable HostSlotPhase.Releasing
              (some (obs, HostSlotPhase.Releasing)) can_install =
            (do let b ← host_slot_contexts_equal durable obs
                if b then ok ContextPairAdmission.AdmitReleaseLagRetiring
                else ok ContextPairAdmission.RejectBindingMismatch) := rfl
        rw [heval]
        by_cases heq : durable = obs
        · rw [(host_slot_contexts_equal_eval durable obs).1 heq]; simp [heq]
        · rw [(host_slot_contexts_equal_eval durable obs).2 heq]; simp [heq, Ne.symm heq]
      · have heval :
            audit_host_slot_context_pair durable HostSlotPhase.Releasing
              (some (obs, HostSlotPhase.Free)) can_install =
            (do let b ← host_slot_contexts_equal durable obs
                if b then ok ContextPairAdmission.AdmitReleaseLagRetiring
                else ok ContextPairAdmission.RejectBindingMismatch) := rfl
        rw [heval]
        by_cases heq : durable = obs
        · rw [(host_slot_contexts_equal_eval durable obs).1 heq]; simp [heq]
        · rw [(host_slot_contexts_equal_eval durable obs).2 heq]; simp [heq, Ne.symm heq]
  · cases observed with
    | none => unfold audit_host_slot_context_pair; simp
    | some pair =>
      rcases pair with ⟨obs, obs_phase⟩
      cases obs_phase
      · unfold audit_host_slot_context_pair; simp
      · unfold audit_host_slot_context_pair; simp
      · have heval :
            audit_host_slot_context_pair durable HostSlotPhase.Free
              (some (obs, HostSlotPhase.Free)) can_install =
            (do let b ← host_slot_contexts_equal durable obs
                if b then ok ContextPairAdmission.AdmitFreeTombstone
                else ok ContextPairAdmission.RejectBindingMismatch) := rfl
        rw [heval]
        by_cases heq : durable = obs
        · rw [(host_slot_contexts_equal_eval durable obs).1 heq]; simp [heq]
        · rw [(host_slot_contexts_equal_eval durable obs).2 heq]; simp [heq, Ne.symm heq]

@[qedup.proof of := AuditHostSlotContextPairRejectsNonMonotoneAndMismatch]
theorem audit_host_slot_context_pair_rejects_non_monotone_and_mismatch_ok :
    AuditHostSlotContextPairRejectsNonMonotoneAndMismatch := by
  have hexh := audit_host_slot_context_pair_exhaustive_ok
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro durable prior can_install hpos hprev hle
    exact ((hexh durable HostSlotPhase.Occupied (some (prior, HostSlotPhase.Free)) can_install)
      |>.2.2.2.2.2.2.2.1).mpr ⟨prior, rfl, rfl, hpos, hprev, hle⟩
  · intro durable prior can_install hpos
    exact ((hexh durable HostSlotPhase.Occupied (some (prior, HostSlotPhase.Free)) can_install)
      |>.2.2.2.2.2.2.1).mpr (Or.inr (Or.inl ⟨prior, rfl, rfl, Or.inl hpos⟩))
  · intro durable current dp op can_install hne hcase
    refine ((hexh durable dp (some (current, op)) can_install).2.2.2.2.2.2.1).mpr ?_
    rcases hcase with ⟨rfl, rfl⟩ | rfl | ⟨rfl, rfl⟩
    · exact Or.inr (Or.inr (Or.inl ⟨current, rfl, rfl, hne⟩))
    · cases op
      · exact Or.inr (Or.inr (Or.inr (Or.inl ⟨current, rfl, rfl, hne⟩)))
      · exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inl ⟨current, HostSlotPhase.Releasing, rfl, Or.inl rfl, rfl, hne⟩))))
      · exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inl ⟨current, HostSlotPhase.Free, rfl, Or.inr rfl, rfl, hne⟩))))
    · exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inr ⟨current, rfl, rfl, hne⟩))))
  · intro durable hprev
    exact ((hexh durable HostSlotPhase.Occupied none false).2.2.2.2.2.2.2.2.1).mpr
      (Or.inl ⟨rfl, rfl, hprev, rfl⟩)

@[qedup.proof of := StartupSlotLaunchActionExhaustive]
theorem startup_slot_launch_action_exhaustive_ok :
    StartupSlotLaunchActionExhaustive := by
  intro durable_phase observed_phase
  cases durable_phase <;> cases observed_phase with
  | none => simp [startup_slot_launch_action]
  | some obs => cases obs <;> simp [startup_slot_launch_action]

private def isAbsentB : ObservedProcessState → Bool
  | .Absent => true
  | _ => false

private def isLiveB : ObservedProcessState → Bool
  | .LiveOrUnknown => true
  | _ => false

private def isDestroyedB : Phase → Bool
  | .Destroyed => true
  | _ => false

private def isUncertainAbsentB : UncertainPrepareStatus → Bool
  | .Absent => true
  | _ => false

private def isUncertainNotQueriedB : UncertainPrepareStatus → Bool
  | .NotQueried => true
  | _ => false

private theorem isAbsentB_eq_true (p : ObservedProcessState) :
    isAbsentB p = true ↔ p = .Absent := by cases p <;> simp [isAbsentB]

private theorem isAbsentB_eq_false (p : ObservedProcessState) :
    isAbsentB p = false ↔ p ≠ .Absent := by cases p <;> simp [isAbsentB]

private theorem isLiveB_eq_true (p : ObservedProcessState) :
    isLiveB p = true ↔ p = .LiveOrUnknown := by cases p <;> simp [isLiveB]

private theorem isDestroyedB_eq_true (p : Phase) :
    isDestroyedB p = true ↔ p = .Destroyed := by cases p <;> simp [isDestroyedB]

private theorem isDestroyedB_eq_false (p : Phase) :
    isDestroyedB p = false ↔ p ≠ .Destroyed := by cases p <;> simp [isDestroyedB]

private theorem isUncertainAbsentB_eq_true (u : UncertainPrepareStatus) :
    isUncertainAbsentB u = true ↔ u = .Absent := by cases u <;> simp [isUncertainAbsentB]

private theorem isUncertainNotQueriedB_eq_true (u : UncertainPrepareStatus) :
    isUncertainNotQueriedB u = true ↔ u = .NotQueried := by cases u <;> simp [isUncertainNotQueriedB]

private def tailAction
    (vr : Option ObservedVmRecordAudit)
    (nr : Option ObservedNetworkRecordAudit)
    (sp : Phase)
    (has_net has_disk has_cg live : Bool) : ObservedSlotAuditAction :=
  if match vr with | some vm => !vm.identity_matches | none => false then
    ObservedSlotAuditAction.RejectVmIdentityMismatch
  else if match vr with
          | some vm =>
            vm.identity_matches && vm.reclaimed && (has_net || has_disk || has_cg || live)
          | none => false then
    ObservedSlotAuditAction.RejectReclaimedVmResidue
  else if match nr with | some net => !net.identity_matches | none => false then
    ObservedSlotAuditAction.RejectNetworkIdentityMismatch
  else if match nr with
          | some net => net.identity_matches && net.reclaimed && has_net
          | none => false then
    ObservedSlotAuditAction.RejectReclaimedNetworkResidue
  else if isDestroyedB sp && live then
    ObservedSlotAuditAction.RejectDestroyedLiveVm
  else
    ObservedSlotAuditAction.Accept

private theorem eval_f_f_f
    (sp : Phase) (ps : ObservedProcessState) (hn hd hc : Bool)
    (up : UncertainPrepareStatus)
    (vr : Option ObservedVmRecordAudit) (nr : Option ObservedNetworkRecordAudit) :
    audit_observed_slot_state ⟨sp, false, ⟨false, false⟩, false, ps, ⟨hn, hd, hc⟩, up, vr, nr⟩ =
    ok (tailAction vr nr sp hn hd hc (isLiveB ps)) := by
  unfold audit_observed_slot_state
  simp only [Bool.false_eq_true, ↓reduceIte, bind_tc_ok]
  cases vr with
  | none =>
    cases nr with
    | none =>
      cases sp <;> cases ps <;> cases hn <;> cases hd <;> cases hc <;>
        simp only [isLiveB, isDestroyedB, tailAction,
          Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
          Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
          bind_tc_ok, uncurry_apply_pair]
    | some net =>
      rcases net with ⟨ni, nre⟩
      cases ni
      · cases ps <;> cases hn <;> cases hd <;> cases hc <;>
          simp only [isLiveB, isDestroyedB, tailAction,
            Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
      · cases nre <;> cases hn <;> cases sp <;> cases ps <;> cases hd <;> cases hc <;>
          simp only [isLiveB, isDestroyedB, tailAction,
            Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
  | some vm =>
    rcases vm with ⟨vi, vre⟩
    cases vi
    · cases ps <;> cases hn <;> cases hd <;> cases hc <;>
        simp only [isLiveB, isDestroyedB, tailAction,
          Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
          Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
          bind_tc_ok, uncurry_apply_pair]
    · cases vre
      · cases nr with
        | none =>
          cases sp <;> cases ps <;> cases hn <;> cases hd <;> cases hc <;>
            simp only [isLiveB, isDestroyedB, tailAction,
              Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair]
        | some net =>
          rcases net with ⟨ni, nre⟩
          cases ni
          · cases ps <;> cases hn <;> cases hd <;> cases hc <;>
              simp only [isLiveB, isDestroyedB, tailAction,
                Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
                Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
                bind_tc_ok, uncurry_apply_pair]
          · cases nre <;> cases hn <;> cases sp <;> cases ps <;> cases hd <;> cases hc <;>
              simp only [isLiveB, isDestroyedB, tailAction,
                Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
                Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
                bind_tc_ok, uncurry_apply_pair]
      · cases ps <;> cases hn <;> cases hd <;> cases hc <;>
          simp only [isLiveB, isDestroyedB, tailAction,
            Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
        all_goals
          cases nr with
          | none =>
            cases sp <;>
              simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
                Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
                bind_tc_ok, uncurry_apply_pair]
          | some net =>
            rcases net with ⟨ni, nre⟩
            cases ni <;> cases nre <;> cases sp <;>
              simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
                Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
                bind_tc_ok, uncurry_apply_pair]

private theorem eval_f_f_t_absent
    (sp : Phase) (hn hd hc : Bool) (up : UncertainPrepareStatus)
    (vr : Option ObservedVmRecordAudit) (nr : Option ObservedNetworkRecordAudit) :
    audit_observed_slot_state ⟨sp, false, ⟨false, false⟩, true, .Absent, ⟨hn, hd, hc⟩, up, vr, nr⟩ =
    ok (if isDestroyedB sp || isUncertainAbsentB up then
          ObservedSlotAuditAction.RejectClaimWithoutProcess
        else if !isDestroyedB sp && isUncertainNotQueriedB up then
          ObservedSlotAuditAction.RequireCurrentUncertainPrepare
        else tailAction vr nr sp hn hd hc false) := by
  unfold audit_observed_slot_state
  simp only [Bool.false_eq_true, ↓reduceIte, bind_tc_ok, uncurry_apply_pair]
  cases up <;> cases sp
  all_goals
    simp only [isDestroyedB, isUncertainAbsentB, isUncertainNotQueriedB,
      Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
      Bool.true_and, Bool.false_and, Bool.not_true, Bool.not_false,
      ↓reduceIte, Bool.false_eq_true, bind_tc_ok, uncurry_apply_pair, tailAction]
  all_goals
    cases vr with
    | none =>
      cases nr with
      | none =>
        cases hn <;> cases hd <;> cases hc <;>
          simp only [Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
      | some net =>
        rcases net with ⟨ni, nre⟩
        cases ni <;> cases nre <;> cases hn <;> cases hd <;> cases hc <;>
          simp only [Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
    | some vm =>
      rcases vm with ⟨vi, vre⟩
      cases vi
      · cases hn <;> cases hd <;> cases hc <;>
          simp only [Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
      · cases vre <;> cases nr with
        | none =>
          cases hn <;> cases hd <;> cases hc <;>
            simp only [Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair]
        | some net =>
          rcases net with ⟨ni, nre⟩
          cases ni <;> cases nre <;> cases hn <;> cases hd <;> cases hc <;>
            simp only [Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair]

private theorem eval_f_f_t_nonabsent
    (sp : Phase) (ps : ObservedProcessState) (hn hd hc : Bool) (up : UncertainPrepareStatus)
    (vr : Option ObservedVmRecordAudit) (nr : Option ObservedNetworkRecordAudit)
    (hps : ps ≠ .Absent) :
    audit_observed_slot_state ⟨sp, false, ⟨false, false⟩, true, ps, ⟨hn, hd, hc⟩, up, vr, nr⟩ =
    ok (tailAction vr nr sp hn hd hc (isLiveB ps)) := by
  unfold audit_observed_slot_state
  cases ps
  · exact (hps rfl).elim
  all_goals
    simp only [Bool.false_eq_true, ↓reduceIte, bind_tc_ok, uncurry_apply_pair, isLiveB, tailAction]
    cases vr with
    | none =>
      cases nr with
      | none =>
        cases sp <;> cases hn <;> cases hd <;> cases hc <;>
          simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
      | some net =>
        rcases net with ⟨ni, nre⟩
        cases ni <;> cases nre <;> cases sp <;> cases hn <;> cases hd <;> cases hc <;>
          simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
    | some vm =>
      rcases vm with ⟨vi, vre⟩
      cases vi
      · cases hn <;> cases hd <;> cases hc <;>
          simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
      · cases vre <;> cases nr with
        | none =>
          cases sp <;> cases hn <;> cases hd <;> cases hc <;>
            simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair]
        | some net =>
          rcases net with ⟨ni, nre⟩
          cases ni <;> cases nre <;> cases sp <;> cases hn <;> cases hd <;> cases hc <;>
            simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair]

private theorem eval_f_t_clean
    (sp : Phase) (cp : Bool) (ps : ObservedProcessState) (up : UncertainPrepareStatus)
    (vr : Option ObservedVmRecordAudit) (nr : Option ObservedNetworkRecordAudit) :
    audit_observed_slot_state ⟨sp, false, ⟨false, true⟩, cp, ps, ⟨false, false, false⟩, up, vr, nr⟩ =
    ok (if cp && isAbsentB ps && (isDestroyedB sp || isUncertainAbsentB up) then
          ObservedSlotAuditAction.RejectClaimWithoutProcess
        else if cp && isAbsentB ps && !isDestroyedB sp && isUncertainNotQueriedB up then
          ObservedSlotAuditAction.RequireCurrentUncertainPrepare
        else tailAction vr nr sp false false false (isLiveB ps)) := by
  unfold audit_observed_slot_state
  cases cp <;> cases ps
  all_goals
    simp only [isAbsentB, isLiveB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
      Bool.false_eq_true, ↓reduceIte, bind_tc_ok, uncurry_apply_pair, tailAction]
  all_goals
    (try cases up) <;>
    cases vr with
    | none =>
      cases nr with
      | none =>
        cases sp <;>
          simp only [isDestroyedB, isUncertainAbsentB, isUncertainNotQueriedB,
            Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
      | some net =>
        rcases net with ⟨ni, nre⟩
        cases ni <;> cases nre <;> cases sp <;>
          simp only [isDestroyedB, isUncertainAbsentB, isUncertainNotQueriedB,
            Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
    | some vm =>
      rcases vm with ⟨vi, vre⟩
      cases vi <;> cases vre <;>
        (cases nr with
        | none =>
          cases sp <;>
            simp only [isDestroyedB, isUncertainAbsentB, isUncertainNotQueriedB,
              Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair]
        | some net =>
          rcases net with ⟨ni, nre⟩
          cases ni <;> cases nre <;> cases sp <;>
            simp only [isDestroyedB, isUncertainAbsentB, isUncertainNotQueriedB,
              Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair])

private theorem eval_t_absent_clean
    (sp : Phase) (fp cp : Bool) (up : UncertainPrepareStatus)
    (vr : Option ObservedVmRecordAudit) (nr : Option ObservedNetworkRecordAudit) :
    audit_observed_slot_state ⟨sp, false, ⟨true, fp⟩, cp, .Absent, ⟨false, false, false⟩, up, vr, nr⟩ =
    ok (tailAction vr nr sp false false false false) := by
  unfold audit_observed_slot_state
  cases cp <;>
    simp only [Bool.false_eq_true, ↓reduceIte, bind_tc_ok, uncurry_apply_pair, tailAction]
  all_goals
    cases vr with
    | none =>
      cases nr with
      | none =>
        cases sp <;>
          simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
      | some net =>
        rcases net with ⟨ni, nre⟩
        cases ni <;> cases nre <;> cases sp <;>
          simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
            Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
            bind_tc_ok, uncurry_apply_pair]
    | some vm =>
      rcases vm with ⟨vi, vre⟩
      cases vi <;> cases vre <;>
        (cases nr with
        | none =>
          cases sp <;>
            simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair]
        | some net =>
          rcases net with ⟨ni, nre⟩
          cases ni <;> cases nre <;> cases sp <;>
            simp only [isDestroyedB, Bool.true_and, Bool.false_and, Bool.and_true, Bool.and_false,
              Bool.true_or, Bool.false_or, Bool.or_true, Bool.or_false,
              Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true,
              bind_tc_ok, uncurry_apply_pair])

private theorem audit_observed_slot_state_eval (input : ObservedSlotAuditInput) :
    audit_observed_slot_state input = ok (
      if input.helper_pending then
        ObservedSlotAuditAction.AcceptHelperPending
      else if (input.prepare_flags.aborted_unlaunched || input.prepare_flags.failed_prepare_reclaimed) &&
              ((input.prepare_flags.aborted_unlaunched && !isAbsentB input.process_state) ||
               input.resources.has_network || input.resources.has_disk || input.resources.has_cgroup) then
        ObservedSlotAuditAction.RejectFailedPrepareResidue
      else if input.claim_present && isAbsentB input.process_state &&
              !input.prepare_flags.aborted_unlaunched &&
              (isDestroyedB input.sandbox_phase || isUncertainAbsentB input.uncertain_prepare) then
        ObservedSlotAuditAction.RejectClaimWithoutProcess
      else if input.claim_present && isAbsentB input.process_state &&
              !input.prepare_flags.aborted_unlaunched &&
              !isDestroyedB input.sandbox_phase &&
              isUncertainNotQueriedB input.uncertain_prepare then
        ObservedSlotAuditAction.RequireCurrentUncertainPrepare
      else
        tailAction input.vm_record input.network_record input.sandbox_phase
          input.resources.has_network input.resources.has_disk input.resources.has_cgroup
          (isLiveB input.process_state)) := by
  rcases input with
    ⟨sp, hp, ⟨ab, fp⟩, cp, ps, ⟨hn, hd, hc⟩, up, vr, nr⟩
  cases hp
  · cases ab
    · cases fp
      · cases cp
        · simpa using eval_f_f_f sp ps hn hd hc up vr nr
        · cases ps
          · simpa [isAbsentB, isLiveB] using eval_f_f_t_absent sp hn hd hc up vr nr
          · simpa [isAbsentB] using eval_f_f_t_nonabsent sp .Stopped hn hd hc up vr nr (by intro h; cases h)
          · simpa [isAbsentB] using eval_f_f_t_nonabsent sp .LiveOrUnknown hn hd hc up vr nr (by intro h; cases h)
      · cases hn <;> cases hd <;> cases hc
        · simpa using eval_f_t_clean sp cp ps up vr nr
        all_goals unfold audit_observed_slot_state; cases ps <;> simp [isAbsentB]
    · cases ps
      · cases hn <;> cases hd <;> cases hc
        · simpa [isAbsentB, isLiveB] using eval_t_absent_clean sp fp cp up vr nr
        all_goals unfold audit_observed_slot_state; simp [isAbsentB]
      · unfold audit_observed_slot_state; cases hn <;> cases hd <;> cases hc <;> simp [isAbsentB]
      · unfold audit_observed_slot_state; cases hn <;> cases hd <;> cases hc <;> simp [isAbsentB]
  · unfold audit_observed_slot_state; simp

private theorem tailAction_exhaustive
    (vr : Option ObservedVmRecordAudit) (nr : Option ObservedNetworkRecordAudit)
    (sp : Phase) (hn hd hc live : Bool) :
    let anyRes := hn = true ∨ hd = true ∨ hc = true
    let vmMis := ∃ vm, vr = some vm ∧ vm.identity_matches = false
    let vmRes := ∃ vm, vr = some vm ∧ vm.identity_matches = true ∧ vm.reclaimed = true ∧ (anyRes ∨ live = true)
    let netMis := ∃ net, nr = some net ∧ net.identity_matches = false
    let netRes := ∃ net, nr = some net ∧ net.identity_matches = true ∧ net.reclaimed = true ∧ hn = true
    let desLive := sp = Phase.Destroyed ∧ live = true
    let t := tailAction vr nr sp hn hd hc live
    (t = ObservedSlotAuditAction.RejectVmIdentityMismatch ↔ vmMis) ∧
    (t = ObservedSlotAuditAction.RejectReclaimedVmResidue ↔ ¬vmMis ∧ vmRes) ∧
    (t = ObservedSlotAuditAction.RejectNetworkIdentityMismatch ↔ ¬vmMis ∧ ¬vmRes ∧ netMis) ∧
    (t = ObservedSlotAuditAction.RejectReclaimedNetworkResidue ↔ ¬vmMis ∧ ¬vmRes ∧ ¬netMis ∧ netRes) ∧
    (t = ObservedSlotAuditAction.RejectDestroyedLiveVm ↔ ¬vmMis ∧ ¬vmRes ∧ ¬netMis ∧ ¬netRes ∧ desLive) ∧
    (t = ObservedSlotAuditAction.Accept ↔ ¬vmMis ∧ ¬vmRes ∧ ¬netMis ∧ ¬netRes ∧ ¬desLive) := by
  dsimp only
  unfold tailAction
  generalize hb1 : (match vr with | some vm => !vm.identity_matches | none => false) = b1
  cases b1
  · simp only [Bool.false_eq_true, ↓reduceIte]
    have hv1 : ¬∃ vm, vr = some vm ∧ vm.identity_matches = false := by
      rintro ⟨vm, hvr, h⟩; simp [hvr, h] at hb1
    generalize hb2 : (match vr with
      | some vm => vm.identity_matches && vm.reclaimed && (hn || hd || hc || live)
      | none => false) = b2
    cases b2
    · simp only [Bool.false_eq_true, ↓reduceIte]
      have hv2 : ¬∃ vm, vr = some vm ∧ vm.identity_matches = true ∧ vm.reclaimed = true ∧
          ((hn = true ∨ hd = true ∨ hc = true) ∨ live = true) := by
        rintro ⟨vm, hvr, hid, hrec, hor⟩
        simp only [hvr, hid, hrec, Bool.true_and] at hb2
        rcases hor with (rfl | rfl | rfl) | rfl <;> simp at hb2
      generalize hb3 : (match nr with | some net => !net.identity_matches | none => false) = b3
      cases b3
      · simp only [Bool.false_eq_true, ↓reduceIte]
        have hn1 : ¬∃ net, nr = some net ∧ net.identity_matches = false := by
          rintro ⟨net, hnr, h⟩; simp [hnr, h] at hb3
        generalize hb4 : (match nr with
          | some net => net.identity_matches && net.reclaimed && hn
          | none => false) = b4
        cases b4
        · simp only [Bool.false_eq_true, ↓reduceIte]
          have hn2 : ¬∃ net, nr = some net ∧ net.identity_matches = true ∧ net.reclaimed = true ∧ hn = true := by
            rintro ⟨net, hnr, hid, hrec, hhn⟩; simp [hnr, hid, hrec, hhn] at hb4
          cases hdl : (isDestroyedB sp && live)
          · simp only [Bool.false_eq_true, ↓reduceIte]
            have hdl' : ¬(sp = Phase.Destroyed ∧ live = true) := by
              rintro ⟨rfl, rfl⟩; simp [isDestroyedB] at hdl
            simp only [hv1, hv2, hn1, hn2, hdl', not_false_eq_true, true_and,
              reduceCtorEq, iff_self, and_self]
          · simp only [↓reduceIte]
            simp only [Bool.and_eq_true, isDestroyedB_eq_true] at hdl
            have hv2' : ¬∃ vm, vr = some vm ∧ vm.identity_matches = true ∧ vm.reclaimed = true ∧
                ((hn = true ∨ hd = true ∨ hc = true) ∨ True) := by
              intro h; exact hv2 (by simpa [hdl.2] using h)
            simp only [hv1, hv2', hn1, hn2, hdl, not_false_eq_true, not_true_eq_false,
              and_false, reduceCtorEq, iff_self, and_self]
        · simp only [↓reduceIte]
          have hn2 : ∃ net, nr = some net ∧ net.identity_matches = true ∧ net.reclaimed = true ∧ hn = true := by
            cases nr with
            | none => simp at hb4
            | some net =>
              simp only [Bool.and_eq_true] at hb4
              exact ⟨net, rfl, hb4.1.1, hb4.1.2, hb4.2⟩
          simp [hv1, hv2, hn1, hn2]
      · simp only [↓reduceIte]
        have hn1 : ∃ net, nr = some net ∧ net.identity_matches = false := by
          cases nr with
          | none => simp at hb3
          | some net => exact ⟨net, rfl, by simpa using hb3⟩
        simp [hv1, hv2, hn1]
    · simp only [↓reduceIte]
      have hv2 : ∃ vm, vr = some vm ∧ vm.identity_matches = true ∧ vm.reclaimed = true ∧
          ((hn = true ∨ hd = true ∨ hc = true) ∨ live = true) := by
        cases vr with
        | none => simp at hb2
        | some vm =>
          simp only [Bool.and_eq_true, Bool.or_eq_true] at hb2
          exact ⟨vm, rfl, hb2.1.1, hb2.1.2, by tauto⟩
      simp [hv1, hv2]
  · simp only [↓reduceIte]
    have hv : ∃ vm, vr = some vm ∧ vm.identity_matches = false := by
      cases vr with
      | none => simp at hb1
      | some vm => exact ⟨vm, rfl, by simpa using hb1⟩
    simp [hv]

private theorem tailAction_ne_early
    (vr : Option ObservedVmRecordAudit) (nr : Option ObservedNetworkRecordAudit)
    (sp : Phase) (hn hd hc live : Bool) :
    let t := tailAction vr nr sp hn hd hc live
    t ≠ ObservedSlotAuditAction.AcceptHelperPending ∧
    t ≠ ObservedSlotAuditAction.RejectFailedPrepareResidue ∧
    t ≠ ObservedSlotAuditAction.RejectClaimWithoutProcess ∧
    t ≠ ObservedSlotAuditAction.RequireCurrentUncertainPrepare := by
  dsimp only
  unfold tailAction
  by_cases h1 : (match vr with | some vm => !vm.identity_matches | none => false) = true
  · rw [if_pos h1]; simp
  · rw [if_neg h1]
    generalize (match vr with
      | some vm => vm.identity_matches && vm.reclaimed && (hn || hd || hc || live)
      | none => false) = b2
    cases b2 <;> simp only [↓reduceIte, Bool.false_eq_true]
    · generalize (match nr with | some net => !net.identity_matches | none => false) = b3
      cases b3 <;> simp only [↓reduceIte, Bool.false_eq_true]
      · generalize (match nr with
          | some net => net.identity_matches && net.reclaimed && hn
          | none => false) = b4
        cases b4 <;> simp only [↓reduceIte, Bool.false_eq_true]
        · cases (isDestroyedB sp && live) <;> simp
        · simp
      · simp
    · simp

@[qedup.proof of := AuditObservedSlotStateExhaustive]
theorem audit_observed_slot_state_exhaustive_ok :
    AuditObservedSlotStateExhaustive := by
  intro input
  rw [audit_observed_slot_state_eval]
  by_cases h1 : input.helper_pending = true
  · simp [h1]
  · simp only [h1, Bool.false_eq_true, ↓reduceIte, not_false_eq_true, true_and]
    by_cases h2 :
        (input.prepare_flags.aborted_unlaunched = true ∨
         input.prepare_flags.failed_prepare_reclaimed = true) ∧
        ((input.prepare_flags.aborted_unlaunched = true ∧
            input.process_state ≠ ObservedProcessState.Absent) ∨
         (input.resources.has_network = true ∨
          input.resources.has_disk = true ∨
          input.resources.has_cgroup = true))
    · have hb2 :
          ((input.prepare_flags.aborted_unlaunched ||
              input.prepare_flags.failed_prepare_reclaimed) &&
            ((input.prepare_flags.aborted_unlaunched && !isAbsentB input.process_state) ||
              input.resources.has_network || input.resources.has_disk ||
              input.resources.has_cgroup)) = true := by
        simp only [Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', isAbsentB_eq_false]
        tauto
      rw [if_pos hb2]
      simp [h2]
    · have hb2 :
          ((input.prepare_flags.aborted_unlaunched ||
              input.prepare_flags.failed_prepare_reclaimed) &&
            ((input.prepare_flags.aborted_unlaunched && !isAbsentB input.process_state) ||
              input.resources.has_network || input.resources.has_disk ||
              input.resources.has_cgroup)) = false := by
        cases h :
            ((input.prepare_flags.aborted_unlaunched ||
                input.prepare_flags.failed_prepare_reclaimed) &&
              ((input.prepare_flags.aborted_unlaunched && !isAbsentB input.process_state) ||
                input.resources.has_network || input.resources.has_disk ||
                input.resources.has_cgroup))
        · rfl
        · exfalso
          simp only [Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', isAbsentB_eq_false] at h
          exact h2 (by tauto)
      rw [if_neg (by simp [hb2])]
      simp only [h2, not_false_eq_true, true_and, iff_false]
      by_cases h3 :
          (input.claim_present = true ∧
           input.process_state = ObservedProcessState.Absent ∧
           input.prepare_flags.aborted_unlaunched = false) ∧
          (input.sandbox_phase = Phase.Destroyed ∨
           input.uncertain_prepare = UncertainPrepareStatus.Absent)
      · have hb3 :
            (input.claim_present && isAbsentB input.process_state &&
              !input.prepare_flags.aborted_unlaunched &&
              (isDestroyedB input.sandbox_phase || isUncertainAbsentB input.uncertain_prepare)) = true := by
          simp only [Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', isAbsentB_eq_true,
            isDestroyedB_eq_true, isUncertainAbsentB_eq_true]
          tauto
        rw [if_pos hb3]
        rcases h3 with ⟨⟨hc, hp, hab⟩, hd | hu⟩
        · simp [hc, hp, hab, hd]
        · simp [hc, hp, hab, hu]
      · have hb3 :
            (input.claim_present && isAbsentB input.process_state &&
              !input.prepare_flags.aborted_unlaunched &&
              (isDestroyedB input.sandbox_phase || isUncertainAbsentB input.uncertain_prepare)) = false := by
          cases h :
              (input.claim_present && isAbsentB input.process_state &&
                !input.prepare_flags.aborted_unlaunched &&
                (isDestroyedB input.sandbox_phase || isUncertainAbsentB input.uncertain_prepare))
          · rfl
          · exfalso
            simp only [Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', isAbsentB_eq_true,
              isDestroyedB_eq_true, isUncertainAbsentB_eq_true] at h
            exact h3 (by tauto)
        rw [if_neg (by simp [hb3])]
        by_cases h4 :
            (input.claim_present = true ∧
             input.process_state = ObservedProcessState.Absent ∧
             input.prepare_flags.aborted_unlaunched = false) ∧
            input.sandbox_phase ≠ Phase.Destroyed ∧
            input.uncertain_prepare = UncertainPrepareStatus.NotQueried
        · have hb4 :
              (input.claim_present && isAbsentB input.process_state &&
                !input.prepare_flags.aborted_unlaunched &&
                !isDestroyedB input.sandbox_phase &&
                isUncertainNotQueriedB input.uncertain_prepare) = true := by
            simp only [Bool.and_eq_true, Bool.not_eq_true', isAbsentB_eq_true,
              isDestroyedB_eq_false, isUncertainNotQueriedB_eq_true]
            tauto
          rw [if_pos hb4]
          simp [h4]
        · have hb4 :
              (input.claim_present && isAbsentB input.process_state &&
                !input.prepare_flags.aborted_unlaunched &&
                !isDestroyedB input.sandbox_phase &&
                isUncertainNotQueriedB input.uncertain_prepare) = false := by
            cases h :
                (input.claim_present && isAbsentB input.process_state &&
                  !input.prepare_flags.aborted_unlaunched &&
                  !isDestroyedB input.sandbox_phase &&
                  isUncertainNotQueriedB input.uncertain_prepare)
            · rfl
            · exfalso
              simp only [Bool.and_eq_true, Bool.not_eq_true', isAbsentB_eq_true,
                isDestroyedB_eq_false, isUncertainNotQueriedB_eq_true] at h
              exact h4 (by tauto)
          rw [if_neg (by simp [hb4])]
          rcases tailAction_ne_early input.vm_record input.network_record input.sandbox_phase
            input.resources.has_network input.resources.has_disk input.resources.has_cgroup
            (isLiveB input.process_state) with ⟨hne1, hne2, hne3, hne4⟩
          have htail := tailAction_exhaustive input.vm_record input.network_record input.sandbox_phase
            input.resources.has_network input.resources.has_disk input.resources.has_cgroup
            (isLiveB input.process_state)
          simp only [h3, h4, not_false_eq_true, true_and, isLiveB_eq_true, ok.injEq,
            hne1, hne2, hne3, hne4] at htail ⊢
          exact htail

@[qedup.proof of := AuditObservedSlotStateLazyQueryResolves]
theorem audit_observed_slot_state_lazy_query_resolves_ok :
    AuditObservedSlotStateLazyQueryResolves := by
  intro input
  have hq := (audit_observed_slot_state_exhaustive_ok input).2.2.2.1
  constructor
  · intro hne heq
    exact hne (hq.mp heq).2.2.2.2
  · intro heq
    rcases hq.mp heq with ⟨_, _, ⟨hc, hp, hab⟩, hnd, hun⟩
    exact ⟨by cases h : input.helper_pending <;> simp_all, hc, hp, hab, hnd, hun⟩

@[qedup.proof of := AuditObservedSlotStateGuardsDestroyedAndReclaimed]
theorem audit_observed_slot_state_guards_destroyed_and_reclaimed_ok :
    AuditObservedSlotStateGuardsDestroyedAndReclaimed := by
  intro input hacc
  rcases ((audit_observed_slot_state_exhaustive_ok input).2.2.2.2.2.2.2.2.2).mp hacc with
    ⟨hh, hfp, hcr, hcq, hvi, hvr, hni, hnr, hdl⟩
  refine ⟨?_, hfp, hdl, ?_, ?_, ?_⟩
  · cases h : input.helper_pending <;> simp_all
  · intro vm hvm
    have hid : vm.identity_matches = true := by
      cases h : vm.identity_matches
      · exfalso; exact hvi ⟨vm, hvm, h⟩
      · rfl
    refine ⟨hid, fun hrec =>
      ⟨fun hres => hvr ⟨vm, hvm, hid, hrec, Or.inl hres⟩,
       fun hlive => hvr ⟨vm, hvm, hid, hrec, Or.inr hlive⟩⟩⟩
  · intro net hnet
    have hid : net.identity_matches = true := by
      cases h : net.identity_matches
      · exfalso; exact hni ⟨net, hnet, h⟩
      · rfl
    refine ⟨hid, ?_⟩
    intro hrec
    cases h : input.resources.has_network
    · rfl
    · exfalso; exact hnr ⟨net, hnet, hid, hrec, h⟩
  · intro hgate
    have hnd : input.sandbox_phase ≠ Phase.Destroyed := by
      intro hd
      exact hcr ⟨hgate, Or.inl hd⟩
    refine ⟨hnd, ?_⟩
    cases h : input.uncertain_prepare
    · exfalso; exact hcq ⟨hgate, hnd, h⟩
    · rfl
    · exfalso; exact hcr ⟨hgate, Or.inr h⟩

end Proofs.Units.ControllerService.StartupInventory
