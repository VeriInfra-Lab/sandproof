import Qedup
import Aeneas
import Proofs.Units.SandboxRuntime.RestoreLineage.Contract

namespace Proofs.Units.SandboxRuntime.RestoreLineage

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.snapshot_policy
open Extracted.SandboxRuntime.linux.snapshot_restore
open Extracted.SandboxRuntime.linux.snapshot.diff
open Extracted.SandboxRuntime.linux.snapshot.request_end

@[qedup.proof of := RestoreIntentValidIff]
theorem restore_intent_valid_iff_ok :
    RestoreIntentValidIff := by
  intro version same_id same_cfg same_man same_work boot_ok
  unfold restore_intent_valid
  by_cases hv : version = 1#u32 <;>
    cases same_id <;> cases same_cfg <;> cases same_man <;> cases same_work <;> cases boot_ok <;>
    simp [hv]

@[qedup.proof of := RestoreBootPlanValidIff]
theorem restore_boot_plan_valid_iff_ok :
    RestoreBootPlanValidIff := by
  intro legacy_mmio prot_matches prot_none
  constructor
  · intro _; simp [restore_boot_plan_valid]
  · intro _; simp [restore_boot_plan_valid]

@[qedup.proof of := LoadedRecordMatchesIff]
theorem loaded_record_matches_iff_ok :
    LoadedRecordMatchesIff := by
  intro same_intent same_proc
  cases same_intent <;> cases same_proc <;> simp [loaded_record_matches]

@[qedup.proof of := RestoreTimeoutValidBounds]
theorem restore_timeout_valid_bounds_ok :
    RestoreTimeoutValidBounds := by
  intro secs nanos
  unfold restore_timeout_valid
  simp only [UScalar.lt_equiv, UScalar.eq_equiv]
  have h1 : (1#u64).val = 1 := rfl
  have h300 : (300#u64).val = 300 := rfl
  rw [h1, h300]
  split_ifs with hlt1 hlt300 heq300
  · simp; omega
  · simp; omega
  · simp [ok.injEq, decide_eq_true_eq]
    constructor
    · intro h
      refine ⟨by omega, Or.inr ⟨heq300, h⟩⟩
    · rintro ⟨_, hlt | ⟨_, hnanos⟩⟩
      · omega
      · exact hnanos
  · simp; omega

@[qedup.proof of := DecideActivationStepGuards]
theorem decide_activation_step_guards_ok :
    DecideActivationStepGuards := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro st; rfl
  · rfl
  · rfl
  · rfl

@[qedup.proof of := AcceptsActivationOutcomeIff]
theorem accepts_activation_outcome_iff_ok :
    AcceptsActivationOutcomeIff := by
  intro same_proc after_st
  cases same_proc <;> cases after_st <;>
    simp [accepts_activation_outcome,
      LoadedSnapshotState.Insts.CoreCmpPartialEqLoadedSnapshotState.eq,
      read_discriminant, LoadedSnapshotState.read_discriminant]

@[qedup.proof of := LoadRequestPausedOnlyIff]
theorem load_request_paused_only_iff_ok :
    LoadRequestPausedOnlyIff := by
  intro resume_vm clock_rt net_empty
  cases resume_vm <;> cases clock_rt <;> cases net_empty <;>
    simp [load_request_paused_only]

@[qedup.proof of := AcceptsBackingMemoryFactsIff]
theorem accepts_backing_memory_facts_iff_ok :
    AcceptsBackingMemoryFactsIff := by
  intro is_file length expected_size links uid req_u gid req_g mode
  unfold accepts_backing_memory_facts
  simp only [lift, bind_tc_ok]
  cases is_file
  · simp
  · by_cases hlen : length = expected_size <;>
    by_cases hlinks : links = 1#u64 <;>
    by_cases huid : uid = req_u <;>
    by_cases hgid : gid = req_g <;>
    simp [hlen, hlinks, huid, hgid, decide_eq_true_eq]

@[qedup.proof of := PermitsCaptureRequestKindGuards]
theorem permits_capture_request_kind_guards_ok :
    PermitsCaptureRequestKindGuards := by
  refine ⟨?_, ?_, ?_⟩
  · intro same_src ak
    cases same_src <;> cases ak <;>
      simp [permits_capture_request_kind, bind_tc_ok]
  · intro ak ret
    rcases ret with _ | ⟨_ | _⟩ <;>
      simp [permits_capture_request_kind, bind_tc_ok]
  · intro same_src ak ret h
    cases same_src
    · simp [permits_capture_request_kind] at h
    · rcases ak with _ | ⟨_ | _⟩ <;> rcases ret with _ | ⟨_ | _⟩ <;>
        simp [permits_capture_request_kind] at h ⊢

end Proofs.Units.SandboxRuntime.RestoreLineage
