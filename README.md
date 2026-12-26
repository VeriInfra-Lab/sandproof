# VeriNest

**English** · [简体中文](README.zh-CN.md)

[![Lean 4.31](https://img.shields.io/badge/Lean%204.31-385%2F385%20L3%20Proved-2ea44f)](#machine-checked-formal-verification)
[![Zero Sorry](https://img.shields.io/badge/Proof%20Integrity-0%20sorry%20%C2%B7%200%20Rust%20TCB%20Placeholders-0969da)](#explicit-deletion-verified-tcb-envelope)
[![Mode 1 KVM](https://img.shields.io/badge/Mode%201%20Launch-94.7%20ms%20(33x%20vs%20Cold)-6f42c1)](#experimental-evaluation)
[![Mode 2 Rollouts](https://img.shields.io/badge/Mode%202%20Density-425.9%20rollouts%2Fmin%20%C2%B7%200.31%20MiB-d97706)](#experimental-evaluation)

**VeriNest** is a formally verified, crash-resilient dual-mode sandbox system built in **Rust** and **Lean 4** for long-running AI agents, RL rollout exploration, and stateful compute workloads. It eliminates the classic trade-off between **heavy MicroVMs** (slow startup, high memory footprint, or fragile pause/resume control planes) and **lightweight containers** (weak isolation and lost in-memory state on crash) by unifying **crash-safe stateful MicroVMs (Mode 1)** and **zero-kernel-patch high-density branching (Mode 2)** under a single machine-checked control plane and verified cross-layer **`Promote`** protocol.

---

## Key Highlights

- **385 / 385 `L3:KernelProved` Theorems Across 11 Production Rust Crates**: Real production Rust code (**657 functions / 31,897 extracted Lean LoC**) is extracted via **Charon + Aeneas** orchestrated by **`qedup` v1.0** and checked by the Lean 4.31 kernel (**96 hand-written Lean files / 33,684 LoC**, **0 `sorry`**, **0 `admit`**, **0 `native_decide`**, **0 unregistered axioms**, **0 Rust placeholder boundaries**, **0 dead bindings**).
- **Genuine Refinement, Bounded Liveness & Closed Reachability**: Top-level proofs establish `LC-G1..G4` (state continuity, unique execution authority, safe material retention, absorbing destroy), bounded transition-state liveness, genuine stuttering refinement directly driving extracted Rust transitions (with explicit `crash` + `recover` + `Promote`), cross-service `Center ↔ Host` liveness, cold-start slot inventory completeness, all-12 command crash-dispatch routing, host scheduler quiescence, and a machine-checked full-lifecycle reachability witness (`V9EndToEndReachabilityWitness`).
- **33 Real Production Bugs Caught & Eliminated**: Adversarial verification across both proof specs and outer Rust call sites uncovered **29 bugs (7 Critical, 13 High, 9 Medium)** (PR #1307/#1308, **73 regression tests**), live long-running agent execution caught **2 operational bugs** (PR #1323: full-lane paused `Resume` 429 deadlock and idle-paused SQLite spin), and full-window Mid-Pause `SIGKILL` stress testing caught **2 crash-recovery bugs** (PR #1333/#1335)—all **33/33 fixed** with regression tests, a 12-command deterministic crash matrix (PR #1336), and tightened bidirectional `↔` Lean 4 contracts.
- **Zero-Dependency Python SDK, Unified CLI & Native stdio MCP (`sdk/python/`)**: Built completely outside the verified Rust TCB (zero TCB expansion), `verinest` ships `doctor`/`init`/`up`/`down`/`tls renew`, a zero-dep Python 3.11+ client for Mode 1 + Mode 2 + `Promote`, and a 10-tool stdio MCP server for coding agents (`agy`, Claude Code, Codex, Cursor).
- **33.0× Faster MicroVM Launch & 0-Byte Crash Loss (Mode 1)**: `TemplateSnapshotCreate` on XFS drops 2 GiB Firecracker launch from **3,121.5 ms → 94.7 ms** (File Lazy) and cuts host RAM from **159.7 MiB → 9.85 MiB** under UFFD demand paging (**16.2× reduction**), stages 4 GiB XFS `FICLONE` bundles in **10.22 ms**, verifies 10 GiB sparse `Merkle4M` snapshots in **32.21 ms**, and passes **6/6 live KVM crash-fault groups (`DK01–DK06`)** with **0-byte loss** and exact resource cleanup.
- **425.9 Rollouts/min on Stock Linux Kernels + Verified `Promote` (Mode 2)**: Btrfs copy-on-write + Linux namespaces + `sandproof-branchd` runs **64 concurrent rollouts** on a real Python repository (`bottlepy/bottle`, 206 tests/winner) at **0.31 MiB/rollout** guest PSS (**17.1 MiB/rollout** incl. full KVM host RAM)—**2.38× higher throughput** and **12.5× lower host RAM** than tuned MicroVM-per-branch baselines, and **7.5× faster** than Docker-based sandboxes—while crash-safe `Promote` to durable Mode 1 adds only **6.3% amortized overhead** at `G=64` with **100% 0-byte loss under `SIGKILL`**.

---

## 5-Minute Quick Start

Install the zero-dependency Python 3.11+ CLI, SDK, and stdio MCP server ([full quickstart guide](docs/quickstart.md)):

```sh
pip install -e sdk/python

# 1. Check host KVM, cgroup v2, XFS prjquota, binaries, and 108-byte Jailer sun_path budget
verinest doctor

# 2. Initialize local mTLS certs/configs and start Redis + Host + Center
#    (waits until GET /sandproof/readyz reports healthy nodes with cached templates)
sudo verinest up --data-dir /var/lib/verinest --template /path/to/template-dir --slots 2 --inbox-sessions 4

# 3. Use via CLI, Python SDK, or native stdio MCP for coding agents
SB=$(verinest create --template base)
verinest exec "$SB" -- "uname -a"
verinest pause "$SB" && verinest resume "$SB"

# Connect coding agents (agy / Claude Code / Codex) via native stdio MCP
agy mcp add --env "VERINEST_URL=http://127.0.0.1:3000" \
  --env "VERINEST_API_KEY=$(cat /var/lib/verinest/run/api.key)" verinest -- verinest mcp

# 4. Stop cleanly and verify zero leftover processes, mounts, or cgroups
sudo verinest down --data-dir /var/lib/verinest
```

```python
from verinest import VeriNestClient

client = VeriNestClient("http://127.0.0.1:3000", api_key=open("/var/lib/verinest/run/api.key").read().strip())
with client.create(template="base") as sb:
    sb.write_file("/workspace/state.txt", "persist-ok\n")
    sb.pause()   # Lean-verified crash-safe unload
    sb.resume()  # 0-byte loss across management SIGKILL / restart
    assert sb.read_file("/workspace/state.txt") == "persist-ok\n"
```

---

## Core Architecture

> **Naming note:** Underlying Rust crates and binaries retain their original `sandproof-*` engine identifiers to keep formally verified Lean 4 extraction symbols and pinned proof manifests stable.

VeriNest decouples global coordination from host execution without assuming any cross-layer atomic transaction across Redis, SQLite, XFS/Btrfs snapshots, and Firecracker:

```text
                       ┌────────────────────────────────────────────┐
                       │       Authoritative Control Plane (V1/V2)  │
                       │  Center Core · Monotonic lifecycle epochs  │
                       │  Operation-key idempotency · Redis CAS+AOF │
                       └─────────────────────┬──────────────────────┘
                                             │ mTLS RPC + Protocol Invariants (V3)
                       ┌─────────────────────▼──────────────────────┐
                       │         Host Controller (V4/V5/V8)         │
                       │  Durable SQLite inbox · Pre-freeze write   │
                       │  drain · Single-activation fencing ·       │
                       │  Verified Promote journal · Material GC    │
                       └──────────┬──────────────────────┬──────────┘
                                  │                      │
             ┌────────────────────▼──────────┐  ┌────────▼─────────────────────┐
             │ Mode 1: Durable MicroVMs (V6) │  │ Mode 2: Hot Branching        │
             │ Firecracker + Jailer + XFS    │  │ Stock Linux Btrfs + NS +     │
             │ • TemplateSnapshotCreate      │  │ sandproof-branchd            │
             │   (File Lazy / UFFD paging)   │  │ • Zero kernel patches        │
             │ • Sparse 4 MiB Merkle4M       │  │ • Constant-time SHA-512 auth │
             │ • Ordered restore-intent /    │  │ • Owned root_fd + pidfd      │
             │   restore-loaded & diff_parent│  │ • env_clear() nsenter guard  │
             │ • Anti-PID-reuse stop guard   │  │                              │
             └────────────────────▲──────────┘  └────────┬─────────────────────┘
                                  │                      │
                                  └── Verified Promote ──┘
                    Idle → WinnerPinned → Mode1Applying → Mode1Committed → Settled
                         (SQLite WAL journal · 0-byte loss across SIGKILL)
```

### Dual-Mode Execution & Verified `Promote`

- **Mode 1 (Crash-Resilient Stateful MicroVMs)**: Enforces **State Continuity (`LC-G1`)** by draining all in-flight data leases and revoking write routes (`DataDrain` + `AccessGate`) before VM freeze; **Unique Execution Authority (`LC-G2`)** via monotonic incarnation fencing and write-once restore claims; **Safe Material Retention (`LC-G3`)** via reference-closed retirement manifests; and **Absorbing Destroy (`LC-G4`)** without interfering with active executions.
- **Mode 2 (Zero-Kernel-Patch Instant Branching)**: Runs dense speculative branches inside a host-isolated KVM MicroVM using stock Btrfs subvolumes, Linux namespaces, and `sandproof-branchd`. Unregistering a branch unconditionally returns `401 Unauthorized` across all HTTP routes (including `/health`), while `Arc<OwnedFd>` `root_fd` containment, 40-hop symlink re-anchoring, `pidfd` binding, `SO_PEERCRED` `uid == 0` control UDS, and post-`setns` `env_clear()` prevent cross-branch escape.
- **Cross-Layer `Promote`**: Bridges speculative Mode 2 exploration to durable Mode 1 execution through a formally verified 5-state journal (`promote.rs` + `promote_journal.rs`) that refuses to delete the Mode 2 winner until Mode 1 state is durably committed, guaranteeing zero data loss and idempotent replay across mid-promotion `SIGKILL`.

---

## Experimental Evaluation

All experiments below were measured on the same bare-metal KVM testbed (`msra`: 96-vCPU AMD EPYC 9V74, 377 GiB RAM, Firecracker 1.16.1 + Jailer, `/e2` XFS persistent storage).

### 1. Mode 1 MicroVM Performance & Crash-Fault Verification (Freshly Verified on `integration` `e63ce5f0`)

| Configuration (`msra`, `/e2` XFS, 4 MiB dirty RAM) | Create P50 | Cycle-0 Diff Pause P50 | Resume P50 | Per-VM Host RSS | Crash Loss |
|---|---:|---:|---:|---:|---:|
| Firecracker Cold Boot (512 MiB / 2 vCPU) | 3,110.3 ms | — | — | 124.23 MiB | 0 B |
| **VeriNest Mode 1 — File Lazy (512 MiB)** | **110.8 ms** *(28.1×)* | **204.9 ms** | **146.8 ms** | **26.79 MiB** | **0 B** |
| **VeriNest Mode 1 — UFFD Lazy (512 MiB)** | **152.5 ms** *(20.4×)* | **402.0 ms** | **189.1 ms** | **9.90 MiB** *(12.5×↓)* | **0 B** |
| Firecracker Cold Boot (2048 MiB / 2 vCPU) | 3,121.5 ms | — | — | 159.73 MiB | 0 B |
| **VeriNest Mode 1 — File Lazy (2048 MiB)** | **94.7 ms** *(33.0×)* | **196.4 ms** | **143.1 ms** | **26.52 MiB** *(6.0×↓)* | **0 B** |
| **VeriNest Mode 1 — UFFD Lazy (2048 MiB)** | **156.6 ms** *(19.9×)* | **464.4 ms** | **250.7 ms** | **9.85 MiB** *(16.2×↓)* | **0 B** |

Additional real-machine measurements on `e63ce5f0`:
- **XFS `FICLONE` Template Staging (2 GiB mem + 2 GiB rootfs + 4 MiB state, `--release`)**: **10.22 ms** (`template_create` 5/5 pass).
- **10 GiB Sparse `Merkle4M` Integrity Verification (367 MiB allocated, `--release`)**: **32.21 ms** (~11.4 GiB/s allocated throughput; `merkle` 6/6 pass).
- **Active UFFD Density Scaling (512 MiB/VM + 4 MiB active RAM dirtying + file write)**: Scales cleanly to **N = 32 concurrent VMs** at **34.4 MiB/VM** active host RAM (**1,102 MiB total** for 16 GiB virtual guest RAM, **0 UFFD errors**).
- **Mandatory Live KVM Crash-Fault Suite (`DK01–DK06`) on `e63ce5f0`**: **6 / 6 PASS** with **6 / 6 `exact_cleanup: passed`** (execution manifest `4a280c03c10c9bdf...`), alongside **48 / 48** live Redis C1 AOF bypass tests, **642 / 642** Mode 2 security tests, and **239 / 239** V4/V5 `Promote` & audit regression tests.

### 2. Mode 2 High-Density Agent/RL Rollouts & Same-Machine Comparison (`G = 64`)

Measured on `msra` running a real multi-turn code-repair + rollback workload (`bottlepy/bottle`, 258 files, 206 tests/winner, `K = 5` turns, `G = 64` parallel trajectories):

| System (Same-Machine `msra` Evaluation) | Rollouts / min (`G=64`) | Mid-Ckpt P50 | Rollback P50 | Host RAM / Rollout | Crash Durability (`SIGKILL` while Paused) |
|---|---:|---:|---:|---:|---|
| **VeriNest Mode 2 (Btrfs + `branchd` in KVM)** | **425.9** *(35.5 turns/s)* | **32.3 ms** | **83.0 ms** | **17.1 MiB** *(0.31 MiB guest PSS)* | Speculative tier (isolated inside KVM) |
| **VeriNest Mode 2 + Verified `Promote` (Warm)** | **399.2** *(6.3% overhead)* | **32.3 ms** | **83.0 ms** | **17.9 MiB** | **0 B loss** (100% 206/206 pass; 133.4 ms recover) |
| VeriNest Mode 1 (512 MiB MicroVM / branch) | 66.9 | 5,730.3 ms | 993.0 ms | 86.9 MiB | **0 B loss** (formally verified + DK01–DK06) |
| E2B Embed (Firecracker v1.17 + UFFD, tuned) | 179.1 | 3,557.6 ms | 439.4 ms | 213.9 MiB *(13.7 GiB total)* | No management-plane crash durability proof |
| OpenSandbox (Docker + `execd` v1.3.0) | 56.9 | — | 14,687.5 ms | 10.9 MiB *(container cgroup)* | **`FAIL_STATE_LOST_ON_SIGKILL`** (`SANDBOX_NOT_PAUSED`) |

> **Promote Amortization**: Warm/cold `Promote` of a winning trajectory into durable Mode 1 takes **605.5 ms / 697.9 ms** P50 (with **133.4 ms** post-`SIGKILL` recovery and **100% 0-byte loss** across 5/5 `SIGKILL` trials), amortizing to just **6.3% / 7.2%** total wall-time overhead at `G = 64`.

---

## Machine-Checked Formal Verification

VeriNest extracts **real production Rust code** into Lean 4.31 via **Charon + Aeneas** managed by **`qedup` v1.0** ([proofs/](proofs/README.md)). Every property is checked by the Lean 4 kernel with **0 `sorry`, 0 `admit`, 0 `native_decide`, 0 unregistered axioms, and 0 `have _h` dead bindings**.

### Per-Crate Verification Coverage (`385 / 385 own_L3`, `383 / 385 eff_L3`)

| Layer / Rust Crate | Prod / Total Rust LoC | Extracted Fns / Lean LoC | Hand-Written Lean Files / LoC | Proved Theorems (`L3`) | Key Guarantees Proved |
|---|---:|---:|---:|---:|---|
| `sandproof-protocol` (V3) | 3,549 / 7,994 | 33 / 2,243 | 3 / 1,884 | 14 | Monotonic incarnations, `Version(0)`/`Absent` rejection, strict Create/Unload/Destroy/Resume observations, manifest bounds |
| `sandproof-center-core` (V1) | 4,299 / 9,904 | 38 / 2,021 | 12 / 3,063 | 46 | Lifecycle versioning, replay idempotency, `StateLost` irreversibility, full validity/quota, split execution-slot resume, renewal compaction, follow-up destroy slot reservation |
| `sandproof-center-store` (V2) | 1,703 / 6,223 | 12 / 305 | 4 / 283 | 10 | `BoundedWriter` framing/overflow, uncertain-CAS write fencing, durable reaffirmation, three-step fence lift |
| `sandproof-center-service` (V1) | 22,465 / 48,074 | 14 / 704 | 2 / 771 | 14 | Renewal checkpoint routing, fail-closed Create readiness, Unload admission/retry, reconcile & wait-loop dispatch |
| `sandbox-controller-core` (V4) | 16,087 / 31,205 | 392 / 14,528 | 20 / 10,008 | 78 | Full `&World` state machine (`begin_pause`/`resume`/`kill`/publication/effect/scheduler/terminal/workflow), access gates, cleanup, cross-layer `Promote` |
| `sandproof-controller-service` (V5/V8) | 46,303 / 101,493 | 99 / 9,500 | 22 / 6,329 | 100 | Write-once restore claims, retirement pin closure, `DataDrain` pre-freeze barrier, 4 `DeltaBoxGuard` no-op proofs, SQLite inbox codec, split capacity & idle-unload guards, coordinator flow, `StartupInventory` (9), all-12 `CrashDispatch` (21) |
| `sandbox-runtime` (V6) | 11,402 / 31,348 | 47 / 1,896 | 10 / 1,617 | 42 | Bundle & `Merkle4M` integrity, `RestoreIntent`/`diff_parent` lineage, `TemplateRestorePhase` strict ordering, anti-PID-reuse stop guard, physical retirement plan |
| `sandproof-node` (V6) | 15,870 / 30,011 | 2 / 137 | 2 / 347 | 5 | Cold-start host slot inventory classification & `CrashStartupAdmissionCompleteness` across all legal WAL-lag pairs |
| `sandproof-host-service` (V6) | 6,603 / 17,453 | 4 / 206 | 2 / 339 | 10 | Scheduler candidate filtering, `SchedulerQuiescence`, `SchedulerProgress`, drain priority & maintenance non-self-wake |
| `sandproof-guest-service` (Mode 2) | 12,780 / 62,616 | 9 / 190 | 2 / 216 | 10 | Unconditional `401` after branch release (incl. `/health`), constant-time SHA-512 auth, per-branch PID signal isolation |
| `sandproof-guest-runtime` (Mode 2) | 11,256 / 37,032 | 7 / 167 | 2 / 199 | 5 | `root_fd` `..`/`.` traversal rejection, `pid <= i32::MAX`, 40-hop absolute & relative symlink re-anchoring |
| `Models + Contracts + Properties` (V9) | — | — | 15 / 8,628 | 51 | `LC-G1..G4`, bounded liveness, extracted-Rust stuttering refinement, `CrossServiceLiveness` (12), `V9SystemCompositionMaster` (16 sub-compositions), 12-boundary TCB envelope & full-lifecycle reachability witness |
| **Total (11 Crates + Top-Level)** | **152,317 / 383,353** | **657 / 31,897** | **96 / 33,684** | **385 / 385** | **383 pure `eff_L3` + 2 explicit 12-boundary end-to-end theorems · 0 `sorry`** |

### Real Production Bugs Caught via Adversarial Verification & Live Agent Runs

Auditing both formal specifications and outer Rust call sites uncovered **29 real bugs (7 Critical, 13 High, 9 Medium)** (PR #1307/#1308, **73 regression tests**), and live KVM long-running agent tests surfaced **2 additional operational defects** (PR #1323)—all fixed with regression tests and tightened bidirectional proofs:

| ID | Layer | Root Cause Caught | Impact Before Fix | Resolution |
|---|---|---|---|---|
| **C1** | V2 `center-store` | Default 5s `health_check_ttl` cache silently bypassed post-CAS Redis `INFO persistence` check | Silent loss of committed lifecycle state if Redis AOF failed during CAS | Mandatory uncached post-write persistence check + live Redis regression |
| **C2** | V1 `center-core` | Renewal compaction deleted prior `Renew` without adjusting `Unload` predecessor end-time | Permanent `DecisionError::Invalid` deadlock after Renew → Unload → Renew | Added `previous_effective_end_at_ms` for `Unload` + exact `↔` proof |
| **C3–C5** | Mode 2 `branchd` | `nsenter` inherited tenant `LD_PRELOAD`; dropped `root_fd` + no `pidfd`; world-accessible `0o755` control UDS | Full Mode 2 container escape & cross-branch/root takeover | `env_clear()` pre-`setns`, `Arc<OwnedFd>` + `pidfd`, `0o600` UDS + `SO_PEERCRED` |
| **C6–C7** | V4 `controller-core` | `AbortPrepare` and abort-coverage paths hardcoded `OperationKind::Create`, excluding `Resume` | Permanent `Revoking` deadlock & unkillable live VM on `Resume` failure/timeout | Unified `Create \| Resume` across scheduler/worker/terminal + L3 `WorkflowEffects` |
| **H1–H2** | V4/V8 Drain | `spawn_data_relay` hardcoded `Phase::Running`; `prepare_unload_drain` skipped re-check in Mode 1 | New `Exec` writes could race with `FreezeVm`, violating `LC-G1` | Wired real runtime phase & unconditional post-unlock re-check |
| **H11** | V6 `template_create` | Activated template VM (`resume_vm=true`) before writing `restore-intent.json` & `restore-loaded.json` | Crash window left untracked VM / broken Cycle-0 diff lineage | Enforced `TemplateRestorePhase` state machine (L3 proved in `TemplateRestore`) |
| **R1–R2** | V1/V5 Capacity & Idle Loop | Host reported unused lanes as `free.instances`, causing full-lane paused `Resume` 429 deadlock; completed `Unload` re-polled and spun SQLite at 70–85% CPU | Full-slot paused sandbox permanently unresumable; idle host burned CPU | Split `free_execution_slots` + `decide_lifecycle_capacity_slots_exact` & `unload_completed_locally_iff` (PR #1323) |

### Explicit, Deletion-Verified TCB Envelope

VeriNest tracks every remaining assumption transparently instead of hiding it behind unverified axioms:

1. **Formal External Primitives (12 `@[qedup.boundary]` contracts, 0 Rust code placeholders)**: Defined in `proofs/Contracts/` and composed in [EndToEndTcbEnvelope.lean](proofs/Properties/EndToEndTcbEnvelope.lean). Mechanical deletion testing on `ning` confirmed **12 / 12 load-bearing** (removing any single contract causes Lean 4 compilation failure):
   - **Mode 1 Host/VMM/FS/Crypto (`S-C1..S-C6`, 6)**: Firecracker freeze/restore/stop, Linux `unlinkat`/signals, filesystem atomicity, SHA-256/SHA-512 collision resistance.
   - **Mode 2 Kernel Isolation (`2`)**: Linux namespace (`setns`/`pidfd`) isolation and Btrfs COW subvolume isolation.
   - **Storage Engines (`4`)**: Redis `scripts::CAS`, `store::check_health` AOF durability, `WriterLease` `flock` (`3`), and SQLite `WorldTransaction::commit` WAL ACID (`1`).
2. **Unverified Async / I/O Glue in Verified Crates**: Tokio task scheduling, lock ordering, SQL/Redis/Firecracker driver wrappers, and the ~39k-LoC DeltaBox extension (proved deterministic `NoOp` in Mode 1 via `DeltaBoxGuard`), guarded by 73+ audit regression tests and live KVM `DK01–DK06` fault injection.
3. **7 Unverified Outer Shell Crates (17,644 non-test Rust LoC / 10.4% of 169,961 workspace prod LoC)**: HTTP/gRPC/CLI binaries, node supervision, and streaming transport (`sandproof-server`, `sandproof-internal`, `sandproof-center`, `sandproof-api`, `sandproof-data-transport`, `sandproof-stream-codec`, `sandproof-guest-core`).
4. **Verification & Compiler Toolchain**: `rustc`/LLVM, Charon + Aeneas (plus 4 zero-axiom `proofs/External/` type/map bridges), and the Lean 4.31 kernel.

Exact commit bindings, pinned `qedup` manifests, and real-machine evidence are maintained in [Proof Coverage](docs/proof-coverage.md#current-status).

---

## Repository Layout

| Directory | Role |
|---|---|
| [proofs/](proofs/README.md) | Active `qedup` v1.0 four-space verification workspace (`Models/`, `Contracts/`, `Units/`, `Properties/`) covering 11 Rust crates (385/385 `own_L3`) |
| [sdk/python/](sdk/python/) | Zero-dependency Python 3.11+ SDK, unified `verinest` CLI, local ops helper (`doctor`/`init`/`up`/`down`/`tls renew`), and native 10-tool stdio MCP server (outside verified Rust TCB) |
| [crates/center/](crates/center/) | Control plane: `core` (V1 lifecycle & validity), `store` (V2 Redis CAS/AOF/fencing), `service` (V1 dispatch/reconcile), `server` (binary) |
| [crates/host/](crates/host/) | Host stack: `controller/{core,service}` (V4/V5/V8 state machine, SQLite inbox, `Promote`, write drain, `DeltaBoxGuard`), `runtime` (V6 Firecracker/XFS/Merkle4M/retirement), `node`, `service`, `server` |
| [crates/guest/](crates/guest/) | Guest & Mode 2 stack: `runtime` (`branch_ns`, `root_fd` containment), `service` (`sandproof-branchd` auth/HTTP/control plane), `core` |
| [crates/shared/](crates/shared/) | `protocol` (V3 wire/lifecycle invariants), `api`, `internal-rpc`, `data-transport`, `stream-codec` |
| `scripts/`, `tools/`, `benchmarks/` | Local/CI checks, `qedup` workflows, live KVM `DK01–DK06` fault harness, and `benchmarks/sosp_eval/` evaluation suite |
| [docs/](docs/README.md) | Architecture, module contracts, verification design, proof coverage, and system acceptance plans |
| `SandboxModel/`, `verification/` | Archived legacy Lean models and pre-`qedup` tooling (frozen reference) |

---

## Reproducing Checks, Proofs & Benchmarks

### 1. Fast Core Rust, Python SDK & Documentation Verification
```sh
# 5 core crates (protocol, center-core, center-store, controller-core, controller-service) + doc link/anchor checks
bash scripts/check-v03-core.sh

# Zero-dependency Python SDK, CLI, ops, and stdio MCP unit tests
PYTHONPATH=sdk/python bash scripts/python-entry.sh -m unittest discover -s sdk/python/tests -v

# Full Linux functional baseline (requires SANDPROOF_REDIS_SERVER)
bash scripts/check-function.sh
```

### 2. Reproducing All 385 Lean 4 Kernel Proofs (`qedup` v1.0)
With pinned Lean 4.31, Charon, Aeneas, and `qedup` v1.0 configured (see [Proof Workflow](docs/proof-workflow.md) and [proofs/README.md](proofs/README.md)):
```sh
qedup sync --json
qedup verify --full --pin --base origin/integration --jobs 8 --json
qedup bounds --json
```
*(Measured on the `ning` proof host: 8-way full verification of all 48 proof units + Tier-0 Rust boundary tests completes in **421 s**; `qedup bounds` completes in **< 1 s**.)*

### 3. Running Live KVM & XFS Microbenchmarks (Linux KVM + XFS host)
```sh
# Release XFS FICLONE template staging & 10 GiB sparse Merkle4M verification (set TMPDIR on XFS)
TMPDIR=/e2/tmp cargo test --release --offline --locked -p sandbox-runtime --lib -- template_create --nocapture
TMPDIR=/e2/tmp cargo test --release --offline --locked -p sandbox-runtime --lib -- merkle --nocapture

# Live KVM Mode 1 Cold Boot vs. TemplateSnapshotCreate (File Lazy / UFFD Lazy)
sudo python3 benchmarks/sosp_eval/bench_mode1_template_uffd.py --memory-mib 512 2048 --iterations 3 --dirty-mib 4 --work-parent /e2
```

---

## Documentation

Full engineering and verification documentation is indexed in [docs/README.md](docs/README.md):

- [5-Minute Quick Start](docs/quickstart.md) · [Architecture](docs/ARCHITECTURE.md) · [Module Contracts](docs/module-contracts.md) · [Project Blueprint](docs/project-blueprint.md)
- [Formal Verification Design](docs/formal-verification-design.md) · [Proof Coverage & Pinned Manifests](docs/proof-coverage.md#current-status) · [Proof Workflow](docs/proof-workflow.md)
- [System Acceptance Plan (KVM & Terminal-Bench)](docs/testing-plan.md) · [CI Environment](docs/ci.md) · [Contributing Guide](CONTRIBUTING.md)
