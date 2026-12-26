import Qedup
import Aeneas
import Proofs.Units.SandboxRuntime.RetirementPlan.Contract

namespace Proofs.Units.SandboxRuntime.RetirementPlan

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.linux.retirement

@[qedup.proof of := ClaimDirIdentityMatchesIff]
theorem claim_dir_identity_matches_iff_ok : ClaimDirIdentityMatchesIff := by
  intro expected_present expected observed_is_dir observed
  unfold claim_dir_identity_matches file_identity_matches
  cases expected_present <;> cases observed_is_dir <;>
    by_cases hd : expected.device = observed.device <;>
    by_cases hi : expected.inode = observed.inode <;>
    by_cases ho : expected.owner = observed.owner <;>
    by_cases hm : expected.mode = observed.mode <;>
    simp [hd, hi, ho, hm]

@[qedup.proof of := RetiredFileBirthMatchesIff]
theorem retired_file_birth_matches_iff_ok : RetiredFileBirthMatchesIff := by
  intro expected observed observed_is_file observed_nlink digest_matches
  unfold retired_file_birth_matches retired_file_capture_valid
  simp only [lift, bind_tc_ok]
  cases observed_is_file
  · simp
  · by_cases hn : observed_nlink = 1#u64
    · simp only [hn, ↓reduceIte, true_and]
      by_cases hp : (observed.mode &&& 63#u32) = 0#u32
      · simp only [hp, true_and]
        by_cases hd : expected.device = observed.device
        · simp only [hd, ↓reduceIte, true_and]
          by_cases hi : expected.inode = observed.inode
          · simp only [hi, ↓reduceIte, true_and]
            by_cases ho : expected.owner = observed.owner
            · simp only [ho, ↓reduceIte, true_and]
              by_cases hm : expected.mode = observed.mode
              · simp only [hm, ↓reduceIte, true_and]
                by_cases hs : expected.size = observed.size
                · simp only [hs, ↓reduceIte, true_and]
                  by_cases hc : expected.change_seconds = observed.change_seconds
                  · simp only [hc, ↓reduceIte, true_and]
                    by_cases hcn : expected.change_nanoseconds = observed.change_nanoseconds
                    · simp only [hcn, ↓reduceIte, true_and]
                      cases digest_matches <;> simp
                    · simp [hcn]
                  · simp [hc]
                · simp [hs]
              · simp [hm]
            · simp [ho]
          · simp [hi]
        · simp [hd]
      · simp [hp]
    · simp [hn]

@[qedup.proof of := RetiredFileEntryValidIff]
theorem retired_file_entry_valid_iff_ok : RetiredFileEntryValidIff := by
  intro is_console owner has_digest
  unfold retired_file_entry_valid
  by_cases ho : owner = 0#u32 <;>
    cases is_console <;>
    cases has_digest <;>
    simp [ho]

@[qedup.proof of := PermitsUnlaunchedNamespaceAbsenceIff]
theorem permits_unlaunched_namespace_absence_iff_ok :
    PermitsUnlaunchedNamespaceAbsenceIff := by
  intro has_process has_namespace has_aborted has_net_intent has_launch_marker
  unfold permits_unlaunched_namespace_absence_facts
  cases has_process <;> cases has_namespace <;> cases has_aborted <;>
    cases has_net_intent <;> cases has_launch_marker <;> simp

@[qedup.proof of := ValidateRetirementManifestIff]
theorem validate_retirement_manifest_iff_ok : ValidateRetirementManifestIff := by
  intro facts
  unfold validate_retirement_manifest_facts
  rcases facts with ⟨ver, rid, cfg, hs, ak, av, hc, co, fe, hr, ha, hn, hni, hui,
    sreg, srem, hlm, hp, prid, ppid, pst, pbid, hns, nsino, una, ui,
    hpnet, hnouf, hupf, hsb, sbnz⟩
  dsimp only
  have hsb_ok :
      ∃ b : Bool,
        save_backing_manifest_evidence_valid hsb sbnz hp sreg srem = ok b ∧
          (b = true ↔ (hsb = true → sbnz = true ∧ hp = true ∧ sreg = true ∧ srem = true)) := by
    unfold save_backing_manifest_evidence_valid
    cases hsb <;> cases sbnz <;> cases hp <;> cases sreg <;> cases srem <;> simp
  obtain ⟨b_sb, hb_sb, hb_sb_iff⟩ := hsb_ok
  have huna_ok :
      ∃ b : Bool,
        permits_unlaunched_namespace_absence_facts hp hns ha hni hlm = ok b ∧
          (b = true ↔ (hp = false ∧ hns = false ∧ ha = true ∧ hni = true ∧ hlm = false)) := by
    unfold permits_unlaunched_namespace_absence_facts
    cases hp <;> cases hns <;> cases ha <;> cases hni <;> cases hlm <;> simp
  obtain ⟨b_una, hb_una, hb_una_iff⟩ := huna_ok
  have hpid_ok :
      ∃ b : Bool,
        linux.helper_gate.valid_process_identity_fields ppid pst pbid = ok b ∧
          (b = true ↔
            ppid.val ≠ 0 ∧ ppid.val ≤ 2147483647 ∧ pst.val ≠ 0 ∧ pbid = true) := by
    unfold linux.helper_gate.valid_process_identity_fields
    have hi : IScalar.hcast .U32 core.num.I32.MAX = 2147483647#u32 := by decide
    simp only [hi, lift, bind_tc_ok]
    by_cases hpid0 : ppid = 0#u32
    · simp [hpid0]
    · by_cases hpidMax : ppid ≤ 2147483647#u32
      · by_cases hpst : pst = 0#u64
        · simp [hpid0, hpidMax, hpst]
        · cases pbid
          · simp [hpid0, hpidMax, hpst]
          · simp [hpid0, hpidMax, hpst]
            exact ⟨by scalar_tac, by scalar_tac, by scalar_tac⟩
      · simp [hpid0, hpidMax]
        intro _ hle
        have : ppid ≤ 2147483647#u32 := by scalar_tac
        exact absurd this hpidMax
  obtain ⟨b_pid, hb_pid, hb_pid_iff⟩ := hpid_ok
  by_cases hv : ver = 1#u32
  · cases rid; · simp [hv]
    cases cfg; · simp [hv]
    cases hs; · simp [hv]
    cases ak; · simp [hv]
    cases av; · simp [hv]
    simp only [hv, bne_iff_ne, ne_eq, not_true_eq_false, ↓reduceIte, true_and]
    cases hc
    · -- hc = false
      simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and, true_implies]
      cases hr <;> cases hp
      · -- hr = false, hp = false
        rw [hb_sb, bind_tc_ok]
        clear hb_sb hb_pid hb_pid_iff
        cases b_sb
        · simp at hb_sb_iff; simp [hb_sb_iff]
        · have hsb_f : hsb = false := by
            have h := hb_sb_iff.mp rfl
            cases hsb; rfl; simp at h
          clear hb_sb_iff
          simp only [hsb_f, Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
          cases hn <;> cases hns
          · simp only [↓reduceIte, Bool.false_eq_true, false_implies, true_and]
            cases una
            · clear hb_una hb_una_iff
              simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
              cases hpnet
              · cases hnouf <;> cases hni <;> cases ui <;> cases hui <;> cases fe <;> simp
              · cases hni <;> cases ui <;> cases hui <;> cases fe <;> cases hupf <;> simp
            · rw [hb_una, bind_tc_ok]
              clear hb_una
              cases b_una
              · cases hni <;> cases ha <;> cases hlm <;> simp_all
              · have hu := hb_una_iff.mp rfl
                clear hb_una_iff
                rcases hu with ⟨_, _, rfl, rfl, rfl⟩
                cases hpnet
                · cases ui <;> cases hui <;> simp <;> cases hnouf <;> cases fe <;> simp
                · cases ui <;> cases hui <;> simp <;> cases hupf <;> cases fe <;> simp
          · simp
          · simp
          · simp only [↓reduceIte, true_implies, true_and]
            cases una
            · clear hb_una hb_una_iff
              simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
              by_cases hns0 : nsino = 0#u64
              · cases hni <;> simp [hns0]
              · simp only [hns0, ↓reduceIte, true_and, and_true]
                cases hpnet
                · cases ui <;> cases hui <;> simp <;>
                    cases hnouf <;> cases hni <;> cases fe <;> simp
                · cases ui <;> cases hui <;> simp <;>
                    cases hupf <;> cases hni <;> cases fe <;> simp
            · rw [hb_una, bind_tc_ok]
              clear hb_una
              cases b_una
              · simp
              · have hu := hb_una_iff.mp rfl
                simp at hu
      · simp
      · simp
      · -- hr = true, hp = true
        rw [hb_sb, bind_tc_ok]
        clear hb_sb hb_pid hb_pid_iff
        cases b_sb
        · simp at hb_sb_iff; simp [hb_sb_iff]
        · have hsb_t := hb_sb_iff.mp rfl
          clear hb_sb_iff
          simp only [true_and] at hsb_t
          simp only [↓reduceIte, true_and]
          cases hn <;> cases hns
          · simp only [↓reduceIte, Bool.false_eq_true, false_implies, true_and]
            cases una
            · clear hb_una hb_una_iff
              simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
              cases hpnet
              · cases ui <;> cases hui <;> simp <;>
                  cases hnouf <;> cases hni <;> cases fe <;> simp
              · cases ui <;> cases hui <;> simp <;>
                  cases hupf <;> cases hni <;> cases fe <;> simp
            · rw [hb_una, bind_tc_ok]
              clear hb_una
              cases b_una
              · simp
              · have hu := hb_una_iff.mp rfl
                simp at hu
          · simp
          · simp
          · simp only [↓reduceIte, true_implies, true_and]
            cases una
            · clear hb_una hb_una_iff
              simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
              by_cases hns0 : nsino = 0#u64
              · cases hni <;> simp [hns0]
              · simp only [hns0, ↓reduceIte, true_and, and_true]
                cases hpnet
                · cases ui <;> cases hui <;> simp <;>
                    cases hnouf <;> cases hni <;> cases fe <;> simp
                · cases ui <;> cases hui <;> simp <;>
                    cases hupf <;> cases hni <;> cases fe <;> simp
            · rw [hb_una, bind_tc_ok]
              clear hb_una
              cases b_una
              · simp
              · have hu := hb_una_iff.mp rfl
                simp at hu
    · -- hc = true
      simp only [↓reduceIte, true_implies]
      by_cases hco : co = 0#u32
      · simp only [hco, not_true_eq_false, ↓reduceIte, true_and]
        cases hr <;> cases hp
        · -- hr = false, hp = false
          rw [hb_sb, bind_tc_ok]
          clear hb_sb hb_pid hb_pid_iff
          cases b_sb
          · simp at hb_sb_iff; simp [hb_sb_iff]
          · have hsb_f : hsb = false := by
              have h := hb_sb_iff.mp rfl
              cases hsb; rfl; simp at h
            clear hb_sb_iff
            simp only [hsb_f, Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
            cases hn <;> cases hns
            · simp only [↓reduceIte, Bool.false_eq_true, false_implies, true_and]
              cases una
              · clear hb_una hb_una_iff
                simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
                cases hpnet
                · cases ui <;> cases hui <;> simp <;>
                    cases hnouf <;> cases hni <;> cases ha <;> simp
                · cases ui <;> cases hui <;> simp <;>
                    cases hupf <;> cases hni <;> cases ha <;> simp
              · rw [hb_una, bind_tc_ok]
                clear hb_una
                cases b_una
                · cases hni <;> cases ha <;> cases hlm <;> simp_all
                · have hu := hb_una_iff.mp rfl
                  clear hb_una_iff
                  rcases hu with ⟨_, _, rfl, rfl, rfl⟩
                  cases hpnet
                  · cases ui <;> cases hui <;> simp <;> cases hnouf <;> simp
                  · cases ui <;> cases hui <;> simp <;> cases hupf <;> simp
            · simp
            · simp
            · simp only [↓reduceIte, true_implies, true_and]
              cases una
              · clear hb_una hb_una_iff
                simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
                by_cases hns0 : nsino = 0#u64
                · cases hni <;> simp [hns0]
                · simp only [hns0, ↓reduceIte, true_and, and_true]
                  cases hpnet
                  · cases ui <;> cases hui <;> simp <;>
                      cases hnouf <;> cases hni <;> cases ha <;> simp
                  · cases ui <;> cases hui <;> simp <;>
                      cases hupf <;> cases hni <;> cases ha <;> simp
              · rw [hb_una, bind_tc_ok]
                clear hb_una
                cases b_una
                · simp
                · have hu := hb_una_iff.mp rfl
                  simp at hu
        · simp
        · simp
        · -- hr = true, hp = true
          rw [hb_sb, bind_tc_ok]
          clear hb_sb
          cases b_sb
          · simp at hb_sb_iff; cases sbnz <;> cases sreg <;> cases srem <;> simp_all
          · have hsb_t := hb_sb_iff.mp rfl
            clear hb_sb_iff
            simp only [true_and] at hsb_t
            simp only [↓reduceIte, true_and]
            cases hn <;> cases hns
            · simp only [↓reduceIte, Bool.false_eq_true, false_implies, true_and]
              cases una
              · clear hb_una hb_una_iff
                simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
                cases hpnet
                · cases ui <;> cases hui <;> simp [hsb_t] <;>
                    cases hnouf <;> (try simp [hsb_t]) <;>
                    cases hupf <;> (try simp [hsb_t]) <;>
                    cases hni <;> cases prid <;> (try simp [hsb_t]) <;>
                    rw [hb_pid, bind_tc_ok] <;> cases b_pid <;> simp_all
                · cases ui <;> cases hui <;> simp [hsb_t] <;>
                    cases hupf <;> (try simp [hsb_t]) <;>
                    cases hni <;> cases prid <;> (try simp [hsb_t]) <;>
                    rw [hb_pid, bind_tc_ok] <;> cases b_pid <;> simp_all
              · rw [hb_una, bind_tc_ok]
                clear hb_una
                cases b_una
                · simp
                · have hu := hb_una_iff.mp rfl
                  simp at hu
            · simp
            · simp
            · simp only [↓reduceIte, true_implies, true_and]
              cases una
              · clear hb_una hb_una_iff
                simp only [Bool.false_eq_true, ↓reduceIte, false_implies, true_and]
                by_cases hns0 : nsino = 0#u64
                · cases hni <;> simp [hns0]
                · simp only [hns0, ↓reduceIte, true_and, and_true]
                  cases hpnet
                  · cases ui <;> cases hui <;> simp [hsb_t] <;>
                      cases hnouf <;> (try simp [hsb_t]) <;>
                      cases hupf <;> (try simp [hsb_t]) <;>
                      cases hni <;> cases prid <;> (try simp [hsb_t]) <;>
                      rw [hb_pid, bind_tc_ok] <;> cases b_pid <;> simp_all
                  · cases ui <;> cases hui <;> simp [hsb_t] <;>
                      cases hupf <;> (try simp [hsb_t]) <;>
                      cases hni <;> cases prid <;> (try simp [hsb_t]) <;>
                      rw [hb_pid, bind_tc_ok] <;> cases b_pid <;> simp_all
              · rw [hb_una, bind_tc_ok]
                clear hb_una
                cases b_una
                · simp
                · have hu := hb_una_iff.mp rfl
                  simp at hu
      · simp [hco]
  · simp [hv]

@[qedup.proof of := RetirementPathsAbsentIff]
theorem retirement_paths_absent_iff_ok : RetirementPathsAbsentIff := by
  intro process_live jail_absent netns_present cgroup_present uplink_absent
  unfold retirement_paths_absent
  cases process_live <;> cases jail_absent <;> cases netns_present <;>
    cases cgroup_present <;> cases uplink_absent <;> simp

@[qedup.proof of := NamespaceHolderMatchesIff]
theorem namespace_holder_matches_iff_ok : NamespaceHolderMatchesIff := by
  intro exp_dev exp_ino obs_dev obs_ino
  unfold namespace_holder_matches
  by_cases hd : exp_dev = obs_dev <;> by_cases hi : exp_ino = obs_ino <;> simp [hd, hi]

@[qedup.proof of := RetirementPhysicalClearIff]
theorem retirement_physical_clear_iff_ok : RetirementPhysicalClearIff := by
  intro paths_ok uid_unheld has_namespace namespace_unheld
  unfold retirement_physical_clear
  cases paths_ok <;> cases uid_unheld <;> cases has_namespace <;>
    cases namespace_unheld <;> simp

@[qedup.proof of := RetirementObservationOkIff]
theorem retirement_observation_ok_iff_ok : RetirementObservationOkIff := by
  intro manifest_valid physical_clear claim_present conntrack_absent
  unfold retirement_observation_ok retired_claim_and_flows_clear
  cases manifest_valid <;> cases physical_clear <;>
    cases claim_present <;> cases conntrack_absent <;> simp

@[qedup.proof of := PermitsReleasedSaveBackingIff]
theorem permits_released_save_backing_iff_ok : PermitsReleasedSaveBackingIff := by
  intro has_valid_source has_save_backing
  unfold permits_released_save_backing
  cases has_valid_source <;> cases has_save_backing <;> simp

@[qedup.proof of := CheckedRecordReadLimitBounds]
theorem checked_record_read_limit_bounds_ok : CheckedRecordReadLimitBounds := by
  constructor
  · intro max_bytes limit
    unfold checked_record_read_limit
    have hspec := U64.checked_add_bv_spec max_bytes 1#u64
    have h1 : (1#u64 : Std.U64).val = 1 := rfl
    cases hchk : U64.checked_add max_bytes 1#u64 with
    | none =>
      rw [hchk] at hspec
      simp only [ok.injEq, reduceCtorEq, false_iff]
      intro ⟨hmax, _⟩
      omega
    | some v =>
      rw [hchk] at hspec
      simp only [ok.injEq, Option.some.injEq]
      dsimp only at hspec
      obtain ⟨hmax, hval, _⟩ := hspec
      rw [h1] at hmax hval
      constructor
      · intro hEq; subst hEq; exact ⟨hmax, hval⟩
      · intro ⟨_, hl⟩; apply UScalar.eq_of_val_eq; omega
  · intro max_bytes
    unfold checked_record_read_limit
    have hspec := U64.checked_add_bv_spec max_bytes 1#u64
    have h1 : (1#u64 : Std.U64).val = 1 := rfl
    cases hchk : U64.checked_add max_bytes 1#u64 with
    | none =>
      rw [hchk] at hspec
      simp only [ok.injEq, true_iff]
      omega
    | some v =>
      rw [hchk] at hspec
      simp only [ok.injEq, reduceCtorEq, false_iff]
      dsimp only at hspec
      obtain ⟨hmax, _, _⟩ := hspec
      rw [h1] at hmax
      omega

private theorem roundtrip_u64_of_usize_iff (len : Std.Usize) :
    UScalar.cast .Usize (UScalar.cast .U64 len) = len ↔ len.val ≤ Std.U64.max := by
  constructor
  · intro hround
    have h1 : (UScalar.cast .U64 len).val ≤ len.val := by
      rw [UScalar.cast_val_eq]
      exact Nat.mod_le _ _
    have h2 : len.val ≤ (UScalar.cast .U64 len).val := by
      have hlen : len.val = (UScalar.cast .Usize (UScalar.cast .U64 len)).val := by
        rw [hround]
      rw [hlen, UScalar.cast_val_eq]
      exact Nat.mod_le _ _
    have hmax : (UScalar.cast .U64 len).val ≤ Std.U64.max := by
      have hb := (UScalar.cast .U64 len).hBounds
      scalar_tac
    omega
  · intro hle
    apply UScalar.eq_of_val_eq
    have hcast64 : (UScalar.cast .U64 len).val = len.val := by
      rw [UScalar.cast_val_eq]
      exact Nat.mod_eq_of_lt (by scalar_tac)
    rw [UScalar.cast_val_eq, hcast64]
    have hb := len.hBounds
    exact Nat.mod_eq_of_lt (by scalar_tac)

@[qedup.proof of := CheckedU64FromUsizeBounds]
theorem checked_u64_from_usize_bounds_ok : CheckedU64FromUsizeBounds := by
  constructor
  · intro len out
    unfold checked_u64_from_usize
    simp only [lift, bind_tc_ok]
    by_cases hround : UScalar.cast .Usize (UScalar.cast .U64 len) = len
    · have hle := (roundtrip_u64_of_usize_iff len).mp hround
      have hcast64 : (UScalar.cast .U64 len).val = len.val := by
        rw [UScalar.cast_val_eq]
        exact Nat.mod_eq_of_lt (by scalar_tac)
      simp only [hround, ↓reduceIte, ok.injEq, Option.some.injEq]
      constructor
      · intro hEq; subst hEq; exact ⟨hcast64, hle⟩
      · intro ⟨hout, _⟩; apply UScalar.eq_of_val_eq; omega
    · have hgt : ¬(len.val ≤ Std.U64.max) := fun hle =>
        hround ((roundtrip_u64_of_usize_iff len).mpr hle)
      simp [hround, hgt]
  · intro len
    unfold checked_u64_from_usize
    simp only [lift, bind_tc_ok]
    by_cases hround : UScalar.cast .Usize (UScalar.cast .U64 len) = len
    · have hle := (roundtrip_u64_of_usize_iff len).mp hround
      simp only [hround, ↓reduceIte, ok.injEq, reduceCtorEq, false_iff]
      omega
    · have hgt : Std.U64.max < len.val := by
        by_contra hle
        exact hround ((roundtrip_u64_of_usize_iff len).mpr (Nat.le_of_not_lt hle))
      simp [hround, hgt]

@[qedup.proof of := BaseTemplateNeverRetired]
theorem base_template_never_retired_ok : BaseTemplateNeverRetired := by
  intro is_base_template_artifact closure_retirement_ok
  cases is_base_template_artifact <;> cases closure_retirement_ok <;>
    simp [Extracted.SandboxRuntime.snapshot_store.material_retirement.allow_artifact_retirement]

end Proofs.Units.SandboxRuntime.RetirementPlan
