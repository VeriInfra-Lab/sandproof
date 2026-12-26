import Qedup

/-!
Mode 2 external Linux kernel & filesystem boundary contracts (`mode2_namespace_isolation`,
`mode2_btrfs_subvolume_isolation`).

The pure Rust decision and containment layers of Mode 2 `sandproof-branchd` (HTTP route &
constant-time token authentication, branch registration metadata & PID signal checks, path
traversal depth containment, symlink loop & re-anchoring, and `/proc/<pid>/root` validation)
are formally proved at `L3:KernelProved` in `Proofs.Properties.Mode2BranchdIsolationSafety`.

The two `@[qedup.boundary]` classes below strictly isolate ONLY the remaining low-level Linux
namespace and Btrfs COW subvolume primitives, empirically validated via Mode 2 Btrfs/namespace
integration tests (`Mode2-Btrfs-Namespace-Tests`).
-/

namespace Proofs.Contracts.HostExecution

/-- Linux mount (`CLONE_NEWNS` / `pivot_root`) and PID (`CLONE_NEWPID`) namespace isolation
primitive (`nsenter` enters `--mount --pid --ipc --uts --cgroup` and does not pass `--user` /
`CLONE_NEWUSER`): a process confined in branch `b1` cannot directly address the filesystem or PID
namespace of any distinct branch `b2 ≠ b1`. -/
@[qedup.boundary id := "mode2_namespace_isolation", symbol := "host_execution::mode2_namespace_isolation", origin := .ffi, verified := .manual "Mode2-Btrfs-Namespace-Tests"]
class Mode2NamespaceIsolationContract (canAccessFs : Nat → Nat → Bool) (canSignalPid : Nat → Nat → Bool) : Prop where
  fs_namespace_disjoint : ∀ b1 b2, b1 ≠ b2 → canAccessFs b1 b2 = false
  pid_namespace_disjoint : ∀ b1 b2, b1 ≠ b2 → canSignalPid b1 b2 = false

/-- Btrfs subvolume / `FICLONE` COW isolation primitive: writes to branch `b1`'s subvolume never
mutate the contents of any distinct branch `b2 ≠ b1` subvolume or snapshot. -/
@[qedup.boundary id := "mode2_btrfs_subvolume_isolation", symbol := "host_execution::mode2_btrfs_subvolume_isolation", origin := .ffi, verified := .manual "Mode2-Btrfs-Namespace-Tests"]
class Mode2BtrfsSubvolumeIsolationContract
    (State : Type) (writeBranch : State → Nat → Nat → State) (readBranch : State → Nat → Nat) : Prop where
  cow_write_isolation : ∀ s b1 b2 data, b1 ≠ b2 → readBranch (writeBranch s b1 data) b2 = readBranch s b2

end Proofs.Contracts.HostExecution
