# CertiBox 形式化验证工作区（`qedup` v1.0 四空间）

本目录承载 CertiBox 跨 7 个生产 Rust crate 的机器检查形式化证明（**135/135 `own_L3`**，**134/134 `eff_L3`**，0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom`），涵盖 Mode 1 崩溃安全暂停/卸载/恢复（`LC-G1 ∧ LC-G2 ∧ LC-G3 ∧ LC-G4`）与 Mode 2 `branchd` 多分支隔离。使用根 [qedup.toml](../qedup.toml)（`schema_version = 2`，`rust_lean` + `pure_lean` 双栈）与独立 [lakefile.toml](lakefile.toml)，不破坏既有的 [SandboxModel/](../SandboxModel) 与历史 `verification/` 归档。

## 四空间结构

- `Models/`（`pure_lean`）：顶层抽象生命周期模型 `LifecycleKernel` 与单调血统模型 `RestoreLineage`。
- `Contracts/`（`@[qedup.boundary]` 类型化契约，零全局公理）：
  - `HostExecution/ScContracts.lean`：收紧后的 V6 外部执行原语边界 `S-C1..S-C6`；
  - `ControllerService/DeltaBoxNoOp.lean`：核心验证模式下 4 处扩展回调 no-op 契约；
  - `CenterCore/Validity.lean`、`CenterStore/RedisBoundary.lean`、`ControllerService/SqliteBoundary.lean`：外部存储与构造边界。
- `Units/`（`rust_lean`）：真实 Rust → Charon → Aeneas → Lean 4 抽取证明，强制 `Contract.lean` 与 `Proof/` 分离，覆盖：
  - V1 `CenterCore`（20 条）、V2 `CenterStore`（10 条）、V3/V4 `ControllerCore`（24 条，含 `AccessGate`）；
  - V5/V8 `ControllerService`（28 条，含 `DataDrain`）；
  - V6 `SandboxRuntime`（23 条：`BundleIntegrity`、`RestoreLineage`、`StopIdentity`）；
  - Mode 2 `GuestService/BranchdAuth`（9 条）与 `GuestRuntime/BranchPath`（5 条）。
- `Properties/`：跨模块系统总装定理（`PauseContinueSafety`、`ResumeLineageSafety`、`MaterialRetentionSafety`、`HostRuntimeSafety`、`Mode2BranchdIsolationSafety`、`SystemCompositionV9` 与 `EndToEndTcbEnvelope`）。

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
