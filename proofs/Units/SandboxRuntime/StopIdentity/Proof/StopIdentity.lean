import Qedup
import Aeneas
import Proofs.Units.SandboxRuntime.StopIdentity.Contract

namespace Proofs.Units.SandboxRuntime.StopIdentity

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.linux
open Extracted.SandboxRuntime.linux.helper_gate
open Extracted.SandboxRuntime.linux.original_stop

@[qedup.proof of := ValidProcessIdentityFieldsIff]
theorem valid_process_identity_fields_iff_ok : ValidProcessIdentityFieldsIff := by
  intro pid ticks boot_ok
  unfold valid_process_identity_fields
  have hi : IScalar.hcast .U32 core.num.I32.MAX = 2147483647#u32 := by decide
  simp only [hi, lift, bind_tc_ok]
  by_cases hpid0 : pid = 0#u32
  · simp [hpid0]
  · by_cases hpidMax : pid ≤ 2147483647#u32
    · by_cases hticks : ticks = 0#u64
      · simp [hpid0, hpidMax, hticks]
      · cases boot_ok
        · simp [hpid0, hpidMax, hticks]
        · simp [hpid0, hpidMax, hticks]
          exact ⟨by scalar_tac, by scalar_tac, by scalar_tac⟩
    · simp [hpid0, hpidMax]
      intro _ hle
      have : pid ≤ 2147483647#u32 := by scalar_tac
      exact absurd this hpidMax

@[qedup.proof of := ValidBootIdByteSpec]
theorem valid_boot_id_byte_spec_ok : ValidBootIdByteSpec := by
  intro idx b
  constructor
  · intro hidx
    unfold valid_boot_id_byte
    rcases hidx with h8 | h13 | h18 | h23
    · have : idx = 8#usize := by scalar_tac
      simp [this]
    · have : idx = 13#usize := by scalar_tac
      simp [this]
    · have : idx = 18#usize := by scalar_tac
      simp [this]
    · have : idx = 23#usize := by scalar_tac
      simp [this]
  · intro h8 h13 h18 h23
    have hne8 : idx ≠ 8#usize := by scalar_tac
    have hne13 : idx ≠ 13#usize := by scalar_tac
    have hne18 : idx ≠ 18#usize := by scalar_tac
    have hne23 : idx ≠ 23#usize := by scalar_tac
    unfold valid_boot_id_byte
    simp only [hne8, hne13, hne18, hne23, ↓reduceIte]
    split_ifs <;> simp [ge_iff_le] at * <;> omega

@[qedup.proof of := AcceptsStopSourceIdentityIff]
theorem accepts_stop_source_identity_iff_ok : AcceptsStopSourceIdentityIff := by
  intro exp_ok r_pid r_start e_pid e_start r_boot_ok h_boot_ok
  unfold accepts_stop_source_identity
  cases exp_ok <;> cases r_boot_ok <;> cases h_boot_ok <;>
    by_cases hp : r_pid = e_pid <;> by_cases hs : r_start = e_start <;>
    simp [hp, hs]

@[qedup.proof of := ClassifyVerifiedProcessNoPidReuseKill]
theorem classify_verified_process_no_pid_reuse_kill_ok :
    ClassifyVerifiedProcessNoPidReuseKill := by
  intro rec_start obs_start state cmd_ok
  constructor
  · intro hne
    unfold classify_verified_process
    simp [hne]
  · intro hstate
    unfold classify_verified_process
    by_cases heq : obs_start = rec_start
    · rcases hstate with rfl | rfl <;> simp [heq]
    · simp [heq]

@[qedup.proof of := ClassifyVerifiedProcessSignalIff]
theorem classify_verified_process_signal_iff_ok :
    ClassifyVerifiedProcessSignalIff := by
  intro rec_start obs_start state cmd_ok
  unfold classify_verified_process
  by_cases hs : obs_start = rec_start <;>
    by_cases hZ : state = 90#u8 <;>
    by_cases hX : state = 88#u8 <;>
    cases cmd_ok <;>
    simp [hs, hZ, hX]

end Proofs.Units.SandboxRuntime.StopIdentity
