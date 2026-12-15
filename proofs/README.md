# CertiBox 形式化验证工作区（`qedup` v1.0 四空间）

本目录承载 CertiBox 跨 9 个生产 Rust crate 的机器检查形式化证明（**253/253 `own_L3`**，**252/253 纯决策、精化与闭环可达性见证 `eff_L3`**，0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom` / 0 死绑定 `have _h`），涵盖 Mode 1 崩溃安全暂停/卸载/恢复（`LC-G1 ∧ LC-G2 ∧ LC-G3 ∧ LC-G4`、有界活性、跨层 `Promote` 零丢失与端到端真实抽取状态机滞步精化 + 闭环全生命周期可达性见证）以及 Mode 2 `branchd` 多分支隔离。使用根 [qedup.toml](../qedup.toml)（`schema_version = 2`，`rust_lean` + `pure_lean` 双栈）与独立 [lakefile.toml](lakefile.toml)，不破坏既有的 [SandboxModel/](../SandboxModel) 与历史 `verification/` 归档。

## 四空间结构

- `Models/`（`pure_lean`）：
  - `LifecycleKernel`（6 条 `L3:KernelProved`）：显式多 VM 列表 `activeVms : List Nat` 与数据摘要状态，证明 `LC-G1..G4` 与两条单步有界活性定理（`Pausing` 单步可退出、`Paused` 可恢复）；
  - `RestoreLineage`（3 条 `L3:KernelProved`）：单调血统模型及其与真实抽取 `SandproofProtocol` 类型的衔接定理。
- `Contracts/`（**12 条纯外部 OS/VMM/DB/加密原语 `@[qedup.boundary]` 类型化契约**，**0 条 Rust 代码占位边界**，零全局公理，**12/12 经 Lean 4 删除反证确认均为真实承重前提**）：
  - `HostExecution/ScContracts.lean`：收紧后的 Mode 1 外部执行原语边界 `S-C1..S-C6`（6 条）；
  - `HostExecution/Mode2Contracts.lean`：Mode 2 Linux namespace 与 Btrfs COW 子卷隔离原语边界（2 条）；
  - `CenterStore/RedisBoundary.lean`、`ControllerService/SqliteBoundary.lean`：Redis CAS/AOF/`flock`（3 条：`scripts::CAS`、`store::check_health`、`writer::WriterLease`）与 SQLite WAL ACID（1 条：`WorldTransaction::commit`）。
- `Units/`（`rust_lean`）：真实 Rust → Charon → Aeneas → Lean 4 抽取证明，强制 `Contract.lean` 与 `Proof/` 分离，覆盖 9 个生产 crate（共 222 条单元定理，所有关键单向规约已收紧为完备 `↔` 或全枚举分类，0 硬编码哑参调用）：
  - V1 `CenterCore`（31 条，含核心状态机校验与完整 `ValidityProof`）与 `CenterService/LifecycleDispatch`（14 条）；
  - V2 `CenterStore`（10 条）；
  - V3 `Protocol/Lifecycle`（14 条）；
  - V4 `ControllerCore`（58 条：含 `Maintenance`/`PauseContinue`/`Resume`/`PauseCommit`/`AccessGate`/`TerminalCleanup`/`StateMachine` 与跨层 `Promote` 7 条）；
  - V5/V8 `ControllerService`（44 条：含 `RestoreClaim`/`Retirement`/`FullCapture`/`InboxAdmission`/`DataDrain` 与 4 处 `DeltaBoxGuard`）；
  - V6 `SandboxRuntime`（36 条：`BundleIntegrity`、`RestoreLineage`、`StopIdentity`、`RetirementPlan`）；
  - Mode 2 `GuestService/BranchdAuth`（10 条）与 `GuestRuntime/BranchPath`（5 条）。
- `Properties/`（22 条跨模块系统总装、真实抽取状态机滞步精化与 TCB 包络定理：`PauseContinueSafety`、`ResumeLineageSafety`、`MaterialRetentionSafety`、`HostRuntimeSafety`、`Mode2BranchdIsolationSafety`、`SystemRefinement`、`SystemCompositionV9` 与 `EndToEndTcbEnvelope` 含零前提端到端全生命周期可达性见证 `V9EndToEndReachabilityWitness`）。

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
