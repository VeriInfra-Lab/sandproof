# VeriNest 形式化验证工作区（`qedup` v1.0 四空间）

本目录承载 VeriNest 跨 11 个生产 Rust crate 的机器检查形式化证明（当前 `integration` + Route B Phase 1 为 **408/408 `own_L3`**，**406/408 `eff_L3`**，仅 `EndToEndTcbEnvelope` 的 2 条端到端包络/可达性见证定理显式继承 12 条纯外部边界；0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom` / 0 死绑定 `have _h`），涵盖 Mode 1 崩溃安全暂停/卸载/恢复、冷启动盘点完备性、12 指令崩溃续跑路由、跨服务容量/观察一致性、调度器静止无空转、`TemplateSnapshotCreate` 与全新空壳预热池隔离（M2+B2）、跨层 `Promote` 与防 SyncJack 安全 Diff（M1）、`External` 透明桥接等价（`ExternalBridgeEquiv`，5 条定理 + `tools/check_external_tcb.py` 门禁，其中 `CaptureHandoff::commit` 与 `UnloadOutcome::continued` 按 Rust 源码逐字段/逐构造器证明等价），以及 Mode 2 `branchd` 多分支隔离。使用根 [qedup.toml](../qedup.toml)（`schema_version = 2`，`rust_lean` + `pure_lean` 双栈）与独立 [lakefile.toml](lakefile.toml)，不破坏既有的 [SandboxModel/](../SandboxModel) 与历史 `verification/` 归档。

> [!NOTE]
> Route B 审计整改进度、各里程碑最新钉住清单 SHA-256 与实机 KVM 证据以 [docs/proof-coverage.md](../docs/proof-coverage.md) 为单一权威台账。

## 四空间结构

- `Models/`（`pure_lean`）：`LifecycleKernel`（6 条）、`RestoreLineage`（3 条）。
- `Contracts/`（**12 条纯外部 OS/VMM/DB/加密原语 `@[qedup.boundary]` 类型化契约**，**0 条 Rust 代码占位边界**，零全局公理）：
  - `HostExecution/ScContracts.lean`：Mode 1 外部执行原语边界 `S-C1..S-C6`（6 条）；
  - `HostExecution/Mode2Contracts.lean`：Mode 2 Linux namespace 与 Btrfs COW 子卷隔离原语边界（2 条）；
  - `CenterStore/RedisBoundary.lean`、`ControllerService/SqliteBoundary.lean`：Redis CAS/AOF/`flock`（3 条）与 SQLite WAL ACID（1 条）。
- `Units/`（`rust_lean`）：真实 Rust → Charon → Aeneas → Lean 4 抽取证明，强制 `Contract.lean` 与 `Proof/` 分离，覆盖 11 个生产 crate：
  - V1 `CenterCore`、`CenterService/LifecycleDispatch`；
  - V2 `CenterStore`；
  - V3 `Protocol/Lifecycle`（含 M1 `Promote` 与 `PromoteDiff`）；
  - V4 `ControllerCore`（含 `StateMachine`/`Promote`/`WorkflowEffects`/`AccessGate` 等）；
  - V5/V8 `ControllerService`（含 `StartupInventory`/`CrashDispatch`/`DataDrain`/`LifecycleInbox`/`CoordinatorFlow` 等）；
  - V6 `SandboxRuntime`（含 `BundleIntegrity`/`RestoreLineage`/`StopIdentity`/`RetirementPlan` 含 `base_template_never_retired`/`TemplateRestore`）；
  - V9/宿主：`HostNode/Inventory`、`HostNode/PrewarmPool`（7 条，M2+B2 新增）、`HostService/Scheduler`（10 条）；
  - Mode 2 `GuestService/BranchdAuth` 与 `GuestRuntime/BranchPath`。
- `Properties/`：跨模块系统总装与精化（`PauseContinueSafety`、`ResumeLineageSafety`、`MaterialRetentionSafety`、`HostRuntimeSafety`、`Mode2BranchdIsolationSafety`、`CrossServiceLiveness`、`SystemRefinement`、`SystemCompositionV9` 与 `EndToEndTcbEnvelope`）。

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
