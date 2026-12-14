# 证明覆盖与剩余义务

[文档目录](README.md) · [验证设计](formal-verification-design.md) · [本地状态机](state-machine.md) · [证明流程](proof-workflow.md)

<a id="current-status"></a>
## 当前总览与最小验证内核基线（2026-12-14 · `main` `1bf5aa9d` / `v1.0-certibox-verified`）

本节是全仓证明适用状态与核心验证边界的**唯一当前总览**；下文所有历史章节均绑定各自记录的源码提交与输入，不得外推至最新 `main`。

目录迁移（PR #1303，`integration` `f9a94eec`）将 18 个 Rust crate 移入 `crates/{center,host,guest,shared}/`。`ning` `slot-1` 已对迁移后的 `f9a94eec` 完成冷态 `qedup verify --full --pin`，确认 **135/135 `own_L3`**（**134/134 `eff_L3`**、`gaps: []`、0 `sorry`/0 `admit`/0 `native_decide`/0 未登记 `axiom`）在新目录布局下全部 `checked` 通过并重钉清单 `ab4173915ecb0c0a203442b370761a6708f1c1b997dc7a303eed079af5c9d55c`；历史冻结 `verification/*inputs.sha256` 清单仍按各自登记的提交和原路径回放。

### 1. 基线快照（`main` `1bf5aa9d` / `v1.0-certibox-verified` · `integration` `f9a94eec`）

- **工程实测状态**：PR #1300 已将 CertiBox v1.0（含 Stage 2 135/135 `own_L3` 证明与 PR #1292 性能优化）晋升至 `main`（`1bf5aa9d`，tag `v1.0-certibox-verified`），通过 5/5 必需检查（`pr-title`、`pr-policy`、`harbor-inputs`、`sdk-contract`，以及 `msra` 受控 KVM `E2E / terminal-bench-ci`：DK01–DK06 6/6 且 `exact_cleanup: passed`，`polyglot-c-py` / `db-wal-recovery` 2/2 全部通过，官方 Go envd 门禁；未运行实验性 `rust_envd_acceptance`）。此后 `integration` 合入了 PR #1301（E2E supervisor 空阻塞态 fail-closed 自愈）与 PR #1303（`crates/{center,host,guest,shared}/` 工作区重构，`f9a94eec`）。
- **历史 Lean 资产洁净度**：全仓共有 816 份 `.lean` 与 964 份 `.lean.in`（6,422 条定理/引理），**0 `sorry`、0 `admit` 策略、0 活跃自定义 `axiom`**（仅 13 份未导入的 Aeneas `*_Template.lean` 保留原始模板占位）。历史 Open PR 的 18 个零 `sorry` 叶子证明分支（664 份唯一文件）已完整归档至远端分支 `archive/proof-vault-20261208`。
- **历史 `.sha256` 清单漂移现状**：47 份顶层 `verification/*inputs.sha256` 中仅 **3 份匹配当前 `main`**（`acceptance-inputs`、`data-drain-inputs`、`first-chain-inputs`），**44 份因后续产品/DeltaBox 改动与宽工作区闭包而漂移**（其中 6 份零生产 Rust 漂移，9 份仅 1–2 个生产 `.rs` 变化；3 份清单仍引用已删除的 `controller-service/src/controller/internal_inbox/{validation.rs,tests/validation.rs}`）。在重新验收前，旧定理只适用于各自原登记提交，不自动背书当前 `main`。
- **DeltaBox 与未验证外壳**：DeltaBox 整根检查点 / 热分支 / 历史 Fork 路径（约 3.9 万行 Rust）属于**已实测、未形式化验证的扩展层**，不宣称已在 Lean 证明。

### 2. v0.3 最小验证内核覆盖与 8 周收敛目标

本轮聚焦“暂停/卸载 → 管理服务崩溃重启 → 恢复不丢用户数据”（`LC-G1` + `LC-G2` + `LC-G3`），实行**老证明冻结不动、新证明与按需切片渐进迁入 `qedup` v1.0** 的策略：

| 模块 | 当前 `main` 真实证明状态 | v0.3（8 周）收敛定位 |
|---|---|---|
| **V0** 底座与边界（#632） | 已有大量底座与边界合同（多份绑定历史提交，存在宽清单漂移） | `status:deferred`（仅按需支持内核调用） |
| **V1** `sandbox-center-core`（#633） | **Wave 3 + Stage A 已收口（30 条 `L3:KernelProved`）**：`next_lifecycle_version`（3 条，W0-1 `#1264`）、`Leaf` 重放幂等/冲突/`running_incarnation`/`StateLost` 占优/`Unload` 相位投影/`normalized_renewal_end` 防溢出夹紧（6 条，W3-1 `#1273`）、`Transitions` unload/resume/terminal 观测与 `StateLost` 不可逆守卫（7 条，W3-2 `#1274`）、`ValidityProof` 容量边界/高水位防溢出/分配前置/单调编号预留 + 节点/租户/状态门禁/配额/候选节点就绪与空选错误分类（14 条，W3-3 + Stage A）；旧 `.unmodeled` `CenterCore/Validity.lean` 已退役删除 | **核心 P0（已收口并接入 V9 总装）**：0 公理 `proofs/External/SandproofCenterCore/` |
| **V2** `sandbox-center-store`（#634） | **Wave 3 核心已收口（10 条 `L3:KernelProved`）**：`Ledger` `BoundedWriter` 防溢出/帧长边界/编码前置/写围栏拒绝/CAS 未知响应必升围栏/普通错误不清围栏（6 条，W3-4 `#1276`）、`Authority` attach/commit 门禁/重放必耐久 `ReaffirmOnly`/`recover` 三步全过才解围栏（4 条，W3-5 `#1277`）；已登记 `RedisBoundary` 外部契约 | **核心 P0（已收口并接入 V9 总装）**：0 外部依赖纯 Lean 抽取 |
| **V3** 协议与收件（#635） | 资产最厚（3,400+ 定理 + 金库 `#1229`/`#1148`/`#1128`）；W0-1 已回收金库 `#991` 单调血统模型至 `proofs/Models/RestoreLineage.lean`，W2-4（#1272）已收口 `InboxAdmission` 3 条 `L3:KernelProved` 性质并接入 V9 | **核心 P0（已收口并接入 V9 总装）** |
| **V4** `controller-core`（#636） | **Wave 1 + Stage 2 + Stage A 已收口（33 条 `L3:KernelProved`）**：`reduce_slot`（8 条，W0-1/W1-3）、`PauseContinue` 失败保活与 M1 对照（4 条，W1-1 `#1265`）、`Resume` 准入与 `begin_resume`（5 条，W1-2 `#1266`）、`PauseCommit` `CaptureHandoff`/`commit_snapshot`/`stop_vm` 停机许可守卫（5 条，W1-4 `#1268`）、`AccessGate`（2 条，Stage 2）、`TerminalCleanup` `validate_terminal_cleanup` 记录/围栏守卫 + `QuiescenceCertificate` 静默证书 + `terminal_ledger`（9 条，Stage A） | **头号 P0（已收口并接入 V9 总装，0 遗留纯决策缺口）** |
| **V5** `controller-service`（#637） | **Wave 2 + Stage 2 + Stage A 已收口（37 条 `L3:KernelProved`）**：`RestoreClaim` 写一次激活屏障 / 重载禁令 / 退役互斥（6 条，W2-1 `#1269`）、`Retirement` release 完备性 / witness 写一次 / Settled 不可变 / M3 pin 闭包门禁 / `SuccessorAdopted`（6 条，W2-2 `#1270`）、`FullCapture` 非终态停机保护 / CaptureEnd 后禁令 / unloaded 门禁（4 条，W2-3 `#1271`）、`InboxAdmission` Resume 永不续期 lifetime / 过期拒绝（3 条，W2-4 `#1272`）、`DataDrain`（9 条，Stage 2）、`DeltaBoxGuard` 4 处 DeltaBox 回调内核态无副作用与活跃态防绕过证明（9 条，Stage A）；旧 `.manual` `DeltaBoxNoOp.lean` 已退役删除，仅保留 `SqliteBoundary` 外部契约 | **核心 P0（已收口并接入 V9 总装）**：0 `.manual` Rust 占位 + 0 公理 `proofs/External/SandproofControllerService/` |
| **V6** 宿主与执行（#638） | **Stage 2 P0-1 已收口（+24 条 `L3:KernelProved`，接入 V9 总装）**：`BundleIntegrity`（9 条：symlink/hardlink/owner/mode/长度/manifest/live handoff/TOCTOU/cache epoch 与 4 MiB 稀疏 Merkle chunk 不溢出）、`RestoreLineage`（9 条：`RestoreIntent`/diff_parent 血统/paused-only 加载/单次激活/`Full`↔`Diff` 捕获隔离）、`StopIdentity`（5 条：`(pid, start_time_ticks, boot_id)` 防 PID 复用停机守卫）、`HostRuntimeSafety`（1 条总装）；`proofs/Contracts/HostExecution/ScContracts.lean` 中 `S-C2`/`S-C4` 重言式占位壳已收紧为非重言式内核/FS/加密原语契约 | **核心 P0（Rust 决策层已 L3 证明，0 外部公理；Linux/Firecracker/FS/SHA-256 原语保留为收紧后的显式 TCB 边界 + KVM 实测）** |
| **V7 / V8** 公开 API / 数据网关（#639/#640） | **Stage 2 P0-2 并发写入排空与 `Unload` 前置门禁已收口（+11 条 `L3:KernelProved`，接入 `PauseContinueSafety` / `LC-G1`）**：`DataDrain`（9 条：`DataLease` 引用计数/`local_routes_dropped`/Pin 排空/卸载撤销判定/续期撤销守卫/Freeze 前置排空门禁/分支访问拒绝）、`AccessGate`（2 条：`controller-core` `handle_file_write` 仅允许 `Running` 且活跃写入拒绝非 `Running`）；V7 HTTP 壳与全异步传输仍延后 | **V8 排空门禁已收口并接入 `LC-G1`；V7 HTTP 壳与全异步网关保持延后** |
| **Mode 2** `sandproof-branchd` 隔离 | **Stage 2 P1 已收口（+15 条 `L3:KernelProved`，接入 `SystemCompositionV9` 总装）**：`BranchdAuth`（9 条：已销毁/注销分支全路由无条件 401 + `close=true`、Protected/`/init` Token 门禁、单 header + 语法 + 常量时间摘要门禁、`branch_id`/`keeper_pid` 校验、跨分支 PID 信号隔离）、`BranchPath`（5 条：深度 0 `..` 越权拦截、深度步进无溢出、symlink 40 跳环路拒绝与绝对链接重锚定至分支根、路径长度/NUL 与 `/proc/<pid>/root` 三段校验）、`Mode2BranchdIsolationSafety`（1 条总装） | **P1 加分项已收口（Mode 2 纯 Rust 鉴权与路径隔离决策层 0 外部公理 L3 证明；Btrfs/namespace syscall 仍依赖内核与实测）** |
| **V9** 系统组合与精化（#641） | **Wave 4 + Stage 2 + Stage A 总装与精化已收口（全仓 `qedup` 共 **168/168 `own_L3`**，**167/167 纯核心与精化 `eff_L3`**）**：`PauseContinueSafety`、`ResumeLineageSafety`、`MaterialRetentionSafety`、`HostRuntimeSafety`、`Mode2BranchdIsolationSafety`、**`SystemRefinement`**（真实已抽 Rust 状态 `ConcreteWorld → KernelState` 抽象投影 + 单步滞步模拟 + 崩溃重启滞步 + 多步轨迹安全 `ConcreteCoreStar → KernelSafe`，3 条纯 `eff_L3`）、`SystemCompositionV9`（含 `V9CenterValiditySafety`、`V9DeltaBoxAndCleanupSafety`、`V9SystemCompositionMaster`，均纯 `eff_L3`，0 未解边界）、`EndToEndTcbEnvelope`（端到端精化轨迹包络，仅显式暴露 **12 条纯外部 OS/VMM/DB/加密原语**：Mode 1 10 条 + Mode 2 2 条，**0 条 Rust 占位边界**） | **已收口（Mode 1 崩溃恢复不丢数据 + Mode 2 多分支隔离核心决策层与状态机精化 L3 完整证明；端到端运行仅以 12 条纯外部原语契约 + `msra` KVM E2E 验收为前提）** |

#### W0-1（#1264）`qedup` v1.0 四空间首批落地记录（`ning` 实测冷启动 L3 通过）

- **配置与目录**：根 [qedup.toml](../qedup.toml) 升级为 `schema_version = 2`（`rust_lean` + `pure_lean` 双栈），新增 [proofs/README.md](../proofs/README.md) 与独立 [proofs/lakefile.toml](../proofs/lakefile.toml)，退役原旧版 12 行试点 `verification/qedup/`，不改动根 `lakefile.toml` 与既有的 `SandboxModel/`。
- **已通过冷启动 L3 内核审计的 11 条性质**（0 `sorry`、0 全局 `axiom`、0 未登记公理）：
  - `model:lifecycle_kernel`（`proofs/Models/LifecycleKernel.lean`）：`LC_G1_StateContinuity`、`LC_G2_UniqueExecution`、`LC_G3_SafeMaterialRetention`；
  - `model:restore_lineage`（`proofs/Models/RestoreLineage.lean`，回收自金库 `#991`）：`RestoreLineageMonotone`、`RestoreLineageUnique`；
  - `unit:center_core`（`proofs/Units/CenterCore/`，抽取自 `sandproof_center_core::lifecycle::next_lifecycle_version`）：`next_lifecycle_version_stale`、`next_lifecycle_version_exhausted`、`next_lifecycle_version_increments`；
  - `unit:controller_core`（`proofs/Units/ControllerCore/`，抽取自 `sandbox_controller_core::maintenance::slots::reduce_slot`）：`slots_bind_requires_free`、`slots_bind_rejects_stale_vm`、`slots_confirm_requires_releasing`。
- **已显式登记的 16 条 `@[qedup.boundary]` 契约**（`proofs/Contracts/`）：V6 `S-C1..S-C6`（6 条）、DeltaBox 内核模式 no-op（4 条）、V1 方法 B `is_valid`/`allocate_session`（2 条）、V2 Redis 边界（3 条）、V5 SQLite 边界（1 条）。上述边界在 `qedup bounds` 透明可见。

#### Wave 1–4（`#1265`–`#1280`）单元与 V9 跨模块总装 L3 进展（`ning` 全量冷态审计通过，共 **85/85 `own_L3`**，**84/84 纯控制面 `eff_L3`**）

- **Wave 1（V4 `controller-core`，PR #1282 / #1283，+19 条 `L3:KernelProved`）**：`Maintenance`（5 条）、`PauseContinue`（4 条）、`Resume`（5 条）、`PauseCommit`（5 条）。
- **Wave 2（V5 `controller-service`，PR #1284，W2-1~W2-4 `#1269`–`#1272`，+19 条 `L3:KernelProved`）**：
  - 6 处保行为 Rust 纯决策微拆分，4 个并行单元证明：`RestoreClaim`（6 条）、`Retirement`（6 条）、`FullCapture`（4 条）、`InboxAdmission`（3 条），0 公理 `proofs/External/SandproofControllerService/`。
- **Wave 3（V1 `sandbox-center-core` + V2 `sandbox-center-store`，PR #1285，W3-1~W3-5 `#1273`–`#1277`，+27 条 `L3:KernelProved`）**：
  - 10 处保行为 Rust 纯决策微拆分（`center-core` 6 文件 + `center-store` 4 文件），`check-v03-core.sh` 全 5 核 crate 测试通过；
  - 0 公理外部定义：`proofs/External/SandproofCenterCore/{TypesExternal,FunsExternal}.lean`（`center-store` 零外部依赖）；
  - 5 个并行单元证明：`CenterCore/Leaf`（6 条）、`CenterCore/Transitions`（7 条）、`CenterCore/ValidityProof`（4 条）、`CenterStore/Ledger`（6 条）、`CenterStore/Authority`（4 条）。
- **Wave 4（V9 跨模块系统组合，PR #1286，W4-1~W4-3 `#1278`–`#1280`，+9 条 `L3:KernelProved`）**：
  - **跨 crate 零碰撞组合与外部 DAG 去重**：4 个核心 crate（`SandboxControllerCore`、`SandproofControllerService`、`SandproofCenterCore`、`SandproofCenterStore`）联合导入同一 Lean 4 证明模块，0 公理、0 冲突；
  - **W2/W3 调用点等价审计**：复核全部 16 处 Rust 保行为微拆分，发现并修复 `controller-service/src/controller/lifecycle_inbox/source_work/retirement/closure.rs` 中 2 处 `?` 短路求值顺序偏差（未修改已证纯函数，`check-v03-core.sh` 5 核 crate 全绿）；
  - **5 份 V9 顶层系统组合证明（`proofs/Properties/`）**：
    - `PauseContinueSafety.lean`（W4-1 `#1278`）：`V9PauseContinueSafety`（`LC-G1`）、`V9CounterexampleM1Rejected`；
    - `ResumeLineageSafety.lean`（W4-1 `#1278`）：`V9ResumeLineageSafety`（`LC-G2`）、`V9CounterexampleM2Rejected`；
    - `MaterialRetentionSafety.lean`（W4-2 `#1279`）：`V9MaterialRetentionSafety`（`LC-G3`）、`V9CounterexampleM3Rejected`、`V9LcG4HistoricalUnloadPreservesActiveConnection`（`#1122`）；
    - `SystemCompositionV9.lean`（W4-3 `#1280`）：`V9SystemCompositionMaster`（`own_L3` / `eff_L3`，0 未解边界）；
    - `EndToEndTcbEnvelope.lean`（W4-3 `#1280`）：`V9EndToEndWithTcbBoundaries`（`own_L3` / `eff_L0`，显式暴露全部 14 条外部 TCB 边界：V6 `S-C1..S-C6` 6 条 + `DeltaBoxNoOp` 4 条 + `RedisBoundary` 3 条 + `SqliteBoundary` 1 条）；
  - **全量冷态审计结论**：`ning` `slot-1`（`qedup` `b5d5e1e`）对干净候选 `e5656bac`（PR #1286 合入 `integration` `6e2bf793`）执行 `qedup verify --full --pin`（含 Tier-0 Rust 边界测试 `sandproof-center-core/lib`、`sandproof-center-store/lib`、`sandproof-controller-service/lib`）**24/24 单元全部 `checked` 通过**、`gaps: []`，钉住清单 `b37ab8165bab1ee391abe3de528287b376e0cc536327d40b3f0debee8c98f4ec`；`qedup bounds` 为 **85/85 `own_L3`**（**84/84 纯控制面 `eff_L3`**，0 `sorry`、0 `admit`、0 `native_decide`、0 未登记 `axiom`）。上述结果证明的是 v0.3 最小验证内核的同步控制面决策与跨模块状态机组合，完整部署系统仍依赖 14 条显式 TCB 边界契约与 `msra` 受控 KVM E2E 验收。

#### PR #1292 合入后两阶段验证闭环（`integration` `feb745a5` → Stage 2 收口，全仓共 **135/135 `own_L3`**，**134/134 `eff_L3`**）

严格使用 `qedup` v1.0（`b5d5e1e`），**零回退** PR #1292 性能优化热路径（Mode 1 稀疏 Merkle4M / `syncfs` / TemplateSnapshotCreate+UFFD 与 Mode 2 零内核补丁 Btrfs + `sandproof-branchd`），仅对纯 Rust 决策逻辑做保行为微拆分（所有新抽取 crate 均 **0 外部公理**、无需 `FunsExternal.lean`）：

- **阶段 1（Post-PR #1292 基线刷新与重钉，`feb745a5`）**：
  - 在 `ning` `slot-1` 对合并 PR #1292 后的干净 `integration`（`feb745a5329fd793c11261df0699e1034cba51e8`）执行全量冷态 `qedup verify --full --pin`，确认原 **85/85 `own_L3`（84/84 `eff_L3`）** 全部 `checked`、`gaps: []`，刷新钉住清单 `3fa06cc175b417b36092a57bf9ea0b318b4caf5d110f3e432b1390fd481eecc4`。
- **阶段 2 / P0-1（V6 `sandbox-runtime` 三段纯校验 + 收紧 `S-C2`/`S-C4`，`262f9e23`，+24 条 `L3:KernelProved`）**：
  - 保行为微拆分 `sandbox-runtime/src/{snapshot_policy,snapshot_store,snapshot_store/merkle,snapshot_bundle,snapshot_restore,snapshot_diff,helper_gate,original_stop,linux}.rs`（0 外部公理；`cargo clippy -p sandbox-runtime --lib -- -D warnings` 0 警告；`merkle::tests` + `original_stop::tests` + `helper_gate::tests` 37/37 通过，含 10 GiB 稀疏 Merkle4M 性能单测）；
  - 3 组新单元 + 1 份组合性质：`BundleIntegrity`（9 条）、`RestoreLineage`（9 条）、`StopIdentity`（5 条）、`HostRuntimeSafety`（1 条，已接入 `SystemCompositionV9`）；
  - 替换 `proofs/Contracts/HostExecution/ScContracts.lean` 中 `S-C2`/`S-C4` 重言式占位壳为非重言式内核/FS/加密原语契约；
  - `ning` `slot-1` 验证 `check-v03-core.sh`（5 核 crate 全绿）+ `qedup verify --pin` 通过，钉住清单 `fc37e2688567cc74d353286523ddb3972aaae4d1bf5aee0e21c966845d0e85de`（**109/109 `own_L3`、108/108 `eff_L3`**）。
- **阶段 2 / P0-2（V8 并发写入排空与 `Unload` 前置门禁，`53d2e75b`，+11 条 `L3:KernelProved`）**：
  - 保行为微拆分 `controller-service/src/application/{data_drain,coordinator/{branching,checkpoint_sdk_data,lifecycle_intent,lifecycle_unload,execution,data_access}}.rs`（`controller-core` `auxiliary::handle_file_write` 零改动直接抽取）；
  - 2 组新单元：`ControllerService/DataDrain`（9 条）、`ControllerCore/AccessGate`（2 条），全部接入 `proofs/Properties/PauseContinueSafety.lean`（`LC-G1`），形式化证明一旦 `Unload` 接纳，在所有在途数据租约排空且写路由关闭前绝不进入 Freeze/Capture；
  - `ning` `slot-1` 验证 `check-v03-core.sh`（5 核 crate 全绿，含 `controller-service` 485/485）+ `qedup verify --pin` 通过，钉住清单 `252ac80da3677bd70871b1d4c3496c8f024d00db0ced2f59a68fa1b9fa517e65`（**120/120 `own_L3`、119/119 `eff_L3`**）。
- **阶段 2 / P1（Mode 2 `sandproof-branchd` 多分支隔离，`6500aa97`，+15 条 `L3:KernelProved`）**：
  - 保行为微拆分 `sandbox-guest-service/src/branchd/{registry,http_plane}.rs` 与 `sandbox-guest-runtime/src/branch_ns.rs`（保留 `subtle::ConstantTimeEq`，0 外部公理；`clippy -D warnings` 0 警告；`branch_ns` 3/3、`branchd` 5/5 单测通过）；
  - 2 组新单元 + 1 份组合性质：`GuestService/BranchdAuth`（9 条）、`GuestRuntime/BranchPath`（5 条）、`Mode2BranchdIsolationSafety`（1 条，已接入 `SystemCompositionV9` 形成“Mode 1 崩溃恢复不丢数据 + Mode 2 多分支隔离”统一 `L3:KernelProved` 主定理）；
  - **最终全量冷态审计结论**：`ning` `slot-1` 对干净提交 `6500aa97f89bbcd9a7cf56329242861d226e2d49`（PR #1293 合入 `integration` `a485716741a8cb9bf67da1e4feabc4cdf437795e`）执行 `check-v03-core.sh`（5 核 crate 全绿）、`sandbox-runtime`/`sandproof-guest-runtime`/`sandproof-guest-service` clippy 与定向单测全绿、以及冷态 `qedup verify --full --pin --base origin/integration`：**全部单元 `checked` 通过、`gaps: []`、`bad units: []`**，冷态钉住清单 `031d6f6d9a96309b21593e000a92cf34736b3868e479bccc5341c3b427fd160c`（合入 `integration` `a4857167` 钉住清单 `e62ca232ad5e2b4aaa980ff23519b4389beb00839c360a463bd574ab7f95938d`）；`qedup bounds` 为 **135/135 `own_L3`**（**134/134 `eff_L3`**，0 `sorry`、0 `admit`、0 `native_decide`、0 未登记 `axiom`）。上述结果证明的是跨 7 个 Rust crate 的纯控制面、宿主校验、并发写排空与 `branchd` 隔离决策层；Linux 内核、Firecracker、Btrfs/namespace syscall、SHA-256/SHA-512 密码原语与 Redis/SQLite 存储仍作为 14 条显式 TCB 边界契约与 KVM E2E 验收前提。
  - **实机 KVM 故障组回归**：`msra` 上对 `ba361097b1eb8b8fffd0f736f0186364a7c6e4c0`（PR #1297 接入 5000ms 默认 Redis 超时后）执行 `center_host_faults.py`：**DK01–DK06 6/6 全部 `pass` 且 `exact_cleanup: passed`**（`execution_manifest_sha256: b6ae34b62c3620007edfabd1e664b8e276f7e5ef4f2735c951d9e61dfea46589`）；PR #1300 晋升 `main`（`1bf5aa9d` / `v1.0-certibox-verified`）时 `msra` `E2E / terminal-bench-ci` 同样 6/6 + 2/2 全部通过。

#### 目录重构后冷态全量重钉与 `sandproof-node` Clippy 修复（PR #1303 · `integration` `f9a94eec`）

- **冷态全量重钉（`f9a94eecc7924d4e975970955b0acfee50869b8a`）**：`ning` `slot-1`（`qedup` `b5d5e1e`）对合入 PR #1303 后的 `integration` HEAD 执行 `qedup sync` + `qedup verify --full --pin --base origin/main`：自动发现新路径 `crates/{center,host,guest,shared}/` 下的 7 个被抽 crate（`units: 667`、`props: 135`、`boundaries: 16`、`diags: []`、`gaps: []`），全量冷态审计 `passed`，重钉清单 `ab4173915ecb0c0a203442b370761a6708f1c1b997dc7a303eed079af5c9d55c`；`qedup bounds` 保持 **135/135 `own_L3`**（**134/134 `eff_L3`**，0 `sorry`、0 `admit`、0 `native_decide`、0 未登记 `axiom`）。
- **`sandproof-node --lib` Clippy 特性门禁修复（PR #1304，`integration` `e78a66ad`）**：将纯 2 字段 `RestoreSdkAssignment` 移入 `crates/host/controller/service/src/application/host.rs`（`host-artifacts` 门禁下零新增 SQLite 依赖）并移除 `WorkRecovery::observe_checkpoint_lifecycle_activation` 上多余的 `#[cfg(feature = "durable")]`，同时更新 `proofs/Properties/Mode2BranchdIsolationSafety.lean` 注释中的 crate 路径；不修改任何已抽取的纯验证函数。`ning` 上 `cargo fmt --all -- --check`、`clippy --offline --locked -p sandproof-node --lib -- -D warnings`、`clippy --workspace --lib --offline --locked -- -D warnings` 与 `scripts/check-v03-core.sh` 全部通过；合入后 `e78a66ad` 在 `ning` `slot-1` 上通过 `qedup verify --pin --base origin/main`（清单 `243f6bf0e005f4f954b42fddf65f74347960feea4d4e1dca8925aad643e88e37`）。

#### Stage A：TCB 瘦身与端到端状态机精化闭环（**168/168 `own_L3`**，**167/167 `eff_L3`**，0 条 Rust 占位边界）

在 `integration` `e78a66ad` 之上分 4 路并行推进，消除全部 6 条 Rust 代码占位边界并补齐从真实抽取 Rust 函数到抽象 `LifecycleKernel` 的状态机滞步精化证明（+33 条 `L3:KernelProved`，0 `sorry` / 0 `admit` / 0 `native_decide` / 0 新增外部公理）：

1. **消灭全部 4 条 `.manual` `DeltaBoxNoOp` 边界（+9 条 `L3:KernelProved`）**：
   - 新增纯决策模块 `crates/host/controller/service/src/controller/deltabox_guard.rs` 并无副作用接入 `recording.rs`、`window.rs`、`native_retirement.rs`、`bounded.rs` 全部 4 处 DeltaBox 回调点；
   - 新增 `proofs/Units/ControllerService/DeltaBoxGuard/`，证明 Mode 1 内核态（DeltaBox 扩展未注册/无活跃句柄）下 4 处回调确定性返回 `NoOp`，且活跃 DeltaBox 保护不被静默绕过；彻底删除 `proofs/Contracts/ControllerService/DeltaBoxNoOp.lean`。
2. **消灭 2 条 `.unmodeled` `CenterCore/Validity.lean` 边界（+10 条 `L3:KernelProved`）**：
   - 在 `crates/center/core/src/{validation,decision}.rs` 保行为拆出节点/租户条目校验、整机状态门禁、平台/租户配额强制、候选节点就绪/可用资格与空选错误分类纯函数；
   - 扩展 `proofs/Units/CenterCore/ValidityProof/` 至 14 条 `L3:KernelProved` 性质；彻底删除旧 `.unmodeled` 文件 `proofs/Contracts/CenterCore/Validity.lean`。
3. **补齐 V4 `validate_terminal_cleanup` 最后缺口 + Mode 2 显式内核原语透明化（+9 条 `L3:KernelProved` + 2 条外部原语契约）**：
   - 在 `crates/host/controller/core/src/maintenance/retirement.rs` 保行为拆出终态记录清理、终态围栏关闭、`QuiescenceCertificate` 静默证书核验并开放 `terminal_ledger`，新增 `proofs/Units/ControllerCore/TerminalCleanup/`（9 条 `L3:KernelProved`）；
   - 新增 `proofs/Contracts/HostExecution/Mode2Contracts.lean` 显式登记 Mode 2 的 2 条 Linux namespace 与 Btrfs COW 子卷外部内核原语。
4. **端到端状态机滞步精化与多步轨迹安全（+5 条 `L3:KernelProved`：`SystemRefinement` 3 条 + `SystemCompositionV9` 2 条子组合）**：
   - 新增独立目录模块 `proofs/Properties/SystemRefinement/Contract.lean`：组合跨 crate 真实抽取 Rust 类型定义 `ConcreteWorld`、抽象投影 `abstractState : ConcreteWorld → KernelState`、跨模块不变式 `ConcreteInv`、由真实抽取 Rust 守卫驱动的 `ConcreteCoreStep`（含 `crashRestartRecovery` 滞步）与多步闭包 `ConcreteCoreStar`，证明 `v9_refinement_abstraction_sound`、`v9_refinement_core_step_simulates_kernel` 与 `v9_refinement_core_trace_safety`（全部纯 `eff_L3`、0 未解边界）；
   - 升级 `proofs/Properties/EndToEndTcbEnvelope.lean`：将 `ConcreteTcbStep` / `ConcreteTcbStar` 与 Mode 2 跨分支隔离定理绑定至**仅剩 12 条纯外部 OS/VMM/DB/加密原语**（Mode 1 10 条 + Mode 2 2 条，0 条 Rust 占位边界）。
- **验证与回归证据（`ning` `slot-1`）**：`cargo fmt --all -- --check`、`clippy --workspace --lib --offline --locked -- -D warnings`（全 18 crate 0 错 0 警告）、`clippy -p sandproof-node --lib -- -D warnings`、`umask 077 && bash scripts/check-v03-core.sh`（5 核 crate 全绿，含 `controller-core` 211/211、`controller-service` 488/488、`protocol` 21/21、文档 179/179）以及 `qedup sync` + `qedup verify` + `qedup bounds` 全部通过（**168/168 `own_L3`**、**167/167 `eff_L3`**、12 条纯外部原语边界、0 缺口）。

---


### 3. 历史切片与过程覆盖流水

`2026-12-08` 之前按 PR / 切片记录的全部历史证明与实机证据完整保留在 [历史证明覆盖流水](proof-coverage-history.md)（只读历史记录，各自绑定原提交与输入，不自动背书当前 `main`）。
