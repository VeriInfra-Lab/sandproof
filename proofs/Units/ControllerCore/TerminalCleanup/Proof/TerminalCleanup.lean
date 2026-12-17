import Qedup
import Aeneas
import Proofs.Units.ControllerCore.TerminalCleanup.Contract

namespace Proofs.Units.ControllerCore.TerminalCleanup

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.ids
open Extracted.SandboxControllerCore.model
open Extracted.SandboxControllerCore.maintenance.retirement

private theorem phase_eq_destroyed_true :
    Phase.Insts.CoreCmpPartialEqPhase.eq Phase.Destroyed Phase.Destroyed = ok true := by
  simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant]

private theorem phase_eq_destroyed_false {p : Phase} (h : p ≠ Phase.Destroyed) :
    Phase.Insts.CoreCmpPartialEqPhase.eq p Phase.Destroyed = ok false := by
  cases p <;> simp [Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant] at *

private theorem authority_eq_closed_true :
    Authority.Insts.CoreCmpPartialEqAuthority.eq Authority.Closed Authority.Closed = ok true := by
  simp [Authority.Insts.CoreCmpPartialEqAuthority.eq, Authority.read_discriminant]

private theorem authority_eq_closed_false {a : Authority} (h : a ≠ Authority.Closed) :
    Authority.Insts.CoreCmpPartialEqAuthority.eq a Authority.Closed = ok false := by
  cases a <;> simp [Authority.Insts.CoreCmpPartialEqAuthority.eq, Authority.read_discriminant] at *

private theorem quiescence_eq_confirmed_true :
    QuiescenceStatus.Insts.CoreCmpPartialEqQuiescenceStatus.eq
      QuiescenceStatus.Confirmed QuiescenceStatus.Confirmed = ok true := by
  simp [QuiescenceStatus.Insts.CoreCmpPartialEqQuiescenceStatus.eq,
    QuiescenceStatus.read_discriminant]

private theorem quiescence_eq_confirmed_false {q : QuiescenceStatus}
    (h : q ≠ QuiescenceStatus.Confirmed) :
    QuiescenceStatus.Insts.CoreCmpPartialEqQuiescenceStatus.eq q QuiescenceStatus.Confirmed =
      ok false := by
  cases q <;>
    simp [QuiescenceStatus.Insts.CoreCmpPartialEqQuiescenceStatus.eq,
      QuiescenceStatus.read_discriminant] at *

private theorem worker_fence_eq_true (a : WorkerFence) :
    WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq a a = ok true := by
  cases a with
  | mk e t =>
    cases t <;> simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq]

private theorem worker_fence_eq_false {a b : WorkerFence} (h : a ≠ b) :
    WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq a b = ok false := by
  cases a with
  | mk e1 t1 =>
    cases b with
    | mk e2 t2 =>
      cases t1 <;> cases t2
      · by_cases he : e1 = e2
        · subst he; exact absurd rfl h
        · simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq, he]
      · simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq]
      · simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq]
      · by_cases he : e1 = e2
        · subst he; exact absurd rfl h
        · simp [WorkerFence.Insts.CoreCmpPartialEqWorkerFence.eq, he]

private theorem option_worker_fence_eq_true (a : Option WorkerFence) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      model.WorkerFence.Insts.CoreCmpPartialEqWorkerFence a a = ok true := by
  cases a with
  | none => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
  | some w => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq, worker_fence_eq_true]

private theorem option_worker_fence_eq_false {a b : Option WorkerFence} (h : a ≠ b) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      model.WorkerFence.Insts.CoreCmpPartialEqWorkerFence a b = ok false := by
  cases a with
  | none =>
    cases b with
    | none => exact absurd rfl h
    | some wb => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
  | some wa =>
    cases b with
    | none => simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq]
    | some wb =>
      have hne : wa ≠ wb := fun heq => h (congrArg some heq)
      simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq, worker_fence_eq_false hne]

private theorem failure_kind_eq_iff (a b : FailureKind) :
    (FailureKind.Insts.CoreCmpPartialEqFailureKind.eq a b = ok true ↔ a = b) := by
  cases a <;> cases b <;>
    simp [FailureKind.Insts.CoreCmpPartialEqFailureKind.eq, FailureKind.read_discriminant]

private theorem check_terminal_record_cleanup_ok_of_valid (rec : SandboxRecord)
    (hp : rec.phase = Phase.Destroyed)
    (ht : rec.terminal = true)
    (hd : rec.desired = Authority.Closed)
    (he : rec.effective = Authority.Closed)
    (hvm : rec.current_vm = none)
    (hnet : rec.net_slot = none) :
    check_terminal_record_cleanup true (some rec) =
      ok (core.result.Result.Ok PUnit.unit) := by
  unfold check_terminal_record_cleanup
  simp [hp, ht, hd, he, hvm, hnet,
    core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    phase_eq_destroyed_true, authority_eq_closed_true,
    core.option.Option.is_some, bind_tc_ok]

private theorem check_terminal_record_cleanup_err_of_invalid (rec : SandboxRecord)
    (hInvalid :
      rec.phase ≠ Phase.Destroyed ∨
      rec.terminal = false ∨
      rec.desired ≠ Authority.Closed ∨
      rec.effective ≠ Authority.Closed ∨
      rec.current_vm.isSome = true ∨
      rec.net_slot.isSome = true) :
    check_terminal_record_cleanup true (some rec) =
      ok (core.result.Result.Err RetirementReject.NotTerminal) := by
  unfold check_terminal_record_cleanup
  simp only [↓reduceIte, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    core.option.Option.is_some]
  by_cases hp : rec.phase = Phase.Destroyed
  · simp only [hp, phase_eq_destroyed_true, bind_tc_ok]
    cases ht : rec.terminal
    · simp
    · simp only [↓reduceIte]
      by_cases hd : rec.desired = Authority.Closed
      · simp only [hd, authority_eq_closed_true, bind_tc_ok]
        by_cases he : rec.effective = Authority.Closed
        · simp only [he, authority_eq_closed_true, bind_tc_ok]
          cases hvm : rec.current_vm
          · simp only [Option.isSome_none, Bool.false_eq_true, ↓reduceIte]
            cases hnet : rec.net_slot
            · exfalso
              rcases hInvalid with h | h | h | h | h | h
              · exact h hp
              · simp [ht] at h
              · exact h hd
              · exact h he
              · simp [hvm] at h
              · simp [hnet] at h
            · simp
          · simp
        · simp [authority_eq_closed_false he, bind_tc_ok]
      · simp [authority_eq_closed_false hd, bind_tc_ok]
  · simp [phase_eq_destroyed_false hp, bind_tc_ok]

@[qedup.proof of := CheckTerminalRecordCleanupRejectsDownOrMissing]
theorem check_terminal_record_cleanup_rejects_down_or_missing_ok :
    CheckTerminalRecordCleanupRejectsDownOrMissing := by
  constructor
  · intro rec
    simp [check_terminal_record_cleanup]
  · simp [check_terminal_record_cleanup]

@[qedup.proof of := CheckTerminalRecordCleanupRejectsNonTerminal]
theorem check_terminal_record_cleanup_rejects_non_terminal_ok :
    CheckTerminalRecordCleanupRejectsNonTerminal :=
  check_terminal_record_cleanup_err_of_invalid

@[qedup.proof of := CheckTerminalRecordCleanupIff]
theorem check_terminal_record_cleanup_iff_ok :
    CheckTerminalRecordCleanupIff := by
  intro rec
  constructor
  · intro hOk
    by_cases hp : rec.phase = Phase.Destroyed
    · cases ht : rec.terminal
      · rw [check_terminal_record_cleanup_err_of_invalid rec (Or.inr (Or.inl ht))] at hOk
        simp at hOk
      · by_cases hd : rec.desired = Authority.Closed
        · by_cases he : rec.effective = Authority.Closed
          · cases hvm : rec.current_vm
            · cases hnet : rec.net_slot
              · exact ⟨hp, rfl, hd, he, rfl, rfl⟩
              · rw [check_terminal_record_cleanup_err_of_invalid rec
                  (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (by simp [hnet]))))))] at hOk
                simp at hOk
            · rw [check_terminal_record_cleanup_err_of_invalid rec
                (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl (by simp [hvm]))))))] at hOk
              simp at hOk
          · rw [check_terminal_record_cleanup_err_of_invalid rec (Or.inr (Or.inr (Or.inr (Or.inl he))))] at hOk
            simp at hOk
        · rw [check_terminal_record_cleanup_err_of_invalid rec (Or.inr (Or.inr (Or.inl hd)))] at hOk
          simp at hOk
    · rw [check_terminal_record_cleanup_err_of_invalid rec (Or.inl hp)] at hOk
      simp at hOk
  · rintro ⟨hp, ht, hd, he, hvm, hnet⟩
    exact check_terminal_record_cleanup_ok_of_valid rec hp ht hd he hvm hnet

@[qedup.proof of := CheckTerminalFenceClosedRejectsUnclosed]
theorem check_terminal_fence_closed_rejects_unclosed_ok :
    CheckTerminalFenceClosedRejectsUnclosed := by
  intro released obs epoch inst hNotRel hBad
  unfold check_terminal_fence_closed
  subst hNotRel
  simp only [Bool.false_eq_true, ↓reduceIte,
    core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default]
  rcases hBad with hObs | hInst
  · simp [option_worker_fence_eq_false hObs, bind_tc_ok]
  · subst hInst
    by_cases hEq : obs = some { epoch := epoch, terminal := true }
    · subst hEq
      simp [option_worker_fence_eq_true, bind_tc_ok]
    · simp [option_worker_fence_eq_false hEq, bind_tc_ok]

@[qedup.proof of := CheckTerminalFenceClosedIff]
theorem check_terminal_fence_closed_iff_ok :
    CheckTerminalFenceClosedIff := by
  intro released obs epoch inst
  unfold check_terminal_fence_closed
  cases released
  · simp only [Bool.false_eq_true, ↓reduceIte,
      core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default]
    by_cases hEq : obs = some { epoch := epoch, terminal := true }
    · subst hEq
      cases inst <;> simp [option_worker_fence_eq_true, bind_tc_ok]
    · simp [option_worker_fence_eq_false hEq, hEq, bind_tc_ok]
  · simp

private theorem check_quiescence_certificate_ok_of_valid
    (cert : QuiescenceCertificate) (sb : SandboxId) (owner : TenantId)
    (epoch : Std.U64) (op : OperationId) (ws : FsId)
    (h1 : cert.sandbox = sb)
    (h2 : cert.owner = owner)
    (h3 : cert.epoch = epoch)
    (h4 : cert.operation = op)
    (h5 : cert.workspace = ws)
    (h6 : cert.worker_drained = QuiescenceStatus.Confirmed)
    (h7 : cert.data_connections_drained = QuiescenceStatus.Confirmed)
    (h8 : cert.host_resources_reclaimed = QuiescenceStatus.Confirmed)
    (h9 : cert.external_pins_released = QuiescenceStatus.Confirmed) :
    check_quiescence_certificate cert sb owner epoch op ws =
      ok (core.result.Result.Ok PUnit.unit) := by
  unfold check_quiescence_certificate
  simp [h1, h2, h3, h4, h5, h6, h7, h8, h9,
    core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
    ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
    ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
    ids.FsId.Insts.CoreCmpPartialEqFsId.eq,
    quiescence_eq_confirmed_true, bind_tc_ok]

private theorem check_quiescence_certificate_err_of_invalid
    (cert : QuiescenceCertificate) (sb : SandboxId) (owner : TenantId)
    (epoch : Std.U64) (op : OperationId) (ws : FsId)
    (hBad :
      cert.sandbox ≠ sb ∨
      cert.owner ≠ owner ∨
      cert.epoch ≠ epoch ∨
      cert.operation ≠ op ∨
      cert.workspace ≠ ws ∨
      cert.worker_drained ≠ QuiescenceStatus.Confirmed ∨
      cert.data_connections_drained ≠ QuiescenceStatus.Confirmed ∨
      cert.host_resources_reclaimed ≠ QuiescenceStatus.Confirmed ∨
      cert.external_pins_released ≠ QuiescenceStatus.Confirmed) :
    check_quiescence_certificate cert sb owner epoch op ws =
      ok (core.result.Result.Err RetirementReject.CertificateMismatch) := by
  unfold check_quiescence_certificate
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
    ids.TenantId.Insts.CoreCmpPartialEqTenantId.eq,
    ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
    ids.FsId.Insts.CoreCmpPartialEqFsId.eq, bind_tc_ok]
  by_cases h1 : cert.sandbox = sb
  · simp only [h1, decide_true]
    by_cases h2 : cert.owner = owner
    · simp only [h2, decide_true]
      by_cases h3 : cert.epoch = epoch
      · simp only [h3, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte]
        by_cases h4 : cert.operation = op
        · simp only [h4, decide_true]
          by_cases h5 : cert.workspace = ws
          · simp only [h5, decide_true]
            by_cases h6 : cert.worker_drained = QuiescenceStatus.Confirmed
            · simp only [h6, quiescence_eq_confirmed_true]
              by_cases h7 : cert.data_connections_drained = QuiescenceStatus.Confirmed
              · simp only [h7, quiescence_eq_confirmed_true]
                by_cases h8 : cert.host_resources_reclaimed = QuiescenceStatus.Confirmed
                · simp only [h8, quiescence_eq_confirmed_true]
                  by_cases h9 : cert.external_pins_released = QuiescenceStatus.Confirmed
                  · exfalso
                    rcases hBad with h | h | h | h | h | h | h | h | h
                    · exact h h1
                    · exact h h2
                    · exact h h3
                    · exact h h4
                    · exact h h5
                    · exact h h6
                    · exact h h7
                    · exact h h8
                    · exact h h9
                  · simp [quiescence_eq_confirmed_false h9]
                · simp [quiescence_eq_confirmed_false h8]
              · simp [quiescence_eq_confirmed_false h7]
            · simp [quiescence_eq_confirmed_false h6]
          · simp [h5]
        · simp [h4]
      · simp [h3]
    · simp [h2]
  · simp [h1]

@[qedup.proof of := CheckQuiescenceCertificateRejectsMismatchOrUnconfirmed]
theorem check_quiescence_certificate_rejects_mismatch_or_unconfirmed_ok :
    CheckQuiescenceCertificateRejectsMismatchOrUnconfirmed :=
  check_quiescence_certificate_err_of_invalid

@[qedup.proof of := CheckQuiescenceCertificateIff]
theorem check_quiescence_certificate_iff_ok :
    CheckQuiescenceCertificateIff := by
  intro cert sb owner epoch op ws
  constructor
  · intro hOk
    by_cases h1 : cert.sandbox = sb
    · by_cases h2 : cert.owner = owner
      · by_cases h3 : cert.epoch = epoch
        · by_cases h4 : cert.operation = op
          · by_cases h5 : cert.workspace = ws
            · by_cases h6 : cert.worker_drained = QuiescenceStatus.Confirmed
              · by_cases h7 : cert.data_connections_drained = QuiescenceStatus.Confirmed
                · by_cases h8 : cert.host_resources_reclaimed = QuiescenceStatus.Confirmed
                  · by_cases h9 : cert.external_pins_released = QuiescenceStatus.Confirmed
                    · exact ⟨h1, h2, h3, h4, h5, h6, h7, h8, h9⟩
                    · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
                        (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr h9))))))))] at hOk
                      simp at hOk
                  · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
                      (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h8))))))))] at hOk
                    simp at hOk
                · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
                    (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h7)))))))] at hOk
                  simp at hOk
              · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
                  (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h6))))))] at hOk
                simp at hOk
            · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
                (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h5)))))] at hOk
              simp at hOk
          · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
              (Or.inr (Or.inr (Or.inr (Or.inl h4))))] at hOk
            simp at hOk
        · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
            (Or.inr (Or.inr (Or.inl h3)))] at hOk
          simp at hOk
      · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws
          (Or.inr (Or.inl h2))] at hOk
        simp at hOk
    · rw [check_quiescence_certificate_err_of_invalid cert sb owner epoch op ws (Or.inl h1)] at hOk
      simp at hOk
  · rintro ⟨h1, h2, h3, h4, h5, h6, h7, h8, h9⟩
    exact check_quiescence_certificate_ok_of_valid cert sb owner epoch op ws h1 h2 h3 h4 h5 h6 h7 h8 h9

@[qedup.proof of := TerminalLedgerRejectsIdMismatch]
theorem terminal_ledger_rejects_id_mismatch_ok :
    TerminalLedgerRejectsIdMismatch := by
  intro key ledger hBad
  unfold terminal_ledger
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
    ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
    bind_tc_ok]
  rcases hBad with hSb | hOp
  · simp [hSb]
  · by_cases hSb : key.sandbox = ledger.sandbox <;> simp [hSb, hOp]

@[qedup.proof of := TerminalLedgerIff]
theorem terminal_ledger_iff_ok :
    TerminalLedgerIff := by
  intro key ledger
  unfold terminal_ledger
  simp only [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq,
    ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
    bind_tc_ok]
  by_cases hSb : key.sandbox = ledger.sandbox
  · simp only [hSb, decide_true]
    by_cases hOp : key.operation = ledger.operation.id
    · simp only [hOp, decide_true]
      cases hs : ledger.operation.status with
      | Pending => simp
      | OutcomeUnknown => simp
      | Compensating _ => simp
      | Succeeded =>
        cases hr : ledger.result with
        | none => simp
        | some res =>
          cases res with
          | Running g =>
            cases hk : ledger.operation.kind <;> simp
          | Paused src =>
            cases hk : ledger.operation.kind <;> simp
          | Destroyed =>
            cases hk : ledger.operation.kind <;> simp
          | Failed _ => simp
      | Failed expected =>
        cases hr : ledger.result with
        | none => simp
        | some res =>
          cases res with
          | Running _ => simp
          | Paused _ => simp
          | Destroyed => simp
          | Failed observed =>
            simp [failure_kind_eq_iff]; exact eq_comm
    · simp [hOp]
  · simp [hSb]

end Proofs.Units.ControllerCore.TerminalCleanup
