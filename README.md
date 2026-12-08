# Sandproof

**English** · [简体中文](README.zh-CN.md)

Sandproof is a stateful sandbox system implemented in Rust, with Lean proofs for selected control logic. Its current goal is reliable suspension, unloading, restoration on the same host, and resource reclamation despite management-service crashes, request retries, and concurrent operations.

## Current goals

The first stage focuses on three connected problems:

- **Preserve the latest state.** Capture full memory, VM/device state, and the matching private disk during the same freeze interval before unloading the old VM. Restoration must continue the original session's state.
- **Maintain exclusive execution authority.** Restore into a new execution incarnation. Old executors, duplicate requests, and late acknowledgments must not permit duplicate execution. Clients use operation keys to retrieve the result of the original request.
- **Reclaim recovery materials safely.** Release the execution slot after unloading while continuing to account for the session and its recovery materials. Materials still used by a restore operation or a running VM must not be deleted prematurely.

The system retains a real center-to-host network path: one active center writer with authoritative Redis, and one fixed Linux/KVM host with SQLite, supporting multiple users and sessions. The center owns global authorization, bindings, reservations, and intent; the host owns local control, persistence, physical execution, and precise cleanup. Redis, SQLite, files, and the VMM do not share an atomic transaction.

The [project plan (#1)](https://github.com/VeriInfra-Lab/sandproof/issues/1) and [first-stage blueprint](docs/project-blueprint.md) define the current scope. The new V0–V9 work is tracked in #632–#641, linked from the project plan. Delivery requires a working system, conditional proofs for the designated Rust implementation, and reproducible experiments covering state continuity, failures, and resources.

## Goals and implementation status

The production path includes create, full unload, management-process restart, same-host resume, and destroy with recovery-material reclamation. Recorded revisions have passed the normal two-session/two-cycle real-machine scenario and selected failure scenarios. **These engineering results do not establish complete formal verification or acceptance of every failure interleaving.** Exact revisions, remaining obligations, and proof applicability are maintained only in [proof coverage](docs/proof-coverage.md#current-status).

Daily development integrates on `integration`, and promoted baselines live on `main` (latest promoted baseline: `v0.2-deltabox-functional`). Neither branch constitutes a deployment release. Historical core proofs and component tests apply only to their recorded inputs and assumptions.

The first stage requires full snapshots on the same host and loading a restored VM in a paused state. Suspension and restoration must not reset the session's total lifetime. New lifecycle operations require an operation key known to the client before its first send. Existing SDK create calls without a key do not automatically acquire safe retry semantics, and existing TCP/vsock connections are not guaranteed to survive restoration.

Cross-host migration, incremental snapshots, object storage, center high availability, proofs of the complete guest protocol, and RAM recovery after arbitrary VMM death are outside the verified stage. Whole-root checkpoint / fork / hot-branch extensions (DeltaBox) are shipped on `main` as **engineering-tested, unverified extensions** outside the minimal v0.3 verification kernel; template builds and image conversion likewise rely on engineering tests. **Runtime snapshot management, restoration authority, and cleanup decisions in the Stage1 core remain project-owned logic targeted by formal verification.**

## Development entry points

Detailed documentation is currently primarily in Chinese. This English README is an entry point; it does not imply that all documents have English translations.

- [Project plan and tasks](https://github.com/VeriInfra-Lab/sandproof/issues/1), [milestones](https://github.com/VeriInfra-Lab/sandproof/milestones)
- [Contributing guide](CONTRIBUTING.md): branches, commits, PRs, testing, and documentation; task branch → integration → main
- [Documentation index for this branch](docs/README.md): integrated baseline documentation and tooling
- [Current stage blueprint](docs/project-blueprint.md), [architecture](docs/ARCHITECTURE.md), and [module contracts](docs/module-contracts.md): current goals, responsibilities, and failure semantics
- [Current verification design](docs/formal-verification-design.md), [proof coverage](docs/proof-coverage.md), and [acceptance plan](docs/testing-plan.md): target properties, applicability, and real-machine acceptance criteria
- [CI runs](https://github.com/VeriInfra-Lab/sandproof/actions)

## Code and proofs

| Directory | Purpose |
|---|---|
| `sandbox-center-core/`, `sandbox-center-store/` | Pure center decisions and persistent coordination through Redis |
| `controller-core/`, `controller-service/` | Local host control, SQLite, and recovery orchestration |
| `sandbox-protocol/`, `sandbox-internal/`, `sandbox-data-transport/`, `sandbox-stream-codec/` | Wire protocols, mTLS internal RPCs, and data-plane transport/framing |
| `sandbox-api/`, `sandbox-center-service/`, `sandbox-host-service/` | Public API shell, center/host service layers, and DeltaBox extensions |
| `sandbox-node/`, `sandbox-runtime/` | Node protocol integration, physical resource execution, and precise cleanup |
| `sandbox-center/`, `sandbox-server/` | Assembly entry points for the center and protected host services |
| `sandbox-guest-core/`, `sandbox-guest-runtime/`, `sandbox-guest-service/` | Experimental Rust guest daemon (`envd`) island (outside the control-plane proof kernel) |
| `SandboxModel/` | Lean models, properties, and correspondence proofs for designated Rust code |
| `verification/` | Pinned Charon/Aeneas extraction, toolchain documentation, and historical proof dependency audits |
| `scripts/`, `tools/` | Functional checks, proof acceptance, deployment, and development tools |
| `docs/`, `benchmarks/` | Integrated design and coverage records, plus pinned compatibility and benchmark entry points |

## Local checks

Follow the [contributing guide](CONTRIBUTING.md) and [CI environment instructions](docs/ci.md) to prepare the pinned toolchains, Python, and a verified Redis binary. Set `SANDPROOF_REDIS_SERVER` explicitly.

```sh
bash scripts/check-function.sh             # Complete Linux baseline checks
bash scripts/check-function.sh --portable  # macOS development checks; not Linux acceptance
```

Before proof development, read the entire [proof workflow](docs/proof-workflow.md) and check current manifest applicability in [proof coverage](docs/proof-coverage.md#current-status). Legacy full-workspace acceptance uses:

```sh
scripts/bootstrap-aeneas.sh  # Prepare the pinned toolchain on first use
scripts/verify-controller.sh # Enforces legacy full-workspace .sha256 manifests; see proof-coverage.md for current drift
```

Lean is the source of the protocol specification. Charon/Aeneas extracts designated real Rust into Lean functions, whose correspondence with the specification is then proved. Extraction is limited by the pinned toolchain's supported subset and external contracts. Model theorems, implementation correspondence, native tests, and Linux/KVM experiments are reported separately. Existing results apply only to their recorded code, inputs, failure models, and assumptions; they do not establish complete verification of the system, virtualization isolation, or the underlying OS.
