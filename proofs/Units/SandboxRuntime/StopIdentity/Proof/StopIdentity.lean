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

@[qedup.proof of := ValidBootIdBytesIff]
theorem valid_boot_id_bytes_iff_ok : ValidBootIdBytesIff := by
  intro bytes
  unfold valid_boot_id_bytes
  by_cases hlen : bytes.length = 36
  · have hlen_u : Slice.len bytes = 36#usize := by
      apply UScalar.eq_of_val_eq
      simpa using hlen
    simp only [hlen_u, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, hlen, true_and]
    let propAt (i : Nat) : Prop :=
      (i = 8 ∨ i = 13 ∨ i = 18 ∨ i = 23 → bytes[i]! = 45#u8) ∧
      (i ≠ 8 → i ≠ 13 → i ≠ 18 → i ≠ 23 →
        (48 ≤ (bytes[i]!).val ∧ (bytes[i]!).val ≤ 57) ∨
        (97 ≤ (bytes[i]!).val ∧ (bytes[i]!).val ≤ 102))
    have hloop :
        Aeneas.Std.WP.spec
          (valid_boot_id_bytes_loop bytes 0#usize)
          (fun b => b = true ↔ ∀ i, i < 36 → propAt i) := by
      unfold valid_boot_id_bytes_loop
      apply Aeneas.Std.loop.spec_decr_nat
        (measure := fun idx => 36 - idx.val)
        (inv := fun idx => idx.val ≤ 36 ∧ ∀ k, k < idx.val → propAt k)
        (post := fun b => b = true ↔ ∀ i, i < 36 → propAt i)
      · intro idx ⟨hidx_le, hinv⟩
        unfold valid_boot_id_bytes_loop.body
        by_cases hlt : idx < 36#usize
        · have hlt_nat : idx.val < 36 := by scalar_tac
          have hbound : idx.val < bytes.length := by omega
          simp only [hlt, ↓reduceIte]
          obtain ⟨b, hb_eq, hb_val⟩ :=
            Aeneas.Std.WP.spec_imp_exists (Slice.index_usize_spec bytes idx hbound)
          rw [hb_eq, bind_tc_ok]
          subst hb_val
          have hbyte_spec := valid_boot_id_byte_spec_ok idx bytes.val[idx.val]
          have hbyte_res :
              ∃ res : Bool, valid_boot_id_byte idx bytes.val[idx.val] = ok res := by
            unfold valid_boot_id_byte
            split_ifs <;> exact ⟨_, rfl⟩
          obtain ⟨res, hres⟩ := hbyte_res
          rw [hres, bind_tc_ok]
          cases res
          · simp only [Bool.false_eq_true, ↓reduceIte, Aeneas.Std.WP.spec_ok,
              false_iff, not_forall]
            refine ⟨idx.val, hlt_nat, ?_⟩
            intro hprop
            have htrue : valid_boot_id_byte idx bytes.val[idx.val] = ok true := by
              have hget : bytes[idx.val]! = bytes.val[idx.val] := by
                simp [Slice.getElem!_Nat_eq, List.getElem!_eq_getElem?_getD,
                  List.getElem?_eq_getElem hbound]
              dsimp only [propAt] at hprop
              rw [hget] at hprop
              by_cases hsep : idx.val = 8 ∨ idx.val = 13 ∨ idx.val = 18 ∨ idx.val = 23
              · exact (hbyte_spec.1 hsep).mpr (hprop.1 hsep)
              · push Not at hsep
                exact (hbyte_spec.2 hsep.1 hsep.2.1 hsep.2.2.1 hsep.2.2.2).mpr
                  (hprop.2 hsep.1 hsep.2.1 hsep.2.2.1 hsep.2.2.2)
            rw [hres] at htrue
            simp at htrue
          · simp only [↓reduceIte]
            obtain ⟨next, hnext, hnext_val⟩ :=
              Aeneas.Std.WP.spec_imp_exists
                (Usize.add_spec (x := idx) (y := 1#usize) (by scalar_tac))
            rw [hnext, bind_tc_ok]
            simp only [Aeneas.Std.WP.spec_ok]
            refine ⟨⟨by scalar_tac, ?_⟩, by scalar_tac⟩
            intro k hk
            by_cases hkeq : k = idx.val
            · subst hkeq
              have hget : bytes[idx.val]! = bytes.val[idx.val] := by
                simp [Slice.getElem!_Nat_eq, List.getElem!_eq_getElem?_getD,
                  List.getElem?_eq_getElem hbound]
              dsimp only [propAt]
              rw [hget]
              constructor
              · intro hsep
                exact (hbyte_spec.1 hsep).mp hres
              · intro h1 h2 h3 h4
                exact (hbyte_spec.2 h1 h2 h3 h4).mp hres
            · exact hinv k (by scalar_tac)
        · simp only [hlt, ↓reduceIte, Aeneas.Std.WP.spec_ok, true_iff]
          intro i hi
          exact hinv i (by scalar_tac)
      · exact ⟨by scalar_tac, fun k hk => by scalar_tac⟩
    rcases Aeneas.Std.WP.spec_imp_exists hloop with ⟨b, hb_eq, hb_iff⟩
    rw [hb_eq]
    simpa [propAt] using hb_iff
  · have hlen_ne : (Slice.len bytes != 36#usize) = true := by
      simp only [bne_iff_ne, ne_eq]
      intro heq
      apply hlen
      have hv : (Slice.len bytes).val = (36#usize).val := congrArg UScalar.val heq
      simpa using hv
    simp [hlen_ne, hlen]

end Proofs.Units.SandboxRuntime.StopIdentity
