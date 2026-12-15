# CertiBox 形式化验证工作区（`qedup` v1.0 四空间）

本目录承载 CertiBox 跨 9 个生产 Rust crate 的机器检查形式化证明（**226/226 `own_L3`**，**225/225 纯决策与精化核心 `eff_L3`**，0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom`），涵盖 Mode 1 崩溃安全暂停/卸载/恢复（`LC-G1 ∧ LC-G2 ∧ LC-G3 ∧ LC-G4`、端到端状态机精化证明）与 Mode 2 `branchd` 多分支隔离。使用根 [qedup.toml](../qedup.toml)（`schema_version = 2`，`rust_lean` + `pure_lean` 双栈）与独立 [lakefile.toml](lakefile.toml)，不破坏既有的 [SandboxModel/](../SandboxModel) 与历史 `verification/` 归档。

## 四空间结构

- `Models/`（`pure_lean`）：顶层抽象生命周期模型 `LifecycleKernel` 与单调血统模型 `RestoreLineage`。
- `Contracts/`（12 条纯外部 OS/VMM/DB/加密原语 `@[qedup.boundary]` 类型化契约，**0 条 Rust 代码占位边界**，零全局公理）：
  - `HostExecution/ScContracts.lean`：收紧后的 Mode 1 外部执行原语边界 `S-C1..S-C6`（6 条）；
  - `HostExecution/Mode2Contracts.lean`：Mode 2 Linux namespace 与 Btrfs COW 子卷隔离原语边界（2 条）；
  - `CenterStore/RedisBoundary.lean`、`ControllerService/SqliteBoundary.lean`：Redis CAS/AOF/`flock`（3 条）与 SQLite WAL ACID（1 条）。
- `Units/`（`rust_lean`）：真实 Rust → Charon → Aeneas → Lean 4 抽取证明，强制 `Contract.lean` 与 `Proof/` 分离，覆盖 9 个生产 crate：
  - V1 `CenterCore`（30 条，含完整 `ValidityProof` 节点/租户/配额/选节点校验）与 `CenterService/LifecycleDispatch`（14 条：续期路由/Create 观测/Unload 准入与重试/协调/等待状态机）；
  - V2 `CenterStore`（10 条）；
  - V3 `Protocol/Lifecycle`（14 条：代次递增/版本期待/请求与意向校验/终态窗口/卸载与恢复血统/观测/快照清单边界）；
  - V4 `ControllerCore`（47 条：含 `Maintenance`/`PauseContinue`/`Resume`/`PauseCommit`/`AccessGate`/`TerminalCleanup` 与主状态机 `StateMachine` 14 条）；
  - V5/V8 `ControllerService`（37 条，含 `DataDrain` 与 4 处 `DeltaBoxGuard` 内核态无副作用/活跃态防绕过证明）；
  - V6 `SandboxRuntime`（35 条：`BundleIntegrity`、`RestoreLineage`、`StopIdentity`、`RetirementPlan` 物理退役清单与出生身份防复用）；
  - Mode 2 `GuestService/BranchdAuth`（9 条）与 `GuestRuntime/BranchPath`（5 条）。
- `Properties/`：跨模块系统总装与精化定理（`PauseContinueSafety`、`ResumeLineageSafety`、`MaterialRetentionSafety`、`HostRuntimeSafety`、`Mode2BranchdIsolationSafety`、`SystemRefinement`、`SystemCompositionV9` 与 `EndToEndTcbEnvelope`）。

## 在证明机（`ning`）上运行验证

```bash
export PATH="$HOME/.elan/bin:$HOME/.local/bin:$HOME/.cargo/bin:/home/ning/sandproof-proof-337.eZkayQFZ/transfer/tool-binaries:$PATH"
export QEDUP_LEAN_LIB="/data2/qedup-bench/eval/sandproof-deps/qedup-lean-431"
export CARGO_HOME="/data2/qedup-bench/.cargo"
export CARGO_TARGET_DIR="/data2/sandproof/cache/shared-target"

qedup sync --json
qedup verify --full --pin --base origin/integration --json
qedup bounds --json
```
