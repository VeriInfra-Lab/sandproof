import Qedup
import Aeneas
import Proofs.Units.SandboxRuntime.BundleIntegrity.Contract

namespace Proofs.Units.SandboxRuntime.BundleIntegrity

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.snapshot_policy
open Extracted.SandboxRuntime.snapshot_store.merkle

@[qedup.proof of := AcceptsIff]
theorem accepts_iff_ok : AcceptsIff := by
  intro facts expected_owner max_length
  unfold accepts
  simp only [lift, bind_tc_ok]
  by_cases hreg : facts.regular = true
  · simp only [hreg, ↓reduceIte, true_and]
    by_cases hown : facts.owner = expected_owner
    · simp only [hown, ↓reduceIte, true_and]
      by_cases hmode : (facts.mode &&& 63#u32) = 0#u32
      · simp only [hmode, ↓reduceIte, true_and]
        by_cases hlinks : facts.links = 1#u64
        · simp only [hlinks, ↓reduceIte, true_and]
          by_cases hpos : facts.length > 0#u64
          · simp only [hpos, ↓reduceIte, ok.injEq, decide_eq_true_eq]
            have hpos' : 0 < facts.length.val := by scalar_tac
            constructor
            · intro hle
              exact ⟨hpos', by scalar_tac⟩
            · intro ⟨_, hle⟩
              scalar_tac
          · simp only [hpos, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff, not_and]
            intro hpos' _
            apply hpos
            scalar_tac
        · simp [hlinks]
      · simp [hmode]
    · simp [hown]
  · simp [hreg]

@[qedup.proof of := AcceptsSealedFileIff]
theorem accepts_sealed_file_iff_ok : AcceptsSealedFileIff := by
  intro facts expected_owner max_length
  have ⟨b, hb⟩ : ∃ b : Bool, accepts facts expected_owner max_length = ok b := by
    unfold accepts
    simp only [lift, bind_tc_ok]
    split_ifs <;> exact ⟨_, rfl⟩
  unfold accepts_sealed_file
  rw [hb, bind_tc_ok]
  cases b <;> simp [lift, bind_tc_ok]

@[qedup.proof of := AcceptsTrustedDirectoryGuards]
theorem accepts_trusted_directory_guards_ok : AcceptsTrustedDirectoryGuards := by
  intro is_dir uid mode expected_owner priv
  unfold accepts_trusted_directory
  simp only [lift, bind_tc_ok]
  cases is_dir
  · simp
  · simp only [↓reduceIte, true_and]
    by_cases huid0 : uid = 0#u32
    · subst huid0
      simp only [bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_or]
      by_cases hm18 : (mode &&& 18#u32) = 0#u32
      · simp only [hm18, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, true_or, true_and]
        cases priv
        · simp
        · by_cases heq : (0#u32 : Std.U32) = expected_owner
          · simp [← heq]
          · simp [heq]
      · have hb18 : ((mode &&& 18#u32) != 0#u32) = true := by simp [hm18]
        simp only [hb18, ↓reduceIte, hm18, false_or]
        by_cases hm512 : (mode &&& 512#u32) = 0#u32
        · simp [hm512]
        · have hb512 : ((mode &&& 512#u32) != 0#u32) = true := by simp [hm512]
          simp only [hb512, ↓reduceIte, ne_eq, hm512, not_false_eq_true, and_self, true_and]
          cases priv
          · simp
          · by_cases heq : (0#u32 : Std.U32) = expected_owner
            · simp [← heq]
            · simp [heq]
    · have hbuid0 : (uid != 0#u32) = true := by simp [huid0]
      simp only [hbuid0, ↓reduceIte, huid0, false_or]
      by_cases huide : uid = expected_owner
      · have hbe : (uid != expected_owner) = false := by simp [huide]
        simp only [hbe, Bool.false_eq_true, ↓reduceIte, huide, true_and]
        by_cases hm18 : (mode &&& 18#u32) = 0#u32
        · have hb18 : ((mode &&& 18#u32) != 0#u32) = false := by simp [hm18]
          simp only [hb18, Bool.false_eq_true, ↓reduceIte, hm18, true_or, true_and]
          cases priv
          · simp
          · simp [huide]
        · have hb18 : ((mode &&& 18#u32) != 0#u32) = true := by simp [hm18]
          simp [hb18, hm18, huid0]
      · have hbe : (uid != expected_owner) = true := by simp [huide]
        simp [hbe, huide]

@[qedup.proof of := AcceptsSealedBundleDirIff]
theorem accepts_sealed_bundle_dir_iff_ok : AcceptsSealedBundleDirIff := by
  intro uid mode expected_owner
  unfold accepts_sealed_bundle_dir
  by_cases h : uid = expected_owner <;> simp [h, lift, bind_tc_ok]

@[qedup.proof of := AcceptsPublishRequirementsIff]
theorem accepts_publish_requirements_iff_ok : AcceptsPublishRequirementsIff := by
  intro manifest_len max_manifest_bytes measurements_match has_state has_memory has_disk
  unfold accepts_publish_requirements
  by_cases hpos : manifest_len > 0#usize
  · simp only [hpos, ↓reduceIte]
    have hpos' : 0 < manifest_len.val := by scalar_tac
    by_cases hle : manifest_len ≤ max_manifest_bytes
    · simp only [hle, ↓reduceIte]
      have hle' : manifest_len.val ≤ max_manifest_bytes.val := by scalar_tac
      cases measurements_match <;> cases has_state <;> cases has_memory <;> cases has_disk <;>
        simp [hpos', hle']
    · simp only [hle, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff, not_and]
      intro _ hle' _ _ _ _
      apply hle
      scalar_tac
  · simp only [hpos, ↓reduceIte, ok.injEq, Bool.false_eq_true, false_iff, not_and]
    intro hpos' _ _ _ _ _
    apply hpos
    scalar_tac

@[qedup.proof of := AcceptsStampedMeasurementIff]
theorem accepts_stamped_measurement_iff_ok : AcceptsStampedMeasurementIff := by
  intro stamp_matches extra_bytes_read
  unfold accepts_stamped_measurement
  cases stamp_matches <;> simp

@[qedup.proof of := AcceptsLiveHandoffHeaderIff]
theorem accepts_live_handoff_header_iff_ok : AcceptsLiveHandoffHeaderIff := by
  intro key_m dir_m man_m dig_m
  unfold accepts_live_handoff_header
  cases key_m <;> cases dir_m <;> cases man_m <;> cases dig_m <;> simp

@[qedup.proof of := CacheEpochPermitsInstallBlocksStale]
theorem cache_epoch_permits_install_blocks_stale_ok : CacheEpochPermitsInstallBlocksStale := by
  intro start_ep latest_failed
  refine ⟨?_, ?_, ?_⟩
  · cases start_ep <;> cases latest_failed
    · simp [cache_epoch_permits_install]
    · simp [cache_epoch_permits_install]
    · simp [cache_epoch_permits_install]
    · rename_i s f
      unfold cache_epoch_permits_install
      simp only [ok.injEq, decide_eq_true_eq]
      constructor <;> intro h <;> scalar_tac
  · intro s f hlt
    unfold cache_epoch_permits_install
    simp only [ok.injEq, decide_eq_false_iff_not]
    scalar_tac
  · intro f
    simp [cache_epoch_permits_install]

private theorem merkle_chunk_bytes_eq : CHUNK_BYTES_U64 = ok 4194304#u64 := by
  unfold CHUNK_BYTES_U64
  have h1 : (4#u64 : Std.U64).val * (1024#u64 : Std.U64).val ≤ UScalar.max .U64 := by scalar_tac
  have hSpec1 := UScalar.mul_bv_spec (x := (4#u64 : Std.U64)) (y := (1024#u64 : Std.U64)) h1
  cases hm1 : (4#u64 * 1024#u64 : Result Std.U64) using Result.cases with
  | ret a =>
    rw [hm1] at hSpec1
    simp at hSpec1
    have ha_eq : a = 4096#u64 := by scalar_tac
    subst ha_eq
    simp only [bind_tc_ok]
    have h2 : (4096#u64 : Std.U64).val * (1024#u64 : Std.U64).val ≤ UScalar.max .U64 := by scalar_tac
    have hSpec2 := UScalar.mul_bv_spec (x := (4096#u64 : Std.U64)) (y := (1024#u64 : Std.U64)) h2
    cases hm2 : (4096#u64 * 1024#u64 : Result Std.U64) using Result.cases with
    | ret c =>
      rw [hm2] at hSpec2
      simp at hSpec2
      have hc_eq : c = 4194304#u64 := by scalar_tac
      subst hc_eq
      rfl
    | vis i k => rw [hm2] at hSpec2; simp at hSpec2
    | div => rw [hm2] at hSpec2; simp at hSpec2
  | vis i k => rw [hm1] at hSpec1; simp at hSpec1
  | div => rw [hm1] at hSpec1; simp at hSpec1

@[qedup.proof of := MerkleChunkSpanInBounds]
theorem merkle_chunk_span_in_bounds_ok : MerkleChunkSpanInBounds := by
  constructor
  · intro file_len index offset len
    unfold merkle_chunk_span
    rw [merkle_chunk_bytes_eq, bind_tc_ok]
    simp only [lift, bind_tc_ok]
    have hmul := U64.checked_mul_bv_spec index 4194304#u64
    cases hchk : U64.checked_mul index 4194304#u64 with
    | none =>
      rw [hchk] at hmul
      simp only [ok.injEq, reduceCtorEq, false_iff, not_and]
      intro hoff _
      have hoffMax : offset.val ≤ Std.U64.max := by
        have hb := offset.hBounds
        scalar_tac
      omega
    | some off =>
      rw [hchk] at hmul
      dsimp only at hmul
      obtain ⟨_, hval, _⟩ := hmul
      have hoff4 : off.val = index.val * 4194304 := by simpa using hval
      by_cases hge : off ≥ file_len
      · simp only [hge, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff, not_and]
        intro hoff hlt
        scalar_tac
      · simp only [hge, ↓reduceIte]
        have hlt : off.val < file_len.val := by scalar_tac
        have hsub_le : off.val ≤ file_len.val := by scalar_tac
        have hSubSpec := U64.sub_spec hsub_le
        cases hsub : (file_len - off : Result Std.U64) using Result.cases with
        | vis i k => rw [hsub] at hSubSpec; simp at hSubSpec
        | div => rw [hsub] at hSubSpec; simp at hSubSpec
        | ret rem =>
          rw [hsub] at hSubSpec
          simp at hSubSpec
          obtain ⟨hrem_val, _⟩ := hSubSpec
          have hsub' : (file_len - off : Result Std.U64) = ok rem := hsub
          rw [hsub', bind_tc_ok]
          by_cases hrem : rem < 4194304#u64
          · simp only [hrem, ↓reduceIte, ok.injEq, Option.some.injEq, Prod.mk.injEq]
            have hrem_lt : rem.val < 4194304 := by scalar_tac
            constructor
            · rintro ⟨hoff, hlen⟩
              subst hoff hlen
              refine ⟨hoff4, hlt, ?_, ?_, ?_, ?_⟩
              · omega
              · omega
              · omega
              · omega
            · rintro ⟨hoff, _, hlen, _, _, _⟩
              constructor
              · apply UScalar.eq_of_val_eq; omega
              · apply UScalar.eq_of_val_eq; omega
          · simp only [hrem, ↓reduceIte, ok.injEq, Option.some.injEq, Prod.mk.injEq]
            have hrem_ge : 4194304 ≤ rem.val := by scalar_tac
            have h4M : (4194304#u64 : Std.U64).val = 4194304 := by scalar_tac
            constructor
            · rintro ⟨hoff, hlen⟩
              subst hoff hlen
              refine ⟨hoff4, hlt, ?_, ?_, ?_, ?_⟩
              · omega
              · omega
              · omega
              · omega
            · rintro ⟨hoff, _, hlen, _, _, _⟩
              constructor
              · apply UScalar.eq_of_val_eq; omega
              · apply UScalar.eq_of_val_eq; omega
  · intro file_len index
    unfold merkle_chunk_span
    rw [merkle_chunk_bytes_eq, bind_tc_ok]
    simp only [lift, bind_tc_ok]
    have hmul := U64.checked_mul_bv_spec index 4194304#u64
    cases hchk : U64.checked_mul index 4194304#u64 with
    | none =>
      rw [hchk] at hmul
      exact iff_of_true rfl (Or.inl (by simpa using hmul))
    | some off =>
      rw [hchk] at hmul
      dsimp only at hmul
      obtain ⟨hmax, hval, _⟩ := hmul
      have hoff4 : off.val = index.val * 4194304 := by simpa using hval
      have hnotOv : ¬(Std.U64.max < index.val * 4194304) := by simpa using hmax
      by_cases hge : off ≥ file_len
      · simp only [hge, ↓reduceIte]
        exact iff_of_true rfl (Or.inr (by scalar_tac))
      · simp only [hge, ↓reduceIte]
        have hlt : off.val < file_len.val := by scalar_tac
        have hsub_le : off.val ≤ file_len.val := by scalar_tac
        have hSubSpec := U64.sub_spec hsub_le
        cases hsub : (file_len - off : Result Std.U64) using Result.cases with
        | vis i k => rw [hsub] at hSubSpec; simp at hSubSpec
        | div => rw [hsub] at hSubSpec; simp at hSubSpec
        | ret rem =>
          have hsub' : (file_len - off : Result Std.U64) = ok rem := hsub
          rw [hsub', bind_tc_ok]
          split_ifs <;> simp only [ok.injEq, reduceCtorEq, false_iff] <;> scalar_tac

end Proofs.Units.SandboxRuntime.BundleIntegrity
