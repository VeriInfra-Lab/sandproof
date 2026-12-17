import Qedup
import Aeneas
import Proofs.Units.SandboxRuntime.TemplateRestore.Contract

namespace Proofs.Units.SandboxRuntime.TemplateRestore

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.linux.snapshot_restore
open Extracted.SandboxRuntime.linux.snapshot_restore.template_create

private theorem restore_timeout_valid_iff
    (secs : Std.U64) (nanos : Std.U32) :
    restore_timeout_valid secs nanos = ok true ↔
      (1 ≤ secs.val ∧ (secs.val < 300 ∨ (secs.val = 300 ∧ nanos = 0#u32))) := by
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
      exact ⟨by omega, Or.inr ⟨heq300, h⟩⟩
    · rintro ⟨_, hlt | ⟨_, hnanos⟩⟩
      · omega
      · exact hnanos
  · simp; omega

private theorem restore_timeout_valid_is_ok
    (secs : Std.U64) (nanos : Std.U32) :
    ∃ b : Bool, restore_timeout_valid secs nanos = ok b := by
  unfold restore_timeout_valid
  split_ifs <;> exact ⟨_, rfl⟩

@[qedup.proof of := ValidateTemplateSpecIff]
theorem validate_template_spec_iff_ok :
    ValidateTemplateSpecIff := by
  intro timeout_secs timeout_nanos track_dirty_pages is_uffd
  unfold validate_template_spec
  rcases restore_timeout_valid_is_ok timeout_secs timeout_nanos with ⟨b, hb⟩
  have hiff := restore_timeout_valid_iff timeout_secs timeout_nanos
  rw [hb]
  cases b
  · have hnf : ¬(1 ≤ timeout_secs.val ∧
        (timeout_secs.val < 300 ∨ (timeout_secs.val = 300 ∧ timeout_nanos = 0#u32))) := by
      intro h
      have := hiff.mpr h
      rw [hb] at this
      simp at this
    cases track_dirty_pages <;> cases is_uffd <;> simp [bind_tc_ok, hnf]
  · have ht : 1 ≤ timeout_secs.val ∧
        (timeout_secs.val < 300 ∨ (timeout_secs.val = 300 ∧ timeout_nanos = 0#u32)) :=
      hiff.mp hb
    cases track_dirty_pages <;> cases is_uffd <;> simp [bind_tc_ok, ht]

@[qedup.proof of := AdvanceTemplateRestoreExhaustive]
theorem advance_template_restore_exhaustive_ok :
    AdvanceTemplateRestoreExhaustive := by
  intro phase event
  cases phase <;> cases event <;> rfl

@[qedup.proof of := TemplateRestoreForbidsLoadBeforeIntent]
theorem template_restore_forbids_load_before_intent_ok :
    TemplateRestoreForbidsLoadBeforeIntent := by
  refine ⟨?_, rfl, rfl⟩
  intro phase event
  cases phase <;> cases event <;> simp [advance_template_restore]

@[qedup.proof of := TemplateRestoreForbidsActivateBeforeLoadedPersisted]
theorem template_restore_forbids_activate_before_loaded_persisted_ok :
    TemplateRestoreForbidsActivateBeforeLoadedPersisted := by
  refine ⟨?_, rfl⟩
  intro phase hne
  cases phase <;> simp [advance_template_restore] at hne ⊢

@[qedup.proof of := PermitsTemplateActivateIff]
theorem permits_template_activate_iff_ok :
    PermitsTemplateActivateIff := by
  intro phase loaded_is_paused diff_parent_ok loaded_persisted want_resume
  cases phase <;> cases loaded_is_paused <;> cases diff_parent_ok <;>
    cases loaded_persisted <;> cases want_resume <;>
    simp [permits_template_activate]

@[qedup.proof of := TemplateRestoreStrictlyMonotone]
theorem template_restore_strictly_monotone_ok :
    TemplateRestoreStrictlyMonotone := by
  refine ⟨⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩, ?_⟩
  intro phase next event h
  cases phase <;> cases event <;> simp [advance_template_restore] at h
  all_goals subst h; exact ⟨_, _, rfl, rfl, rfl, by decide⟩

end Proofs.Units.SandboxRuntime.TemplateRestore
