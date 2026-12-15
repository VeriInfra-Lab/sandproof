import Qedup
import Aeneas
import Extracted.SandboxRuntime.Types
import Extracted.SandboxRuntime.Funs

namespace Proofs.Units.SandboxRuntime.StopIdentity

open Aeneas Aeneas.Std Result
open Extracted.SandboxRuntime
open Extracted.SandboxRuntime.linux
open Extracted.SandboxRuntime.linux.helper_gate
open Extracted.SandboxRuntime.linux.original_stop

/-- Process identity field validation rejects `pid = 0`, `pid > i32::MAX`,
`start_time_ticks = 0`, and noncanonical `boot_id`. -/
@[qedup.spec id := "valid_process_identity_fields_iff", root := "sandbox_runtime::linux::helper_gate::valid_process_identity_fields"]
def ValidProcessIdentityFieldsIff : Prop :=
  ∀ (pid : Std.U32) (ticks : Std.U64) (boot_ok : Bool),
    valid_process_identity_fields pid ticks boot_ok = ok true ↔
      (pid.val ≠ 0 ∧ pid.val ≤ 2147483647 ∧ ticks.val ≠ 0 ∧ boot_ok = true)

/-- Canonical Linux `boot_id` UUID byte predicate enforces hyphens at `{8, 13, 18, 23}` and
lowercase hex digits `[0-9a-f]` at all other positions. -/
@[qedup.spec id := "valid_boot_id_byte_spec", root := "sandbox_runtime::linux::helper_gate::valid_boot_id_byte"]
def ValidBootIdByteSpec : Prop :=
  ∀ (idx : Std.Usize) (b : Std.U8),
    (idx.val = 8 ∨ idx.val = 13 ∨ idx.val = 18 ∨ idx.val = 23 →
      (valid_boot_id_byte idx b = ok true ↔ b = 45#u8)) ∧
    (idx.val ≠ 8 → idx.val ≠ 13 → idx.val ≠ 18 → idx.val ≠ 23 →
      (valid_boot_id_byte idx b = ok true ↔
        ((48 ≤ b.val ∧ b.val ≤ 57) ∨ (97 ≤ b.val ∧ b.val ≤ 102))))

/-- Canonical `boot_id` byte-slice validation enforces exact length `36` and
the canonical UUID byte invariant at every position `0 ≤ i < 36`. -/
@[qedup.spec id := "valid_boot_id_bytes_iff", root := "sandbox_runtime::linux::helper_gate::valid_boot_id_bytes"]
def ValidBootIdBytesIff : Prop :=
  ∀ (bytes : Slice Std.U8),
    valid_boot_id_bytes bytes = ok true ↔
      (bytes.length = 36 ∧
       ∀ (i : Nat), i < 36 →
         (i = 8 ∨ i = 13 ∨ i = 18 ∨ i = 23 → bytes[i]! = 45#u8) ∧
         (i ≠ 8 → i ≠ 13 → i ≠ 18 → i ≠ 23 →
           (48 ≤ (bytes[i]!).val ∧ (bytes[i]!).val ≤ 57) ∨
           (97 ≤ (bytes[i]!).val ∧ (bytes[i]!).val ≤ 102)))

/-- `require_source` accepts a `StopVm` source iff the expected identity is valid,
the 3-tuple `(pid, start_time_ticks, boot_id)` matches exactly, AND the host `boot_id`
has not changed (rebooted). -/
@[qedup.spec id := "accepts_stop_source_identity_iff", root := "sandbox_runtime::linux::original_stop::accepts_stop_source_identity"]
def AcceptsStopSourceIdentityIff : Prop :=
  ∀ (exp_ok : Bool) (r_pid : Std.U32) (r_start : Std.U64)
    (e_pid : Std.U32) (e_start : Std.U64) (r_boot_ok h_boot_ok : Bool),
    accepts_stop_source_identity exp_ok r_pid r_start e_pid e_start r_boot_ok h_boot_ok = ok true ↔
      (exp_ok = true ∧
       r_pid = e_pid ∧
       r_start = e_start ∧
       r_boot_ok = true ∧
       h_boot_ok = true)

/-- Anti-PID-reuse & zombie guard: any reused PID (`observed_start ≠ record_start`) or
zombie/dead task (`'Z'` / `'X'`) is classified as `AlreadyExitedOrReused` and NEVER signaled. -/
@[qedup.spec id := "classify_verified_process_no_pid_reuse_kill", root := "sandbox_runtime::linux::classify_verified_process"]
def ClassifyVerifiedProcessNoPidReuseKill : Prop :=
  ∀ (rec_start obs_start : Std.U64) (state : Std.U8) (cmd_ok : Bool),
    (obs_start ≠ rec_start →
      classify_verified_process rec_start obs_start state cmd_ok =
        ok ObservedProcessDisposition.AlreadyExitedOrReused) ∧
    ((state = 90#u8 ∨ state = 88#u8) →
      classify_verified_process rec_start obs_start state cmd_ok =
        ok ObservedProcessDisposition.AlreadyExitedOrReused)

/-- `verified_process` permits signaling (`SignalTarget`) iff `observed_start == record_start`,
state is neither `'Z'` nor `'X'`, and `/proc/<pid>/cmdline` carries the exact `--id`. -/
@[qedup.spec id := "classify_verified_process_signal_iff", root := "sandbox_runtime::linux::classify_verified_process"]
def ClassifyVerifiedProcessSignalIff : Prop :=
  ∀ (rec_start obs_start : Std.U64) (state : Std.U8) (cmd_ok : Bool),
    classify_verified_process rec_start obs_start state cmd_ok =
      ok ObservedProcessDisposition.SignalTarget ↔
      (obs_start = rec_start ∧ state ≠ 90#u8 ∧ state ≠ 88#u8 ∧ cmd_ok = true)

end Proofs.Units.SandboxRuntime.StopIdentity
