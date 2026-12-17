import Qedup
import Aeneas
import Extracted.SandboxRuntime.Types
import Extracted.SandboxRuntime.Funs

namespace Proofs.Units.SandboxRuntime.TemplateRestore

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.linux.snapshot_restore
open Extracted.SandboxRuntime.linux.snapshot_restore.template_create

/-- `validate_template_spec` enforces strict `[1s, 300s]` timeout bounds AND forbids
dirty-page tracking on `Uffd` memory backends (H11). -/
@[qedup.spec id := "validate_template_spec_iff", root := "sandbox_runtime::linux::snapshot_restore::template_create::validate_template_spec"]
def ValidateTemplateSpecIff : Prop :=
  ∀ (timeout_secs : Std.U64) (timeout_nanos : Std.U32)
    (track_dirty_pages is_uffd : Bool),
    validate_template_spec timeout_secs timeout_nanos track_dirty_pages is_uffd = ok true ↔
      ((1 ≤ timeout_secs.val ∧
        (timeout_secs.val < 300 ∨ (timeout_secs.val = 300 ∧ timeout_nanos = 0#u32))) ∧
       ¬(track_dirty_pages = true ∧ is_uffd = true))

/-- Exact exhaustive transition table for `advance_template_restore` across all
`(TemplateRestorePhase, TemplateRestoreEvent)` pairs: enforces strict linear progression
`Init -> IntentPersisted -> Staged -> LoadedPaused -> DiffParentVerified -> LoadedPersisted -> Activated`
with zero skipped or backward steps. -/
@[qedup.spec id := "advance_template_restore_exhaustive", root := "sandbox_runtime::linux::snapshot_restore::template_create::advance_template_restore"]
def AdvanceTemplateRestoreExhaustive : Prop :=
  ∀ (phase : TemplateRestorePhase) (event : TemplateRestoreEvent),
    advance_template_restore phase event =
      ok (match phase, event with
        | TemplateRestorePhase.Init, TemplateRestoreEvent.PersistIntent =>
            some TemplateRestorePhase.IntentPersisted
        | TemplateRestorePhase.IntentPersisted, TemplateRestoreEvent.StageAndLaunch =>
            some TemplateRestorePhase.Staged
        | TemplateRestorePhase.Staged, TemplateRestoreEvent.LoadPaused =>
            some TemplateRestorePhase.LoadedPaused
        | TemplateRestorePhase.LoadedPaused, TemplateRestoreEvent.VerifyDiffParent =>
            some TemplateRestorePhase.DiffParentVerified
        | TemplateRestorePhase.DiffParentVerified, TemplateRestoreEvent.PersistLoaded =>
            some TemplateRestorePhase.LoadedPersisted
        | TemplateRestorePhase.LoadedPersisted, TemplateRestoreEvent.Activate =>
            some TemplateRestorePhase.Activated
        | _, _ => none)

/-- Snapshot load (`LoadPaused`) cannot enter `LoadedPaused` unless the restore flow is
at `Staged` (which follows `IntentPersisted`), and is rejected from `Init` and `IntentPersisted`. -/
@[qedup.spec id := "template_restore_forbids_load_before_intent", root := "sandbox_runtime::linux::snapshot_restore::template_create::advance_template_restore"]
def TemplateRestoreForbidsLoadBeforeIntent : Prop :=
  (∀ (phase : TemplateRestorePhase) (event : TemplateRestoreEvent),
    advance_template_restore phase event = ok (some TemplateRestorePhase.LoadedPaused) ↔
      (phase = TemplateRestorePhase.Staged ∧ event = TemplateRestoreEvent.LoadPaused)) ∧
  advance_template_restore TemplateRestorePhase.Init TemplateRestoreEvent.LoadPaused = ok none ∧
  advance_template_restore TemplateRestorePhase.IntentPersisted TemplateRestoreEvent.LoadPaused =
    ok none

/-- H11 core: `Activate` is strictly rejected from `Init`, `IntentPersisted`, `Staged`,
`LoadedPaused`, `DiffParentVerified`, and `Activated`, and succeeds only from `LoadedPersisted`. -/
@[qedup.spec id := "template_restore_forbids_activate_before_loaded_persisted", root := "sandbox_runtime::linux::snapshot_restore::template_create::advance_template_restore"]
def TemplateRestoreForbidsActivateBeforeLoadedPersisted : Prop :=
  (∀ (phase : TemplateRestorePhase),
    phase ≠ TemplateRestorePhase.LoadedPersisted →
    advance_template_restore phase TemplateRestoreEvent.Activate = ok none) ∧
  advance_template_restore TemplateRestorePhase.LoadedPersisted TemplateRestoreEvent.Activate =
    ok (some TemplateRestorePhase.Activated)

/-- Exact pre-activation gate before `PATCH /vm {Resumed}`: permits activation iff
`phase = LoadedPersisted`, `loaded_is_paused = true`, `diff_parent_ok = true`,
`loaded_persisted = true`, and `want_resume = true`. -/
@[qedup.spec id := "permits_template_activate_iff", root := "sandbox_runtime::linux::snapshot_restore::template_create::permits_template_activate"]
def PermitsTemplateActivateIff : Prop :=
  ∀ (phase : TemplateRestorePhase)
    (loaded_is_paused diff_parent_ok loaded_persisted want_resume : Bool),
    permits_template_activate phase loaded_is_paused diff_parent_ok loaded_persisted want_resume =
      ok true ↔
      (phase = TemplateRestorePhase.LoadedPersisted ∧
       loaded_is_paused = true ∧
       diff_parent_ok = true ∧
       loaded_persisted = true ∧
       want_resume = true)

/-- Phase rank `0..6` is exact on every `TemplateRestorePhase` and every valid
transition strictly increases the rank by `1` within `0..6`. -/
@[qedup.spec id := "template_restore_strictly_monotone", root := "sandbox_runtime::linux::snapshot_restore::template_create::template_restore_phase_rank"]
def TemplateRestoreStrictlyMonotone : Prop :=
  (template_restore_phase_rank TemplateRestorePhase.Init = ok 0#u8 ∧
   template_restore_phase_rank TemplateRestorePhase.IntentPersisted = ok 1#u8 ∧
   template_restore_phase_rank TemplateRestorePhase.Staged = ok 2#u8 ∧
   template_restore_phase_rank TemplateRestorePhase.LoadedPaused = ok 3#u8 ∧
   template_restore_phase_rank TemplateRestorePhase.DiffParentVerified = ok 4#u8 ∧
   template_restore_phase_rank TemplateRestorePhase.LoadedPersisted = ok 5#u8 ∧
   template_restore_phase_rank TemplateRestorePhase.Activated = ok 6#u8) ∧
  (∀ (phase next : TemplateRestorePhase) (event : TemplateRestoreEvent),
    advance_template_restore phase event = ok (some next) →
    ∃ (r1 r2 : Std.U8),
      template_restore_phase_rank phase = ok r1 ∧
      template_restore_phase_rank next = ok r2 ∧
      r1.val + 1 = r2.val ∧
      r2.val ≤ 6)

end Proofs.Units.SandboxRuntime.TemplateRestore
