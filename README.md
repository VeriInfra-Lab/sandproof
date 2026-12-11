# CertiBox

**English** · [简体中文](README.zh-CN.md)

**CertiBox** is a formally verified, crash-resilient stateful sandbox system built in Rust and Lean 4. It is designed for long-running AI agent and stateful compute workloads that require safe suspension, fast restoration, and high-density branching without losing user state or violating isolation—even across control-plane crashes, request retries, and concurrent data-plane writes.

> **Naming note:** Internal Cargo crates and repository paths retain the legacy `sandproof-*` identifier prefix to keep pinned formal-verification manifests stable.

---

## Core Architecture

CertiBox unifies two complementary execution modes under a single verified control and runtime foundation:

```text
                       ┌───────────────────────────────────────────┐
                       │          Control Plane (Center)           │
                       │  Global authority · Leases · Operation    │
                       │  idempotency · Authoritative Redis (V1/V2)│
                       └─────────────────────┬─────────────────────┘
                                             │ mTLS RPC + Operation Keys
                       ┌─────────────────────▼─────────────────────┐
                       │           Host Controller (V3/V4/V5/V8)   │
                       │  Durable inbox · SQLite · Write draining  │
                       │  Single-activation fencing · Material GC  │
                       └──────────┬─────────────────────┬──────────┘
                                  │                     │
              ┌───────────────────▼──────────┐ ┌────────▼───────────────────┐
              │ Mode 1: Stateful MicroVMs    │ │ Mode 2: Instant Branching  │
              │ (Firecracker + V6 Runtime)   │ │ (Stock Linux Btrfs +       │
              │ • Sparse 4 MiB Merkle4M      │ │  Namespace + branchd)      │
              │ • syncfs + UFFD/template     │ │ • Zero kernel patches      │
              │ • Lineage & anti-PID-reuse   │ │ • Per-branch token auth    │
              │   guards                     │ │ • root_fd path containment │
              └──────────────────────────────┘ └────────────────────────────┘
```

### Mode 1: Crash-Safe Stateful MicroVMs
CertiBox separates global coordination (an authoritative center backed by Redis) from local host execution (a Linux/KVM host backed by SQLite and Firecracker) without assuming any cross-layer atomic transaction across Redis, SQLite, disk snapshots, and the VMM:
- **State continuity (`LC-G1`)**: In-flight data-plane writes are drained and write routes revoked before VM freeze; full memory, VM/device state, and private disk state are captured coherently (using sparse 4 MiB `Merkle4M` integrity hashing, `syncfs`, and UFFD/template fast restore) before unloading the previous execution.
- **Exclusive execution authority (`LC-G2`)**: Every restoration creates a monotonically advancing execution incarnation with single-activation fencing and operation-key idempotency, preventing split-brain execution from duplicate requests, late acknowledgments, or stale executors.
- **Safe material reclamation (`LC-G3` / `LC-G4`)**: Unloading releases execution slots while keeping recovery materials pinned until no active restore, running VM, or live connection depends on them.

### Mode 2: Zero-Kernel-Patch Instant Branching (`branchd`)
For high-density branching workloads on stock Linux kernels, CertiBox combines Btrfs copy-on-write storage, Linux namespace containment, and the guest daemon `branchd`:
- **Strict revocation**: Unregistering a branch immediately invalidates every HTTP route (returning `401 Unauthorized` with connection close), even for previously valid tokens.
- **Cross-branch isolation**: Constant-time SHA-512 token authentication, `root_fd`-anchored path traversal and symlink-loop prevention (re-anchoring absolute symlinks inside the branch root), and per-branch PID signal isolation prevent cross-branch access or escape.

---

## Machine-Checked Formal Verification

CertiBox extracts **real production Rust code** directly into Lean 4.31 via **Charon + Aeneas** orchestrated by **`qedup` v1.0** (`proofs/`). All verified properties are checked by the Lean 4 kernel with **0 `sorry`, 0 `admit`, 0 `native_decide`, and 0 unregistered axioms**.

### Verified Coverage (`135 / 135 own_L3`, `134 / 134 eff_L3`)

| Layer | Rust Crates Extracted | Machine-Checked (`L3:KernelProved`) Guarantees | Theorems |
|---|---|---|---:|
| **Abstract Models** | *(Pure Lean)* | `LC-G1` state continuity, `LC-G2` unique execution, `LC-G3` safe material retention, monotone restore lineage | 5 |
| **V1 Center Core** | `sandproof-center-core` | Monotonic lifecycle versioning, operation replay idempotency & conflict rejection, `StateLost` irreversibility, unload/resume phase guards, capacity & highwater overflow safety | 20 |
| **V2 Center Store** | `sandproof-center-store` | `BoundedWriter` framing & overflow guards, write-fencing on uncertain CAS outcomes, durable reaffirmation, three-step fence recovery | 10 |
| **V3 / V4 Local Core** | `sandbox-controller-core` | Host slot allocation/release (`reduce_slot`), failure-preserving `PauseContinue` (M1), `Resume` admission, `PauseCommit` stop-VM handoff gates, `handle_file_write` access gate | 24 |
| **V5 Local Service** | `sandproof-controller-service` | Write-once restore activation & reload prohibition (M2), retirement completeness & pin closure (M3), `FullCapture` non-terminal stop protection, `InboxAdmission` lifetime invariance | 19 |
| **V6 Host Runtime** | `sandbox-runtime` | Snapshot bundle & sparse `Merkle4M` integrity/bounds, `RestoreIntent` & `diff_parent` lineage + single-activation, anti-PID-reuse `(pid, start_time_ticks, boot_id)` stop guard | 23 |
| **V8 Write Drain** | `sandproof-controller-service` | `DataLease` refcount & `local_routes_dropped` drain gate, `Unload`/renewal revocation, pre-freeze drain barrier wired into `LC-G1` | 9 |
| **Mode 2 `branchd`** | `sandproof-guest-service`, `sandproof-guest-runtime` | Released-branch unconditional `401`, constant-time header/token/registration & PID-signal isolation, `root_fd` `..` traversal & 40-hop symlink re-anchoring | 14 |
| **V9 System Composition** | *Cross-crate composition* | Unified Mode 1 (`LC-G1..G4`, M1–M3, V1–V6, V8) + Mode 2 (`branchd`) master theorem (`V9SystemCompositionMaster`) and explicit TCB envelope (`V9EndToEndWithTcbBoundaries`) | 11 |
| **Total** | **7 production Rust crates** | **135 `own_L3` (`134` pure `eff_L3` + `1` explicit TCB envelope)** | **135** |

### Explicit, Narrowed TCB Envelope

CertiBox tracks its remaining trusted computing base explicitly as 14 typed `@[qedup.boundary]` contracts composed in [EndToEndTcbEnvelope.lean](proofs/Properties/EndToEndTcbEnvelope.lean) (visible directly via `qedup bounds`), rather than hidden global axioms:
- **Host execution primitives (`S-C1..S-C6`, 6 boundaries)**: Linux kernel/KVM, Firecracker VMM freeze/restore/stop primitives, filesystem atomicity, and SHA-256/SHA-512 cryptographic collision resistance (after V6 pure Rust policy, lineage, and anti-PID-reuse checks were proved at L3).
- **External storage & extension isolation (8 boundaries)**: Redis (`3`), SQLite durability (`1`), and kernel-mode no-op hooks for unverified checkpoint/fork extensions (`4`).

Exact commit bindings, pinned `qedup` manifest hashes, and real-machine KVM E2E evidence are maintained in [Proof Coverage](docs/proof-coverage.md#current-status).

---

## Repository Layout

| Directory | Role |
|---|---|
| `proofs/` | Active `qedup` v1.0 formal verification workspace (`Models/`, `Contracts/`, `Units/`, `Properties/`) covering 7 Rust crates |
| `sandbox-center-core/`, `sandbox-center-store/` | Center pure decision core and authoritative Redis coordination |
| `controller-core/`, `controller-service/` | Local host state machine, SQLite persistence, data draining, and lifecycle orchestration |
| `sandbox-runtime/`, `sandbox-node/` | Firecracker microVM runtime, sparse `Merkle4M` snapshot store, UFFD/template restore, and anti-PID-reuse process control |
| `sandbox-guest-core/`, `sandbox-guest-runtime/`, `sandbox-guest-service/` | Guest daemon (`branchd`), Btrfs/namespace containment, and token-authenticated branch plane |
| `sandbox-protocol/`, `sandbox-internal/`, `sandbox-data-transport/`, `sandbox-stream-codec/` | Wire protocols, mTLS internal RPCs, and data-plane framing |
| `sandbox-api/`, `sandbox-center-service/`, `sandbox-host-service/`, `sandbox-center/`, `sandbox-server/` | Public API shell, service wiring, and deployable binaries |
| `scripts/`, `tools/`, `benchmarks/` | Local/CI checks, `qedup` proof workflows, and KVM/Terminal-Bench acceptance harnesses |
| `docs/` | Architecture, module contracts, verification design, proof coverage, and testing plans |
| `SandboxModel/`, `verification/` | Archived legacy Lean models and pre-`qedup` extraction tooling (frozen reference) |

---

## Running Checks & Reproducing Proofs

### Core Rust & Documentation Checks
```sh
# Fast v0.3 verification kernel checks (5 core crates + doc link/anchor validation)
bash scripts/check-v03-core.sh

# Full Linux functional baseline checks (requires SANDPROOF_REDIS_SERVER)
bash scripts/check-function.sh
```

### Reproducing Lean 4 / `qedup` Verification
With the pinned Lean 4.31, Charon, Aeneas, and `qedup` v1.0 toolchain configured (see [Proof Workflow](docs/proof-workflow.md) and [proofs/README.md](proofs/README.md)):

```sh
qedup sync --json
qedup verify --full --pin --base origin/integration --json
qedup bounds --json
```

---

## Documentation

Detailed engineering and verification documentation is indexed in [docs/README.md](docs/README.md) (primarily in Chinese):

- [Architecture](docs/ARCHITECTURE.md) · [Module Contracts](docs/module-contracts.md) · [Project Blueprint](docs/project-blueprint.md)
- [Formal Verification Design](docs/formal-verification-design.md) · [Proof Coverage & Pinned Manifests](docs/proof-coverage.md#current-status) · [Proof Workflow](docs/proof-workflow.md)
- [System Acceptance Plan (KVM & Terminal-Bench)](docs/testing-plan.md) · [CI Environment](docs/ci.md) · [Contributing Guide](CONTRIBUTING.md)
