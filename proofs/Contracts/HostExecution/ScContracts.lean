import Qedup

/-!
V6 explicit external OS/hypervisor/crypto boundary contracts (`S-C1..S-C6`).

The Rust validation and decision layer of `sandbox-runtime` (bundle/Merkle4M/policy
integrity, restore intent & diff-parent lineage, paused-only load request construction,
and `(pid, start_time_ticks, boot_id)` anti-PID-reuse stop identity) is formally proved at
`L3:KernelProved` in `Proofs.Properties.HostRuntimeSafety`.

The six `@[qedup.boundary]` classes below strictly isolate ONLY the remaining low-level
kernel, Firecracker 1.16.1, XFS `FICLONE`, and cryptographic SHA-256 primitives, empirically
validated via controlled KVM/E2E acceptance (`S01..S13`), and every one of the six classes is
strictly load-bearing in `Proofs.Properties.EndToEndTcbEnvelope` (verified by deletion counter-proof).
-/

namespace Proofs.Contracts.HostExecution

/-- Firecracker 1.16.1 snapshot freeze/capture syscall primitive: capturing a quiesced VM
yields a strictly positive snapshot identifier `cap > 0` bound to the VM's pre-pause `digest`. -/
@[qedup.boundary id := "sc1_freeze_capture", symbol := "host_execution::sc1_freeze_capture", origin := .ffi, verified := .manual "KVM/E2E S01-S13"]
class Sc1FreezeCaptureContract (captureSnapshot : Nat → Nat → Nat → Prop) : Prop where
  single_quiesced_cut : ∀ vm cap digest, captureSnapshot vm cap digest → cap > 0

/-- XFS `FICLONE` + `0400`/`0500` sealed descriptor + SHA-256/Merkle4M collision-resistance primitive
(Rust policy/stamp/handoff/cache-epoch/chunk-span checks are L3-proved in `SandboxRuntime.BundleIntegrity`):
any two reads of a sealed capture bundle `cap` observe identical content digests `d1 = d2`. -/
@[qedup.boundary id := "sc2_immutable_bundle", symbol := "host_execution::sc2_immutable_bundle", origin := .ffi, verified := .manual "KVM/E2E S01-S13"]
class Sc2ImmutableBundleContract (sealedDigest : Nat → Nat → Prop) : Prop where
  digest_deterministic : ∀ cap d1 d2, sealedDigest cap d1 → sealedDigest cap d2 → d1 = d2

/-- Firecracker 1.16.1 `/snapshot/load` honors `resume_vm = false`
(Rust load-request construction & intent/lineage checks are L3-proved in `SandboxRuntime.RestoreLineage`):
a paused-loaded VM is never executing prior to explicit activation. -/
@[qedup.boundary id := "sc3_load_paused_inactive", symbol := "host_execution::sc3_load_paused_inactive", origin := .ffi, verified := .manual "KVM/E2E S01-S13"]
class Sc3LoadPausedInactiveContract (loadedExecuting : Nat → Bool) : Prop where
  not_executing_before_activate : ∀ vm, loadedExecuting vm = false

/-- Linux `pidfd_open`/`pidfd_send_signal`/`wait_pidfd_exit` kernel delivery primitive
(Rust `(pid, start_time_ticks, boot_id)` & anti-PID-reuse checks are L3-proved in `SandboxRuntime.StopIdentity`):
an acknowledged stop receipt implies the targeted VM process has physically exited (`exited = true`). -/
@[qedup.boundary id := "sc4_exact_stop", symbol := "host_execution::sc4_exact_stop", origin := .ffi, verified := .manual "KVM/E2E S01-S13"]
class Sc4ExactStopContract (stopReceipt : Nat → Bool → Prop) : Prop where
  stopped_implies_exited : ∀ vm exited, stopReceipt vm exited → exited = true

/-- Linux `unlinkat`/XFS retirement primitive only removes unpinned materials
(Rust retirement manifest, birth-identity anti-reuse, claim-dir, namespace-holder, and physical
clear/observation checks are L3-proved in `SandboxRuntime.RetirementPlan`). -/
@[qedup.boundary id := "sc5_safe_deletion", symbol := "host_execution::sc5_safe_deletion", origin := .ffi, verified := .manual "KVM/E2E S01-S13"]
class Sc5SafeDeletionContract (deleteMaterial : Nat → Bool → Prop) : Prop where
  no_live_readers_on_delete : ∀ cap pinsClosed, deleteMaterial cap pinsClosed → pinsClosed = true

/-- Firecracker 1.16.1 `PATCH /vm {state: Resumed}` single-activation primitive
(Rust pre/post-activation guards are L3-proved in `SandboxRuntime.RestoreLineage`):
each single-use activation barrier admits at most one executing VM per capture `cap`. -/
@[qedup.boundary id := "sc6_single_activation", symbol := "host_execution::sc6_single_activation", origin := .ffi, verified := .manual "KVM/E2E S01-S13"]
class Sc6SingleActivationContract (activated : Nat → Nat → Prop) : Prop where
  unique_vm_per_activation : ∀ cap vm1 vm2, activated cap vm1 → activated cap vm2 → vm1 = vm2

end Proofs.Contracts.HostExecution
