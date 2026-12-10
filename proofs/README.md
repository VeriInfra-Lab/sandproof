# Sandproof v0.3 最小验证内核（`qedup` v1.0 四空间）

本目录承载 v0.3 冻结期“暂停/卸载 → 管理服务崩溃重启 → 恢复不丢数据”（`LC-G1 ∧ LC-G2 ∧ LC-G3`）的新增证明与按需迁入切片，使用根 [qedup.toml](../qedup.toml)（`schema_version = 2`，`rust_lean` + `pure_lean` 双栈）与独立 [lakefile.toml](lakefile.toml)，不破坏既有的 [SandboxModel/](../SandboxModel) 与历史 `verification/` 资产。

## 四空间结构

- `Models/`（`pure_lean`）：顶层抽象生命周期模型 `LifecycleKernel` 与回收自金库 `#991` 的单调血统模型 `RestoreLineage`。
- `Contracts/`（`@[qedup.boundary]` Typeclass，零全局公理）：
  - `HostExecution/ScContracts.lean`：V6 外部执行边界 `S-C1..S-C6`；
  - `ControllerService/DeltaBoxNoOp.lean`：内核模式下 4 处 DeltaBox 回调 no-op 契约；
  - `CenterCore/Validity.lean`：方法 B 下 `CenterState::is_valid` / `allocate_session` 临时边界（`W3-3` 消解）；
  - `CenterStore/RedisBoundary.lean`、`ControllerService/SqliteBoundary.lean`：外部持久存储边界。
- `Units/`（`rust_lean`）：真实 Rust → Charon → Aeneas → Lean 4 抽取证明，按 crate 共享 `Extracted.<Crate>.Types`，强制 `Contract.lean` 与 `Proof/` 分离。
- `Properties/`：Wave 4 跨模块组合定理与顶层 `SystemCompositionV9.lean`。

## 在 `ning` 上运行验证

```bash
export PATH="$HOME/.elan/bin:$HOME/.local/bin:$HOME/.cargo/bin:/home/ning/sandproof-proof-337.eZkayQFZ/transfer/tool-binaries:$PATH"
export QEDUP_LEAN_LIB="/data2/qedup-bench/eval/sandproof-deps/qedup-lean-431"
export CARGO_HOME="/data2/qedup-bench/.cargo"

qedup sync --json
qedup check center_core --json
qedup check controller_core --json
qedup check lifecycle_kernel --json
qedup bounds --json
qedup verify --base origin/integration --json
```
