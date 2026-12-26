# 证明覆盖与剩余义务

[文档目录](README.md) · [验证设计](formal-verification-design.md) · [本地状态机](state-machine.md) · [证明流程](proof-workflow.md)

<a id="current-status"></a>
## 当前总览与最小验证内核基线（2026-12-26 · VeriNest · `main` `e9b221c5` → `v1.3-verinest-verified` 候选）

本节是 VeriNest 全仓证明适用状态与核心验证边界的**唯一当前总览**；下文所有历史章节（含原 `v1.0`/`v1.1`/`v1.2` 历史标签名与提交哈希）均绑定各自记录的源码提交与输入，不得外推至最新 `main`。

PR #1342 已将 `integration` `41e87c4631ed0925232055a3abc1863209fe4edd`（等价树 `73ae5a7a`，含 PR #1333–#1341）以合并提交晋升至 `main`（`e9b221c5135349d9cdc6e5841019d5f2d0a8a698`，通过 5/5 必选门禁含 `msra` 真机 KVM `E2E / terminal-bench-ci` Check Run `160402704059`）。`ning` `slot-1` 已对 `73ae5a7a` 完成 `qedup verify --full --pin --jobs 8`（`status: passed`、`gaps: []`、`48/48` 单元通过，耗时 421s），钉住清单 **`1e9e36e01a242d47c28713f35ab2437d6cf44a3fe9ad56e83b9c28b7ace33fd1`**；`qedup bounds` 为 **385/385 `own_L3`**（**383/385 `eff_L3`**，跨 **11** 个被验 Rust crate 抽取 **657** 个真实函数 / **31,897** 行抽取 Lean，手写 **96** 份 Lean / **33,684** 行，0 `sorry`/0 `admit`/0 `native_decide`/0 未登记 `axiom`/0 死绑定 `have _h`/0 条 Rust 占位边界），显式保留 **12 条经删除反证确认承重的纯外部原语 TCB 边界**。推送后 `Rust CI`（Run `51886292768`）检出 PR #1338 在 `recovery.rs` / `crash_dispatch.rs` 中引入的 3 项 `-p sandproof-api --test managed_port` 回归，本修复 PR 已恢复两阶段 `reclaim → observe` 顺序并补齐 `PrepareVm` 在终态 `Destroyed` 下的 `ObserveOnly` 分支与 `CrashDispatch` 规约（同步更新 `tools/ci_image_pins.json` 至 `actions/runner v2.339.1` 并加固 `regression_iron_triangle.rs` 单拍驱动重试）。历史冻结 `verification/*inputs.sha256` 清单仍按各自登记的提交和原路径回放。

### 1. 基线快照（`main` `e9b221c5` · 11 个被验 Crate / **385/385 `own_L3`**）

- **工程实测状态**：PR #1342（`main` `e9b221c5`）通过 **5/5 必选门禁**：`pr-title`、`pr-policy`、`harbor-inputs`、`sdk-contract` 以及 `msra` 受控真机 KVM `E2E / terminal-bench-ci`（Check Run `160402704059`，耗时 24m22s：强制真机故障注入组 `DK01–DK06` + 预打包 CI 变体 `terminal-bench@2.0` `polyglot-c-py` / `db-wal-recovery` **2/2 `passed`**，非原题全量/付费模型验收）。`Rust CI [push] main`（Run `51886292768`）检出 3 项 `managed_port` 回归（PR #1338 引入），已在本修复 PR 中根治并需随新一轮晋升在 `main` 跑绿后打标 `v1.3-verinest-verified`。上一里程碑为 `v1.2-verinest-verified`（`69c2b346`，PR #1332，9 crate / 322/322 `own_L3`）、`v1.2-certibox-verified`（`5c8a0770`，PR #1327）、`v1.1-certibox-verified`（`4fb8a537`，PR #1318）与 `v1.0-certibox-verified`（`1bf5aa9d`，PR #1300）。
- **历史 Lean 资产洁净度**：全仓共有 816 份 `.lean` 与 964 份 `.lean.in`（6,422 条定理/引理），**0 `sorry`、0 `admit` 策略、0 活跃自定义 `axiom`**（仅 13 份未导入的 Aeneas `*_Template.lean` 保留原始模板占位）。历史 Open PR 的 18 个零 `sorry` 叶子证明分支（664 份唯一文件）已完整归档至远端分支 `archive/proof-vault-20261208`。
- **历史 `.sha256` 清单漂移现状**：47 份顶层 `verification/*inputs.sha256` 中仅 **3 份匹配当前 `main`**（`acceptance-inputs`、`data-drain-inputs`、`first-chain-inputs`），**44 份因后续产品/DeltaBox 改动与宽工作区闭包而漂移**（其中 6 份零生产 Rust 漂移，9 份仅 1–2 个生产 `.rs` 变化；3 份清单仍引用已删除的 `controller-service/src/controller/internal_inbox/{validation.rs,tests/validation.rs}`）。在重新验收前，旧定理只适用于各自原登记提交，不自动背书当前 `main`。
- **DeltaBox 与未验证外壳**：DeltaBox 整根检查点 / 热分支 / 历史 Fork 路径（约 3.9 万行 Rust）属于**已实测、未形式化验证的扩展层**，不宣称已在 Lean 证明。

### 2. v0.3 最小验证内核覆盖与 8 周收敛目标

本轮聚焦“暂停/卸载 → 管理服务崩溃重启 → 恢复不丢用户数据”（`LC-G1` + `LC-G2` + `LC-G3`），实行**老证明冻结不动、新证明与按需切片渐进迁入 `qedup` v1.0** 的策略：

| 模块 | 当前 `main` 真实证明状态 | v0.3（8 周）收敛定位 |
|---|---|---|
| **V0** 底座与边界（#632） | 已有大量底座与边界合同（多份绑定历史提交，存在宽清单漂移） | `status:deferred`（仅按需支持内核调用） |
| **V1** `sandbox-center-core` & `center-service`（#633） | **Wave 3 + Stage A/B/C + Wave 1 规约收紧已收口（`main` `5c8a0770` 59 条 `L3:KernelProved`；`integration` PR #1339 新增 1 条至 60 条）**：`CenterCore` 45 条（`integration` +1 `permits_followup_operation_slot_exact` = 46 条：`next_lifecycle_version` 3 + `Leaf` 6 + `Transitions` 8 + `ValidityProof` 14 + **`LifecycleState` 14→15**）+ `CenterService/LifecycleDispatch` 14 条 | **核心 P0（已收口并接入 V9 总装）**：`CenterCore` 0 公理外部定义、`CenterService` 0 外部依赖 |
| **V2** `sandbox-center-store`（#634） | **Wave 3 核心已收口（10 条 `L3:KernelProved`）**：`Ledger` `BoundedWriter` 防溢出/帧长边界/编码前置/写围栏拒绝/CAS 全响应分类/围栏迁移（6 条）、`Authority` attach/commit 门禁/重放必耐久 `ReaffirmOnly`/`recover` 三步全过才解围栏（4 条）；已登记 `RedisBoundary` 外部契约（符号已对齐真实 `scripts::CAS`/`store::check_health`/`writer::WriterLease`） | **核心 P0（已收口并接入 V9 总装）**：0 外部依赖纯 Lean 抽取 |
| **V3** 协议与收件（#635） | **W2-4 + Stage B + Wave 1/2 + M1（#1344）已收口（`main` 20 条 `L3:KernelProved` + 血统模型 3 条；`integration` M1 #1344 新增 4 条至 24 条）**：`Models/RestoreLineage.lean`（含真实抽取 `SandproofProtocol` 衔接）+ `InboxAdmission`（6 条）+ `Protocol/Lifecycle`（14→**18** 条，含 `Create`/`Unload`/`Destroy`/`Request` 双向收紧规约与 M1 `Promote` 请求校验 / 防 SyncJack diff 决策 4 条） | **核心 P0（已收口并接入 V9 总装）**：0 公理（仅 `proofs/External/SandproofProtocol/FunsExternal.lean` 复用 `SandboxControllerCore.FunsExternal` 去重） |
| **V4** `controller-core`（#636） | **Wave 1 + Stage 2 + Stage A/B/C + Wave 2 `Promote` 已收口（78 条 `L3:KernelProved`）**：`reduce_slot`/`Maintenance`（8 条）、`PauseContinue`（4 条）、`Resume`（5 条）、`PauseCommit`（5 条）、`AccessGate`（5 条，覆盖 `FileWrite`/`Exec`/`Ingress`/`Egress`）、`TerminalCleanup`（9 条）、`StateMachine`（15 条，含 `handle_publish_destroyed`）、`Promote`（7 条）+ **`WorkflowEffects` 20 条**（`effect`/`scheduler`/`terminal`/`worker`/`workflow` 余部全覆盖，含 C7 `Create`/`Resume` 中止覆盖与 H6 `pause_step`） | **头号 P0（主状态机、效应/调度/终止/工作流与跨层 `Promote` 全部收口并接入 V9 总装）** |
| **V5** `controller-service`（#637） | **Wave 2 + Stage 2 + Stage A/C + Wave 1 + Route B PR 1 + Mid-Pause 崩溃续跑与启动盘点修复已收口（`main` `5c8a0770` 70 条 `L3:KernelProved`；`integration` PR #1337/#1338 新增 30 条至 100 条）**：`RestoreClaim`（8 条）、`Retirement`（7 条）、`FullCapture`（5 条）、`InboxAdmission`（6 条）、`DataDrain`（9 条）、`DeltaBoxGuard`（9 条）+ **`LifecycleInbox` 16 条** + **`CoordinatorFlow` 10 条** + **`integration` 新增 `StartupInventory` 9 条（PR #1337）与 `CrashDispatch` 21 条（PR #1338，全 12 指令崩溃续跑总表）**；仅保留 `SqliteBoundary`（`WorldTransaction::commit`）外部契约 | **核心 P0（已收口并接入 V9 总装）**：0 `.manual` Rust 占位 + 0 公理 `proofs/External/SandproofControllerService/`（`CaptureHandoff` 完整 6 字段对齐） |
| **V6** 宿主与执行（#638） | **Stage 2 P0-1 + Stage B/C + Wave 1 收紧已收口（`main` `5c8a0770` 43 条 `L3:KernelProved`；`integration` 新增第 10/11 个被验 crate `sandproof-node` 5 条与 `sandproof-host-service` 10 条）**：`BundleIntegrity`（9 条）、`RestoreLineage`（9 条）、`StopIdentity`（6 条）、`RetirementPlan`（12 条）、**`TemplateRestore`（6 条）** + `HostRuntimeSafety`（1 条总装）；**`integration` 另增 `HostNode/Inventory` 5 条（PR #1337，冷启动盘点完备性）与 `HostService/Scheduler` 10 条（PR-5，宿主调度器静止无空转与非空必推进）** | **核心 P0（Rust 决策、模板恢复定序、物理退役、冷启动盘点与宿主调度校验层已全部 L3 证明，0 外部公理；Linux/Firecracker/FS/SHA-256 原语保留为显式承重 TCB 边界 + KVM 实测）** |
| **V7 / V8** 公开 API / 数据网关（#639/#640） | **Stage 2 P0-2 + Wave 1 收紧并发写入排空与 `Unload` 前置门禁已收口（14 条 `L3:KernelProved`，接入 `PauseContinueSafety` / `LC-G1`）**：`DataDrain`（9 条）+ `AccessGate`（5 条，覆盖 `FileWrite`/`Exec`/`Ingress`/`Egress`）；V7 HTTP 壳与全异步传输仍延后 | **V8 排空门禁已收口并接入 `LC-G1`；V7 HTTP 壳与全异步网关保持延后** |
| **Mode 2** `sandproof-branchd` 隔离 | **Stage 2 P1 + PR #1307 安全止血与收紧已收口（16 条 `L3:KernelProved`，接入 `SystemCompositionV9` 总装）**：`BranchdAuth`（10 条，含 `Health` 活跃态）+ `BranchPath`（5 条，含相对符号链接与 `.`/`..`/`pid <= i32::MAX` 校验）+ `Mode2BranchdIsolationSafety`（1 条总装） | **P1 已收口（Mode 2 纯 Rust 鉴权与路径隔离决策层 0 外部公理 L3 证明，外层 C3/C4/C5/H13 已修复并补 12 项回归单测；Btrfs/namespace syscall 保留为显式承重 TCB 边界）** |
| **V9** 系统组合与精化（#641） | **`main` `e9b221c5` 基线 385/385 `own_L3`（383/385 `eff_L3`，11 个 crate）；`integration` M1（#1344）扩展至 389/389 `own_L3`（387/389 `eff_L3`，11 个 crate）**：`LifecycleKernel`（`LC-G1..G4` + 2 条有界活性定理）、`RestoreLineage`、`Promote`（7 条）、`PauseContinueSafety`、`ResumeLineageSafety`、`MaterialRetentionSafety`、`HostRuntimeSafety`、`Mode2BranchdIsolationSafety`、`SystemRefinement`（3 条）、`CrossServiceLiveness`（12 条纯 `eff_L3` 跨服务活性与一致定理）、`SystemCompositionV9`（含 `V9ProtocolLifecycleSafety` 18/18、`V9StartupInventoryCompletenessSafety`、`V9CrashDispatchRoutingSafety`、`V9HostSchedulerSafety` 共 16 条子组合与 `V9SystemCompositionMaster`）、`EndToEndTcbEnvelope`（2 条，`CrossServiceLivenessMaster`；显式暴露 **12 条经删除反证确认的纯外部原语边界**，0 条 Rust 占位边界） | **已收口（跨 11 个 crate 的控制面/运行时/盘点/调度/Promote 核心决策层与真实抽取状态机滞步精化已 L3 完整证明；M1 仅合入 `integration`，暂不晋升 `main`）** |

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
- **验证与回归证据（`ning` `slot-1`）**：`cargo fmt --all -- --check`、`clippy --workspace --lib --offline --locked -- -D warnings`（全 18 crate 0 错 0 警告）、`clippy -p sandproof-node --lib -- -D warnings`、`umask 077 && bash scripts/check-v03-core.sh`（5 核 crate 全绿，含 `controller-core` 211/211、`controller-service` 488/488、`protocol` 21/21、文档 179/179）以及 `qedup sync` + `qedup verify --full --pin` + `qedup bounds` 全部通过（PR #1305 合入 `integration` `8183b71f`，冷态钉住清单 `7d7a7506...`，合入钉住清单 `c127eb92...`：**168/168 `own_L3`**、**167/167 `eff_L3`**、12 条纯外部原语边界、0 缺口）。

#### Stage B：扩充至 9 个被验 Crate（协议 / Center 路由 / V4 主状态机 / V6 物理退役，**226/226 `own_L3`**，**225/225 `eff_L3`**）

在 `integration` `8183b71f` 之上分 4 路并行收编未验证 Rust 协议、编排、主状态机与物理退役胶水层，所有新增单元与 2 个新接入 crate 均 **0 外部公理**（+58 条 `L3:KernelProved`：54 条单元定理 + 4 条 V9 子组合，0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom`）：

1. **V3 `sandproof-protocol` 生命周期协议不变式（新增第 8 个被验 crate，+14 条 `L3:KernelProved`）**：
   - 在 `crates/shared/protocol/src/lifecycle/*.rs` 保行为拆出纯协议字段校验逻辑并新增 `proofs/Units/Protocol/Lifecycle/`，证明代次单调递增不回绕、保留槽位 `1..=4096`、`expected_accepted_version`、生命周期请求与已接纳意向严格错序门禁、`Cleaned Destroy` 终态与窗口关闭确认、`Unload`/`Resume`/`Renew`/`Create` 观测血统与 SDK 续期防回退，以及快照清单文件索引/驱动器上限/累计字节数防溢出。
2. **Center 编排与路由层 `sandproof-center-service`（新增第 9 个被验 crate，+14 条 `L3:KernelProved`）**：
   - 新增纯策略模块 `crates/center/service/src/lifecycle_policy.rs` 并接入 `lifecycle.rs` 与 `lifecycle_dispatch.rs`，新增 `proofs/Units/CenterService/LifecycleDispatch/`，证明续期检查点路由、Create 观测 fail-closed 就绪与终结、Unload 准入与重试重放/边界、查询投影与后台任务挂起、Reconcile 路由/卸载与终态观测确认、以及运行/终态 Wait 轮询步进决策。
3. **V4 `sandbox-controller-core` 主状态机、发布门禁与调度器（+14 条 `L3:KernelProved`）**：
   - 直接对真实 `&World` 状态机函数（`transition.rs` 零改动，`publication.rs`、`scheduler.rs` 微拆）在 `proofs/Units/ControllerCore/StateMachine/` 证明授权、效应溯源、取代就绪、`begin_pause`/`begin_kill`/`handle_kill`、`handle_publish_running`/`handle_publish_paused`/`publish_destroyed` 闭包门禁与终态关闭、`handle_publish_failure`、非当前 VM/槽位守卫以及 Abort 阶段仅放行 Abort 类调度命令。
4. **V6 `sandbox-runtime` 物理退役清单与出生身份防复用（+12 条 `L3:KernelProved`）**：
   - 在 `crates/host/runtime/src/retirement.rs` 保行为拆出纯退役校验逻辑，新增 `proofs/Units/SandboxRuntime/RetirementPlan/`，证明 claim-dir 身份、文件出生 `(dev,ino,nlink,digest)` 防复用、退役清单完备性、路径/UID/namespace 物理清空、观测全过门禁、已释放保存底座许可与读上限/长度转换防溢出，将 `S-C5` 收紧至纯 Linux `unlinkat` 内核原语。
5. **V9 总装集成（+4 条子组合 `L3:KernelProved`）**：
   - 将上述 4 组子组合（`V9ProtocolLifecycleSafety`、`V9CenterServiceDispatchSafety`、`V9ControllerStateMachineSafety`、`V9RuntimeRetirementSafety`）全部接入 `proofs/Properties/SystemCompositionV9.lean` 主定理 `V9SystemCompositionMaster`；外部 TCB 维持**仅 12 条纯外部 OS/VMM/DB/加密原语**，0 条 Rust 代码占位边界。

#### 对抗审计止血、规约收紧、跨层 `Promote` 与端到端真精化闭环（PR #1307 / PR #1308 / PR #1309 · **253/253 `own_L3`**，**251/253 `eff_L3`**）

基于全仓对抗审计（69 份 `.lean` + 9 个被验 crate 生产代码与外围调用点），按 Mode 2 安全修复、Mode 1 缺陷修复与规约收紧、以及跨层 `Promote` 与真精化闭环三个阶段全量收敛（均合入 `integration`，暂不晋升 `main`）：

1. **Wave 1 — Mode 2 Guest 安全止血（PR #1307，`integration` `e86068c5`，+12 回归单测）**：
   - 修复 **C3**（`nsenter` 强制 `env_clear()` 并仅在命名空间降权后注入租户环境变量，封死 `LD_PRELOAD` 逃逸）、**C4**（`ContainedRoot` 永久持有 `Arc<OwnedFd>` + `pidfd`/`start_time_ticks` 绑定，拒 `/` 与 `/proc/self/*`）、**C5**（控制面 UDS `0o700`/`0o600` + `SO_PEERCRED uid == 0` + 并发/超时限制 + 生产禁用 `keeper_pid: None` 与非 loopback）、**H13**（FIFO/OOM/栈递归上限、缺 `/etc/passwd` fail-closed、`SendSignal` 进程组与注销流中止）与 **M9-Guest**；
   - 清除 `handle_init` / `requeue_symlink_target` 哑参并收紧 `BranchdAuth` 与 `BranchPath` 规约。
2. **Wave 1 — Mode 1 全量缺陷修复、零哑参化与规约双向收紧（PR #1308，`integration` `1541ca35`，+53 回归单测，240/240 `own_L3`）**：
   - 修复 **C1**（`center-store` 写后 AOF 健康检查绕过默认 5s TTL 缓存）、**C2**（`center-core` `Unload` 兼容 SDK 续期压缩）、**C6/C7**（`controller-core` `Resume` `PrepareVm`/启动未决态放开 `AbortPrepare` 与终止路径）、**H1–H12** 与 **M1–M9**；
   - 清零全仓硬编码哑参调用（`recover_lifts_fence`、`encode_preconditions`、`spawn_data_relay`、`prepare_unload_drain`、`release_current_slot`、`retirement.rs`、`merkle.rs`、`snapshot_restore.rs` 等）；
   - 修复 `proofs/External/SandproofControllerService/TypesExternal.lean` 中 `CaptureHandoff` 截断，并将单向/放松规约收紧为精确 `↔` 或完备枚举分类。
3. **Wave 2 — 跨层 `Promote` 纯核心 + 真实抽取状态机精化 + 12/12 删除反证 + 全生命周期可达性见证（PR #1309，`integration` `a09b0889`，**253/253 `own_L3`**，**251/253 `eff_L3`**，+8 回归单测）**：
   - **跨层 `Promote`（+7 条 `L3:KernelProved` + 1 条 `V9PromoteSafety`）**：新增 `crates/host/controller/core/src/promote.rs` 纯状态机（`Idle | WinnerPinned | Mode1Applying | Mode1Committed | Settled`），由 `promote_journal.rs`（SQLite `WorldTransaction`）与 `coordinator/promote.rs` 驱动，证明提交定序、崩溃前后零丢失（`WinnerRecoverableBeforeOrAfterCrash`）与幂等恢复，附 8 项单元与崩溃重开回归测试；
   - **顶层抽象模型重构（`LifecycleKernel` +3 条、`RestoreLineage` +1 条）**：改为多 VM 列表 `activeVms : List Nat` + 数据摘要状态，封堵 `settleMaterial`/`resumeActivated` 漏洞，补齐显式 `Destroy`/`Cancel`/`Crash`/`Recover`/`Promote`、`LC_G4_DestroyAbsorbingAndMonotone` 与 2 条单步有界活性定理（`LC_Liveness_PausingExitsInOneStep`、`LC_Liveness_PausedCanResume`），并衔接 `Models/RestoreLineage` 至真实抽取 `SandproofProtocol` 类型；
   - **真实抽取状态机滞步精化（`SystemRefinement/Contract.lean`）**：所有状态步直接调用真实 Aeneas 抽取 Rust 转移函数并用 `store_put_value_unique` 证明状态一致，补齐显式丢内存 `crash` + 读持久化 `recover`、`Promote`、`Destroy`/`Settled` 与 worker 效应滞步（**0 处 `have _h` 死绑定**）；
   - **TCB 符号修正、12/12 机械删除反证与闭环可达性见证（`EndToEndTcbEnvelope.lean`）**：修正 3 处不存在的 Rust 符号名（`scripts::CAS`、`writer::WriterLease`、`WorldTransaction::commit`），清零死假设、`(x, x)` 自应用与 `P → P` 重言式，经 `ning` 机械脚本验证删除 12 条外部契约中的任意一条 Lean 4 均编译失败（12/12 承重）；并证明端到端可达性见证定理 `V9EndToEndReachabilityWitness`（真实经 `ConcreteTcbStar` 走通 `Running → Pausing → Paused → Resuming → Running → Pausing → Crash → Recover → Promote → Destroy → Settled`）。

#### Stage C：控制面余部、生命周期校验、收件箱编解码、模板恢复定序与协调流收口（**320/320 `own_L3`**，**318/320 `eff_L3`**，12 条纯外部边界）

在 `integration` `a09b0889` 之上分 4 路并行收编控制面与宿主运行时剩余关键纯决策模块，所有新增 5 组单元（+62 条 `L3:KernelProved` 单元定理 + 5 条 V9 子组合 = **+67 条 `L3:KernelProved`**）均为精确 `↔` 或完备枚举规约，**0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom` / 0 `have _h` 死绑定 / 0 硬编码哑参 / 0 新增外部公理**：

1. **V4 `sandbox-controller-core` 剩余状态机全收口（`ControllerCore/WorkflowEffects`，+20 条 `L3:KernelProved`）**：
   - 保行为微拆 `crates/host/controller/core/src/{effect,scheduler,terminal,workflow}.rs`（`worker.rs` 零改动直接抽取），覆盖效应派发/超时、调度器 `AbortPrepare` 与可停机 VM 状态、C7 `Create`/`Resume` 统一中止与停机覆盖、worker 单调围栏/撤销/补偿判定，以及 `vm_reclaimed`/`slot_reclaimed`/`vm_needs_stop` 与 H6 `pause_step` 全分支合同。
2. **V1 `sandproof-center-core` 生命周期与续期核心校验（`CenterCore/LifecycleState`，+14 条 `L3:KernelProved`）**：
   - 保行为微拆 `crates/center/core/src/lifecycle/{validation,renewal,resume,unloaded}.rs`，覆盖前驱有效截止时间压缩兼容、卸载观测生命周期与时钟域、续期跟进/Create 记录与拒绝会话/版本链/续期检查点校验、续期确认决策、恢复节点可达与容量适配，以及卸载捕获步进与历史续期事实匹配。
3. **V5 `sandproof-controller-service` 生命周期收件箱与 SQLite 行编解码（`ControllerService/LifecycleInbox`，+14 条 `L3:KernelProved`）**：
   - 保行为微拆 `crates/host/controller/service/src/controller/lifecycle_inbox/{access,codec,model,native_retirement,readiness/snapshot,source_work/{codec,full}}.rs`，覆盖配置上下界、保留槽位决策、会话冲突、`sql_i64` 边界、源工作与收件箱行合法性、计费字节、本地退役就绪与回执、全量捕获预留与卸载清理匹配、延续后就绪以及本地访问与检查点路由分类。
4. **V6 `sandbox-runtime` 模板快照恢复定序与 V5 协调流纯守卫（`SandboxRuntime/TemplateRestore` +6 条、`ControllerService/CoordinatorFlow` +8 条，共 +14 条 `L3:KernelProved`）**：
   - 在 `crates/host/runtime/src/snapshot_restore/template_create.rs` 中将 H11 模板恢复流程抽象为显式纯状态机 `TemplateRestorePhase`（`Initial → IntentPersisted → PausedLoaded → LoadedPersisted → Activated`），形式化证明严格单调推进、未落盘 `restore-intent.json` 绝不加载、未落盘 `restore-loaded.json` 绝不激活；
   - 在 `crates/host/controller/service/src/application/coordinator/{execution,lifecycle_unload,recovery}.rs` 拆出并证明分支冻结动作全分类、未启动中止许可、清理/捕获/回收身份匹配、宿主槽位绑定、效应恢复触发条件以及退休沙箱的资源回收判定。
5. **V9 总装集成（+5 条子组合 `L3:KernelProved`）**：
   - 将 `V9ControllerWorkflowEffectsSafety`、`V9CenterLifecycleStateSafety`、`V9ControllerLifecycleInboxSafety`、`V9RuntimeTemplateRestoreSafety` 与 `V9ControllerCoordinatorFlowSafety` 全部接入 [SystemCompositionV9.lean](../proofs/Properties/SystemCompositionV9.lean) 主定理 `V9SystemCompositionMaster`；`EndToEndTcbEnvelope.lean` 保持 **12 条经删除反证确认的纯外部原语边界**、**0 条 Rust 代码占位边界**。
- **`ning` 全量冷态重钉与 `msra` 实机闭环证据（PR #1310，`integration` `e63ce5f0bb0306c2eafcc722fa60126b754c0f25`）**：
  - **`ning` `slot-1` 冷态全量审计**：PR 候选 `68594967` 8 路冷态 `qedup verify --full --pin --jobs 8`（43/43 证明单元 `checked`、`bad: 0`、`gaps: []`，耗时 411s，清单 `d668ba61e69268918409768834413b9221eeb426c07fb44e9c678db16dbab2f9`）；合入 `integration` `e63ce5f0` 同步重钉 `passed`（清单 `56d48cd95b98c3a6321055a2739048ff69212625cfaba186863cafe0cc79b066`），`qedup bounds` 精确为 **320/320 `own_L3`**（**318/320 `eff_L3`**，跨 9 个 crate 抽取 639 个真实 Rust 函数 / 26,923 行抽取 Lean，手写 87 份 Lean / 29,546 行，0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom` / 0 死绑定 / 0 Rust 占位边界）。
  - **`msra` 同提交 `e63ce5f0` 实机回归与性能复测**：
    - `/e2` XFS `--release` 微基准：`template_create` 5/5 通过（2 GiB+2 GiB+4 MiB XFS `FICLONE` 暂存 **10.22 ms**），`merkle` 6/6 通过（10 GiB 稀疏 / 367 MiB 实际分配 `Merkle4M` 校验 **32.21 ms**）；
    - 审计与安全实机回归：实时 Redis `redis_ledger` **48/48** 通过（含 C1 AOF 缓存绕过修复），Mode 2 `guest-runtime` **128/128** + `guest-service` **514/514**（C3/C4/C5/H13），V4/V5 `controller-core` **223/223** + `promote` **5/5** + `regression_tests` **11/11**；
    - 强制实机 KVM 崩溃故障组 **`DK01–DK06`**：**6/6 全部 `pass` 且 6/6 `exact_cleanup: passed`**（耗时 560s，执行清单 `4a280c03c10c9bdfb63a822997fa7d1501eda9510531031d23056ea99013acf5`）；
    - 实机 KVM Mode 1（512 MiB / 2048 MiB，3 轮，4 MiB 脏内存，`/e2` XFS）：全部 `all_passed: true`、0 字节崩溃丢失、0 UFFD 错误（2048 MiB File Lazy 创建 **94.7 ms** P50 vs 冷启动 **3,121.5 ms**，UFFD Lazy 宿主 RSS **9.85 MiB** vs 冷启动 **159.73 MiB**）。

#### `v1.1-certibox-verified` 晋升收口（PR #1313 / #1315 / #1317 / #1318 · `main` `4fb8a537`）

- **PR #1313（`2f80fa1d`，Redis Lua `CAS` 严格 ASCII `+1` 语义对齐）**：在 `crates/center/store/src/scripts.rs` 中用纯 ASCII 十进制逐位加 1（禁用 `tonumber`）强制首次创建 `revision == '1'` 与更新 `next == expected + 1`，与 `RedisCasAtomicContract` 100% 对齐，新增 3 组实时 Redis 回归用例（含跨 $2^{53}$ 进位与 `u64::MAX` 溢出）；`ning` 重钉清单 `349a201f1cdab6c432f30170c2303c0bf291eafcbe1243de20f776dcd07011ae`，`msra` 预演 `DK01–DK06` 6/6 `pass`（550s，清单 `cb2ade1b86c578a822f7ae97cb6141d1cce2878457d14824eac194d7c540921e`）及 `redis_ledger` 51/51、`/e2` XFS `sandbox-runtime --lib` 288/288、Mode 2 642/642、V4/V5 239/239 全绿。
- **PR #1315（`dee21388`）与 PR #1317（`e06116dc`）**：PR #1315 以 0 行文件差异反向合入 `main` `1bf5aa9d`；PR #1317 将 `crates/host/runtime/src/linux.rs` 的 `netns_has_processes_via_proc_at` 优化为零 `unsafe` 的 `openat` + `Dir::read_from` + `statat` 零堆分配扫描（保留全部 M3 语义并补符号链接 FD 断言）、将 `scripts/check-distributed-contract.sh` 中 `center-service` Redis 测试收紧为 `--test-threads=1`（不放宽 200ms 阈值），并对齐 `crates/host/node/src/storage_envelope/tests.rs` `CLAIM_RECORD_NAMES.len() == 16`（`sandproof-node --lib` 216/216 通过）。
- **PR #1318（`main` `4fb8a5373339842ca45cdfcd37d40420a2fc25f1`，tag `v1.1-certibox-verified`）**：5/5 必选门禁全绿合入 `main`（`msra` `E2E / terminal-bench-ci` Run ID `050028ae83afb9acf94522c2a981c8cb8051754b0687448aa04e8e4ba14edddd`，`DK01–DK06` 6/6 `pass` / `exact_cleanup: passed`，`execution_manifest_sha256: 6eb399377d1ee39d8572950258484f6ebc588d1be976cc71e1b9165d1d57cae7`，Harbor 2/2 `passed`）；`ning` 全部 4 槽位同步至 `e06116dc` 并重钉清单 `0ef9d14fafeeeddc637f2655612f8be39df99b02b804584732f2949722a0ad9a`（**320/320 `own_L3`**、**318/320 `eff_L3`**、`gaps: []`）。

#### Route B PR 1：满槽位 `Resume` 429 死锁与空闲暂停自旋止血及跨服务契约补强（**322/322 `own_L3`**，**320/322 `eff_L3`**，12 条纯外部边界）

- **满槽位 `Resume` 429 修复与跨服务容量契约补强**：
  - 在 `HostStatus` / `NodeRegistration` 保持向后兼容的前提下新增可选 `free_execution_slots: Option<u64>`（缺省回退至 `free.instances`，并强制 `free.instances <= free_execution_slots <= limit.instances`），在宿主侧抽取出纯函数 `decide_lifecycle_capacity_slots` 将新 `Create` 所需空闲 retention lane（`free.instances`）与恢复既有会话所需物理执行槽位（`free_execution_slots`）分离，并在 Center 侧更新 `resume_node_fits_free` 检查 `required.instances <= node.free_execution_slots`；
  - 同步收紧 `CenterCore/LifecycleState#resume_node_fits_free_exact`（显式刻画满 lane 暂停必放行 `Resume` 且物理满槽必拒绝 `Resume`），新增 `ControllerService/LifecycleInbox#decide_lifecycle_capacity_slots_exact`（证明 `create_slots ≤ execution_slots ≤ physical` 与满 lane 暂停容量分解）并接入 `V9ControllerLifecycleInboxSafety`。
- **空闲暂停沙箱 SQLite 空转修复与守卫证明**：
  - 在宿主 `lifecycle_pending_unloads` 中抽取出纯函数 `unload_completed_locally` 跳过本地已处于非终态 `Paused`、无活跃 VM/网槽、已落盘耐久快照、全量资源已回收、`WorkflowStep::Complete` 且宿主槽位为 `Free` 的已完成卸载，同时修复 `release_current_slot` 在槽位已 `Free` 时返回 `Ok(false)` 消除 `wake_driver()` 自激循环；
  - 新增 `ControllerService/LifecycleInbox#unload_completed_locally_iff`（精确双向 `↔` 规约）并接入 `V9ControllerLifecycleInboxSafety`。
- **轻量运维补强（零 TCB 膨胀）**：
  - `sandproof-api` 429 响应新增结构化 `"reason"` 字段（区分 `"request_admission_limit"` 并发限流与 `"capacity_exhausted"` 节点/租户容量不足，保留原有 `code`/`message`）；
  - `sandproof-center` HTTP 层新增鉴权只读端点 `GET /sandproof/readyz`（复用现有 `CenterState` 只读快照，汇报节点健康、`free` 与 `free_execution_slots`、活跃/暂停沙箱计数，零新增权威状态）。
- **`ning` `slot-1` 验证结果**：`cargo fmt --all -- --check`、`clippy --workspace --all-targets --offline --locked -- -D warnings`、受影响全套 Rust + 实时 Redis 回归测试（含 1-slot/1-lane 满槽暂停 `Resume` + 物理满槽拒绝 + 已完成卸载零自旋测试）以及 `qedup verify --base origin/integration --accept-coverage ... --jobs 8` 与 `qedup bounds` 全部通过（**43/43 单元 `checked`**、`gaps: []`、**322/322 `own_L3`**、**320/322 `eff_L3`**、12 条纯外部边界、0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom`）。

#### Mid-Pause 提交后 `Dispatched` 清理/停机崩溃续跑修复（**323/323 `own_L3`**，**321/323 `eff_L3`**，12 条纯外部边界）

- **问题根因与修复**：修复 `msra` 全窗口随机时间点 Mid-Pause 三进程同步 `SIGKILL` 复现的崩溃恢复活锁（`CommitSnapshot` 提交后，在 `StopVm` / `CleanupVm` / `CleanupSlot` 处于 `Dispatched` 未完成物理清理时宿主遭 `SIGKILL`，重启后只读观测返回 `None` 而 `reconcile_current_actions` 遗漏幂等续跑路径，导致 `outbox` 永久停留在 `dispatched` 并泄漏 `vm-*` netns 与 `host_slot`）。
  - 在 `crates/host/controller/service/src/application/coordinator/execution.rs` 抽取出纯决策守卫 `reconcile_dispatched_post_commit_action`，仅放行 ① 非终态且 `CaptureCommit::Registered` + 已提交期望 + 捕获身份匹配后的 `StopVm`（`Phase::Pausing`）与 `CleanupVm`/`CleanupSlot`（`Phase::Paused`），以及 ② 终态（`Phase::Revoking | Phase::Destroyed`）且精确日志绑定匹配的 `CleanupVm`/`CleanupSlot`；严禁放行未提交前 `StopVm` 与 `FreezeVm`/`SealSnapshot`/`CommitSnapshot`；
  - 在 `execution.rs::reconcile_current_actions` 接入 `continue_dispatched_post_commit_action`（先经纯守卫核验再调用既有幂等 `execute_lifecycle_capture_action` / `reclaim_incomplete_cleanup` / `execute`，随后重走只读观测与 `reconcile_observed` 落盘回执），并补齐 `ControllerJournal::matches_current_cleanup`（覆盖 `Create | Resume | Kill`）与 `matches_current_slot_cleanup`；
  - 在 `proofs/Units/ControllerService/CoordinatorFlow/` 新增精确三路完备 `↔` 定理 `ReconcileDispatchedPostCommitActionExhaustive` 并接入 `SystemCompositionV9`（`V9ControllerCoordinatorFlowSafety`）。
- **`ning` `slot-1` 验证结果**：`cargo fmt --all -- --check`、`clippy --workspace --all-targets --offline --locked -- -D warnings`、`clippy -p sandproof-controller-service --all-targets --features contention-diagnostics -- -D warnings`、`scripts/check-v03-core.sh`（5 核 crate 全绿，含 `sandproof-controller-service` 509/509，新增 5 组 SQLite 重开崩溃恢复与负向回归单测）、`tools/check_docs.py` 以及 `qedup verify --base origin/main --pin --jobs 8`（PR #1333 合入 `integration` `76ef02a1`，重钉清单 `959845afb0a403157af42552f968056145cc9bc5727cb44658a5a8b3002ee809`）与 `qedup bounds` 全部通过（**43/43 单元 `checked`**、`gaps: []`、**323/323 `own_L3`**、**321/323 `eff_L3`**、12 条纯外部边界、0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom`）。

#### Mid-Pause `Releasing/Occupied` 启动盘点缺失 launch inputs 修复（**324/324 `own_L3`**，**322/324 `eff_L3`**，12 条纯外部边界）

- **问题根因与修复**：修复 `msra` 全窗口随机 `SIGKILL` 压测在 `t = 5.40 s` 命中的 ~10 ms 启动盘点边界缺陷（`release_current_slot` 先将 SQLite `durable_slots` 提交为 `HostSlotPhase::Releasing`，尚未完成物理槽位释放时遭 `SIGKILL`，重启呈 `(durable = Releasing, physical = Occupied)`；`reconcile.rs` 虽在 `audit_host_slot_contexts` 允许该边界，但构造 `launches` 时仅过滤 `HostSlotPhase::Occupied`，导致 `inventory_with_launch_options` 报 `"host slot has no original controller launch inputs"` 退出）。
  - 在 `crates/host/controller/service/src/application/coordinator/recovery.rs` 抽取出纯决策守卫 `host_slot_requires_launch_options(durable_phase, observed_phase)` 并从 `application` 导出，精确在 `durable ∈ {Occupied, Releasing} ∧ observed == Some(Occupied)` 时纳入原始启动参数；
  - 在 `crates/host/server/src/linux/reconcile.rs` 通过 `startup_launch_options` 接入该纯守卫并新增 `crates/host/server/src/linux/reconcile/tests.rs` 与 `crates/host/controller/service/src/application/coordinator/regression_tests.rs` 的 SQLite 重开回归测试；
  - 在 `proofs/Units/ControllerService/CoordinatorFlow/` 新增精确双向 `↔` 定理 `HostSlotRequiresLaunchOptionsIff` 并接入 `SystemCompositionV9`（`V9ControllerCoordinatorFlowSafety`），将全仓推至 **324/324 `own_L3`**（**322/324 `eff_L3`**，12 条纯外部边界、0 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom`）。

#### 证明面扩充与确定性崩溃注入防线（PR #1336–#1339 + PR-5 · `integration` · 11 个被验 Crate · **385/385 `own_L3`**，**383/385 `eff_L3`**，12 条纯外部边界）

本序列仅合入 `integration`（`main` 仍停留在 `5c8a0770` / `v1.2-certibox-verified`，未晋升，亦未在本序列重跑 `msra` 真机 KVM E2E）。全部新增定理均为精确 `↔` 或完备枚举规约，0 `sorry`、0 `admit`、0 `native_decide`、0 未登记 `axiom`、0 死绑定 `have _h`、0 硬编码哑参调用，外部 TCB 严格维持 **12 条纯外部 OS/VMM/DB/加密原语契约**：

- **PR-1（PR #1336，`da73d320`，0 证明漂移，保持 324/324 `own_L3`）**：在 `crates/host/node/src/adapter/faults.rs`（`#[cfg(debug_assertions)]`）补齐全 12 种 `core::Command` 的 `before_execute` / `after_execute` 与 2 处 `host_slot_release` 崩溃钩子，新增确定性崩溃矩阵集成测试（36 个 SQLite 重开切点 + 子进程故障注入）与 3 条黑盒回归铁三角（满槽 `1-slot/1-lane` 生命周期、空闲暂停零忙等、跨 `result_retention_ms` 轮换）。
- **PR-2（PR #1337，`bee209ef`，新增第 10 个被验 crate `sandproof-node`，+15 条 → **339/339 `own_L3`**，337/339 `eff_L3`）**：抽离纯 `startup_inventory.rs` 与 `sandproof-node/src/linux/inventory.rs`，在 `StartupInventory`（9 条）、`HostNode/Inventory`（5 条，含 `CrashStartupAdmissionCompleteness`）证明全部合法 WAL 滞后对一致放行、非法对严格拒绝，并接入 `V9StartupInventoryCompletenessSafety`。
- **PR-3（PR #1338，`1761f273`，+22 条 → **361/361 `own_L3`**，359/361 `eff_L3`）**：在 `crash_dispatch.rs` 统一 `execution.rs::reconcile_current_actions` 与 `recovery.rs::reclaim_uncertain_actions` 对全 12 种 `core::Command` 的 `Dispatched` 崩溃续跑路由，在 `ControllerService/CrashDispatch`（21 条，含 `All12CommandsCrashProgress` 与 `NoUnsafeRedispatch`）与 `V9CrashDispatchRoutingSafety` 完成证明（附 691,200 组合真值表与 SQLite 崩溃矩阵回归）。
- **PR-4（PR #1339，`4591e69a`，+13 条 → **374/374 `own_L3`**，372/374 `eff_L3`）**：在 `crates/center/core/src/lifecycle.rs` 抽取并证明 `permits_followup_operation_slot_exact`（+1），新增 `proofs/Properties/CrossServiceLiveness/CrossServiceLiveness.lean`（12 条纯 `eff_L3` 定理：容量往返一致、满 lane 暂停必放行 `Resume`、物理满槽必拒、跨服务观察收敛与销毁槽位恒保留），同时接入 `V9SystemCompositionMaster` 与 `EndToEndTcbEnvelope.lean`。
- **PR-5（本 PR，新增第 11 个被验 crate `sandproof-host-service`，+11 条 → **385/385 `own_L3`**，**383/385 `eff_L3`**）**：在 `crates/host/service/src/driver/scheduler.rs` 抽离纯决策函数 `sandbox_needs_scheduling`、`classify_candidate`、`decide_scheduler_tick`、`decide_worker_wake` 并以穷举 `match` 驱动调度循环，在 `HostService/Scheduler`（10 条，含 `SchedulerQuiescence`、`SchedulerProgress`、`SchedulerDrainPriorityAndNonStarvation`、`MaintenanceNeverSelfWakes`）证明静止无空转与非空必推进，接入 `V9HostSchedulerSafety` 与 `V9SystemCompositionMaster`。
- **全量统计与验证证据（`ning` `slot-1` · PR-5 代码候选 `51f70571`）**：
  - **11 个被验 Rust crate**：`sandproof-center-core`（38 fn / 2,021 行）、`sandproof-center-store`（12 fn / 305 行）、`sandproof-center-service`（14 fn / 704 行）、`sandproof-protocol`（33 fn / 2,243 行）、`sandbox-controller-core`（392 fn / 14,528 行）、`sandproof-controller-service`（99 fn / 9,500 行）、`sandbox-runtime`（47 fn / 1,896 行）、`sandproof-guest-runtime`（7 fn / 167 行）、`sandproof-guest-service`（9 fn / 190 行）、`sandproof-node`（2 fn / 137 行，PR #1337 新增）、`sandproof-host-service`（4 fn / 206 行，PR-5 新增）。
  - **规模与洁净度**：抽取 **657** 个真实 Rust 函数（133 份抽取 Lean / **31,897** 行）；手写 **96** 份 Lean / **33,682** 行；`qedup bounds` 精确为 **385/385 `own_L3`**（**383/385 `eff_L3`**、2 条 `L0:ReviewedBoundary` 为依赖外部原语契约的端到端包络与可达性见证），**12** 条纯外部边界，静态检查真实 `sorry`/`admit`/`native_decide`/`^axiom`/`have _h` 均为 0。
  - **区分验证层级**：
    - *单元测试*：`cargo fmt --all -- --check`、全仓 `clippy --lib` 与 `--all-targets`、`scripts/check-v03-core.sh`（5/5 核 crate）、`sandproof-node --lib -- adapter:: linux::inventory`（24/24）、`sandproof-host-service`（61/61）、`iron_triangle_retention`（2/2）与 `tools/check_docs.py` 全绿；
    - *确定性崩溃矩阵*：PR-1 新增 `deterministic_crash_matrix` 在 PR-1/2/3/5 均 `3/3` 全绿；
    - *增量 Lean*：PR #1337（339）、PR #1338（361）、PR #1339（374）均通过 `qedup verify --base origin/integration --accept-coverage ... --jobs 8`（`gaps: []`、`exec.gaps: []`、`boundaries: 12`）；
    - *全量 Lean*：PR-5 代码候选 `51f70571` 通过 `qedup verify --base origin/integration --accept-coverage 8862169de3192cc0690532b3103e3783dde85284b10c1f9f8db46a701a3c2433 --full --pin --jobs 8`（48/48 单元 `passed`、`gaps: []`、`execution.gaps: []`、耗时 **428s**，钉住清单 **`8a10ab685a16c9e6787d7a3f0720ddbc4a3cbc119e792bfc817b27fd0d2f4e85`**）。

#### M1（#1344）：端到端 `Promote` 公网 HTTP API、防 SyncJack 校验 Diff 与 Python SDK（`integration` · 11 个被验 Crate · **389/389 `own_L3`**，**387/389 `eff_L3`**，12 条纯外部边界）

本里程碑仅合入 `integration`（`main` 仍保持 `e9b221c5`，不晋升、不打标）。新增全部 4 条定理均为精确双向 `↔` 或完备拒绝/单调规约，**0 真实 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom` / 0 `have _h` 死绑定 / 0 新增外部公理**，外部 TCB 严格维持 **12 条纯外部原语契约**：

- **共享协议与纯决策（`crates/shared/protocol/src/lifecycle/{promote,promote_diff}.rs`）**：上提 `PromoteDiffManifest` / `PromoteDiffOp` / `decide_promote_diff_entry` / `inspect_promote_diff_path` 与 `PublicPromoteRequest` / `validate_public_promote_request`（跨语言规范字节黄金向量 SHA-256 `dd40f3e5819b97d6828eabf3b0f129683b2be5a9239a2d00dc87607ac21afdc0`，141 字节），避免 `host ↔ guest` 横向耦合；
- **新增 4 条 `L3:KernelProved` 定理（`proofs/Units/Protocol/Lifecycle/`，已接入 `V9ProtocolLifecycleSafety` `18/18`）**：
  - `validate_public_promote_request_exhaustive`（完备双向 `↔` 分支刻画）；
  - `promote_diff_entry_exhaustive`（路径逃逸、符号链接/硬链接/特殊设备、配额与正常写入完备 `↔` 分类）；
  - `promote_diff_forbids_symlink_escape`（任意绝对路径/`..`/symlink/hardlink/特殊设备绝不放行 `ApplyRegularOrDir`）；
  - `promote_diff_quota_monotone`（放行时累计字节与条目数严格不溢出且单调有界）。
- **宿主/客机/控制面与 SDK 实现摘要**：宿主 `SQLite` WAL 单一真源伴生表 `promote_metadata`、`host_http`/`branchd` 共享 `OFlags::NOFOLLOW` + `syncfs` 安全解包与递归 `POST /promote/export-diff`、`center` `POST .../promote` / `GET .../promote/{promote_key}` 薄转发、`host` `faults.rs` 3 处 `debug_assertions` 崩溃断点，以及 Python SDK `VeriNestClient.promote` / `Sandbox.promote` / `verinest promote` CLI / `verinest_promote` MCP 工具；独立只读 `Reviewer-Audit` Round 3 结论 **`VERDICT: PASS`**。
- **分层验证证据（代码候选 `d8cb7517`）**：
  - *离线单测与检查*：`cargo fmt --all -- --check`、`clippy --workspace --lib` 与 `--all-targets`（`-D warnings`）、`scripts/check-v03-core.sh`、`sandbox-runtime --lib promote_diff`（6/6）、`sandproof-guest-runtime --lib branch_ns`（10/10）、`sandproof-guest-service --lib`（522/522）、`sandproof-data-transport`（43/43）、`sandproof-internal`（16/16）、`sandproof-api`（29/29 + `managed_port` 110/110）、`sandproof-center-service lifecycle_promote`（7/7）、`sandproof-host-service`（43/43）、`sandproof-node` `promote_fault_stages_exit_with_86_in_subprocess`（1/1）、Python SDK（31/31）；
  - *确定性崩溃矩阵*：`deterministic_crash_matrix`（3/3）、`promote_crash_matrix`（6/6，含 Linux `anti_syncjack_...` 实调 `apply_verified_diff_bundle`）；
  - *全量 Lean（`ning` `slot-1`）*：对干净提交 `d8cb75170edc3e5520b4a18d6f94900ca9962d0d`（`--base 59b64d14b4510fcbd100e02787d354678eb0da1e`）执行 `qedup verify --full --accept-coverage 2f4f4d2dd32fd05c8124bff65661e3a69b4d386d2963eea38fe386281b600ba3 --pin --jobs 8`：**`status: passed`、`48/48` 单元通过、`gaps: []`、`execution.gaps: []`、耗时 `432.6s`**，钉住清单 **`52e1ce6790a4a7f52cf901f56b360341c1c329d4410d8633f31ca1f13f0bf109`**；`qedup bounds` 为 **389/389 `own_L3`**（**387/389 `eff_L3`**、**12** 条纯外部边界，手写 96 份 Lean / 33,917 行，抽取 135 份 Lean / 32,030 行）；
  - *`msra` 隔离真机 KVM E2E*：在独立 `/e2/m1-kvm-run`（Firecracker v1.16.1 + Jailer v1.16.1 + 新编 `sandproof-guest-service`/`sandproof-guest-worker`/`sandproof-branchd`/`sandproof-host`/`sandproof-center`）全链路通过：真实 `branchd` 错误 Token `401` 与递归 `POST /promote/export-diff` `200`（`ops=4`, `diff_bytes=48`）→ `Sandbox.promote` 返回 `state="settled"`、`mode1_durable=true`、`winner_pinned_mode2=false`、`diff_applied=true`、`mode1_commit_version=2` 且 `GET` 查询 100% 一致 → `host`/`center`/`redis` 三进程真实 `SIGKILL` 并重启 → `Resume` 后实机核验 `/app/nested`（目录 `0o750`）、`/app/nested/result.txt`（普通文件 `0o640`、精确 48 字节、**0 B 丢失**）、`/app/obsolete.txt` 已删除（whiteout 生效）、`/app/keep.txt` 完好 → 销毁并校验 `verify_zero_residue` `clean: True`，临时目录与 cgroup 已彻底清理。

#### M2（#1345）+ B2：主路径 `TemplateSnapshotCreate`、全新空壳 `Prewarmed` 槽位池与防复用收紧（`integration` · 11 个被验 Crate · **398/398 `own_L3`**，**396/398 `eff_L3`**，12 条纯外部边界）

本里程碑仅合入 `integration`（`main` 仍保持 `e9b221c5`，未晋升、不打标）。新增全部 **8 条**定理均为精确双向 `↔` 或完备枚举规约，**0 真实 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom` / 0 `have _h` 死绑定 / 0 新增外部公理**，外部 TCB 严格维持 **12 条纯外部原语契约**；同时已将 Route B 对抗审计的 **B2（`PrewarmPool` 持久化 `ever_bound_to_tenant`、`Claimed` 拒回收、`netns (dev, ino)` 物理别名查重、审计先于回收）** 直接修入本 PR：

- **新增 8 条 `L3:KernelProved` 定理（接入 `V9HostPrewarmPoolSafety`、`V9RuntimeRetirementSafety` 与 `V9SystemCompositionMaster`）**：
  - `proofs/Units/HostNode/PrewarmPool/`（**7 条**）：`prewarm_claim_exhaustive`、`prewarm_never_reuses_dirty_tenant_slot`、`prewarm_rejects_stale_boot_or_epoch`、`prewarm_replenish_bounded_and_quiescent`、`prewarm_startup_reclaim_safety`、`prewarm_and_durable_inventory_disjoint`（注：`has_active_sandbox_binding : Bool` 为抽象布尔输入，物理 `(dev, ino)` 别名与 fail-closed 元数据核验由 Rust `PrewarmPool` 强制执行）、`template_fast_create_eligibility_iff`；
  - `proofs/Units/SandboxRuntime/RetirementPlan/`（**+1 条**）：`base_template_never_retired`（13/13）。
- **核心架构与安全修复摘要**：
  - `crates/host/runtime/`：`BootPlan::for_runtime`/`for_template_seal` 启用 `virtio-rng`（`PUT /entropy {}`），`seal_base_template_snapshot` 强制校验非敏感哨兵 `TEMPLATE_SEAL_INSTANCE_ID` 与不可匹配全零 `TEMPLATE_SEAL_ZERO_HASH` 封箱（`state_sha256`、`0o400`/`0o500`、失败不丢 `claim_path` 与 `cleanup_err`），`inspect_template_snapshot_bundle` 校验祖先信任与摘要，`adopt_prewarmed_network` 复验 `(ino, dev)` 并带回滚；`allow_artifact_retirement` 永久保护 4 类基础模板文件；
  - `crates/guest/service/`：`PinnedMetadata::fetch` 仅在以哨兵启动时允许首次 `POST /init` 采纳真实 `sb-*` `instance_id` 并由 `Session::apply` 永久钉死，同时拒绝未实例化哨兵与全零哈希；`InitRequest` 扩展 `timestampUnixMs`（GNU/BusyBox `date` 回退、root fail-closed）与 64-hex `entropySeedHex` 混合 `/dev/urandom`；
  - `crates/host/node/` 与 `crates/host/service/`、`crates/host/server/`：同步无 `tokio` `PrewarmPool`（零扣减 `BoundedHostConfig.slots`）+ 异步指数退避熔断 `driver/prewarm.rs`（`stop_prewarm` 排空顺序）+ B2 加固（`claim_prewarm_shell` 原子持久化 `Claimed` + `ever_bound_to_tenant = true`、`inspect_startup_meta_bound` 检查 `Claimed`、`has_active_sandbox_binding` 按 `(dev, ino)` 拦截 `adopt_prewarmed_network` 中途崩溃别名且对损坏 `meta.json`/symlink fail-closed、`reconcile.rs` 严格先审计再回收、`trim`/`shutdown` 校验 `shell_id`/`netns_name`/`pool_epoch`/`host_boot_id`）；
  - `sdk/python/`：`HOST_NATIVE_KEYS`、`MAX_PREWARM_POOL_SIZE = 32`、持久化 `prewarm_template`、`75s` 封箱超时、`_is_valid_sealed_template_snapshot`、`20ms` 轮询间隔。
- **分层验证证据（代码候选 `58255109`）**：
  - *离线单测与检查*：`cargo fmt --all -- --check`、`clippy --workspace --all-targets --offline --locked -- -D warnings`（与 B2 改动后 `sandproof-node`/`sandproof-server` 全量 clippy）、`scripts/check-v03-core.sh`、`prewarm_pool`（14/14）、`linux::inventory::tests`（4/4）、`sandproof-server --bin sandproof-host -- reconcile`（12/12）、`template_create`（7/7，跳过 ext4 不支持的 `xfs_ficlone`）、`sandproof-guest-service --lib`（526/526，75 ignored）与 `--test session`（14/14）、`iron_triangle_retention`（2/2）、Python SDK（37/37）；
  - *确定性崩溃矩阵*：`m2_prewarm_and_template_crash_matrix`（4/4，含 `trusted_tempdir()` 与 `/tmp` 不可信祖先 fail-closed）、`deterministic_crash_matrix`（3/3）；
  - *`msra` XFS 与隔离真机 KVM*：
    - XFS release（`/e2/m2-kvm-run`）：`xfs_ficlone` 2GiB+2GiB+4MiB staging **21.99 ms**、`base_template retirement template_create` **56/56** 通过（4 ignored）；
    - **Part A（`prewarm-template`）**：exit 0，耗时 **8.85–11.16 s**，`tenant_free_sealed: true`，`state_bytes=14903`、`memory_bytes=536870912`、`disk_bytes=1073741824`，`0o400`/`0o500` 与 `state_sha256` 校验全过，0 残留 seal VM/netns；
    - **Part B（安全红线 + 双槽并发预热）**：2-slot 宿主成功同时持有 2 个 `sp-prewarm-*` 与并发创建 `sb1`/`sb2`（零槽位扣减）；无效 token 返回 `401`、`tok1`/`tok2` 严格隔离各自文件系统；双 VM 均实测存在 `hwrng: "virtio_rng.0"` 与 `vmgenid: ["/sys/bus/acpi/devices/VMGENCTR:00"]`；`/dev/urandom` 与 `os.urandom(32)` 完全不同；时钟偏差 `< 1 s`；
    - **Part C（热路径 vs 客户端 E2E 口径如实记录）**：`SANDPROOF_TIMING_LOG=1` 实测宿主热路径 `snapshot_load` **4.37–12.87 ms**、`template_staging` **18.84–27.91 ms**、`netns_adopt` **48.46–64.13 ms**、`prepare_template` **270.64–411.82 ms**、`activate_guest` **293.43–496.48 ms**（`health_polls=0`），`center` RPC `unload_lifecycle` **263.08–343.84 ms**、`resume_lifecycle` **17.73–30.74 ms**；客户端外层 E2E 墙钟（含 `/e2` loop-XFS 与现有控制面轮询）为 `Create` **2.88–3.88 s**、`Diff Pause` **9.80–10.86 s**、`Resume` **3.39–4.17 s**；且 `retention_slots=8` 在连续创建 8 个沙箱后触发预期 `capacity_exhausted`（后续里程碑独立优化外层 E2E 轮询与保留槽位滚动复用）；
    - **Part D（8 轮全窗口随机三杀压测）**：`max_active=2, retention_slots=8, prewarm_pool_size=2`，在 `4.26s–10.25s` 随机延迟同步 `SIGKILL` `host`/`center`/`redis`：**8/8** 全部 `unloaded -> resumed`、**0 B** 数据丢失、**0** `unbound_networks`、4 个基础模板文件 SHA-256 逐字节一致，`/e2/m2-kvm-run`、`/sys/fs/cgroup/sp-m2-e2e`、`ip netns`、`/run/vn` 全量清空；
  - *独立对抗 CR*：`Reviewer-Audit` Round 3b **`VERDICT: PASS`** + `CR-B2-M2` Round 2 **`VERDICT: PASS`**（Redline 1–5 均为 `0`）；
  - *全量 Lean（`ning` `slot-1`）*：对干净提交 `58255109cae364c0463d563819b5bd8c694a12b6`（`--base 6ffc55304193eea591c36d9eee98912f5b9b16ac`）执行 `qedup verify --full --accept-coverage e40f3712307ba97807eebf9dbed47d0b557c080716a6af174fcd9aa87bdbf768 --pin --jobs 8`：**`status: passed`、`49/49` 单元通过、`gaps: []`、`execution.gaps: []`、耗时 `450.3s`**，钉住清单 **`57fe0ed7186ecb0dc90b7d8ed300dcd86cbfcf32eb1480de81f66eb0b275ec51`**；`qedup bounds` 为 **398/398 `own_L3`**（**396/398 `eff_L3`**、2 条 `L0:ReviewedBoundary` 为端到端包络与可达性见证）、**12** 条纯外部边界。

#### Route B Phase 0：全仓 10 项 P0 生产缺陷止血（B1 + B2–B10，`integration` · 11 个被验 Crate · **400/400 `own_L3`**，**398/400 `eff_L3`**，12 条纯外部边界）

本阶段仅合入 `integration`（`main` 仍保持 `e9b221c5`，不晋升、不打标）。B2 已随 PR #1352 合入 `integration`（`c64071c6`）；本 PR 修复其余全部 9 项（B1、B3–B10）并收紧对应规约（**+2 条 `L3:KernelProved` 终态访问拒绝定理**：`handle_file_read_rejects_non_running_or_terminal`、`handle_file_write_rejects_non_running_or_terminal`），`sorry`/`admit`/`native_decide`/`^axiom`/`have _h` 均为 **0**，外部 TCB 严格维持 **12 条纯外部原语契约**：

- **修复摘要**：
  - **B1 (`Promote`)**：移除 `promote_journal.rs` 中 `Mode1Applying` 绕过 `begin_promote_pin_winner` 的分支；在 `host/service/src/promote.rs` 移除空闭包 `|_pinned| Ok::<(), ()>(())`，新增 fail-closed `UnconfiguredMode2WinnerCleaner`（默认绑定 `RegisteredHost`，直至 `NodeHost` 支持逐 VM `branchd` socket+vsock 绑定）与 hardened `BranchdControlWinnerCleaner`（强制绝对路径、`allow_already_removed` 严格区分首次删除与崩溃重试、拒绝缺失 `removed`）；接入 `promote_recover_after_crash` 全 4 臂恢复路由与零 ID 拒绝；补齐 `Promote/Contract.lean` 损坏态拒绝分支；
  - **B3 (`CrashDispatch`)**：终端 `Revoking` 中 `InstallFence(false)` 与 `ConfigureNetwork(Ipv4)` 合法路由至 `ObserveOnly`（awaiting physical observation receipt）；移除循环 `isReachableLegalState` 并将 `isProgressRoute` 修正为按 `obs` 区分（`obs = false` 的 `ObserveOnly` 不算进展）；
  - **B4 (`AccessGate`)**：`handle_file_read`/`handle_file_write` 与 `permits_relay_spawn` 补齐 `record.terminal` 拒绝检查，新增 2 条 `L3:KernelProved` 定理；
  - **B5 (Mode 2 `branch_ns`/`registry`/`http_plane`/`promote_diff`)**：禁止 `/proc/1/root` 与 `/proc/<self>/root`、强制 `proc_root` PID 匹配 `keeper_pid`、移除未使用的 `BranchExecSpec.cgroup_path`、`signal_verified_process_group` 引入 `pidfd_send_signal` + 进程组/启动时间复核（诚实记录无 `PIDFD_SIGNAL_PROCESS_GROUP` 残余 TOCTOU）、`Mode2Contracts.lean` 诚实修正 `--user`/`CLONE_NEWUSER` 说明；为 `handle_export_diff`/`handle_apply_diff`/`handle_process_start`/`handle_json_exec`/`handle_process_signal` 补齐 `branch.is_active()` `401`+`close` 门禁（含 `spawn_blocking` 内外检查）与 `run_unary_exec_with_limits` `shutdown_rx` 竞态修复；
  - **B6 (`TemplateSnapshotCreate` + `uffd.rs`)**：`TemplateSnapshotManifest` 新增并强制校验 `memory_sha256`/`disk_sha256`（连同 `state_sha256`），复用 `BundleIntegrity` `0o500`/`0o400`/`nlink == 1`/`accepts_stamped_measurement` 门禁，新增 `VerifiedTemplateBundle` FD 复用消除 `inspect` 后符号链接 TOCTOU，移除生产 `open_verified_template_bundle` 并在所有入口强制核验真实 `kernel_sha256`/`rootfs_sha256` 与 `verified_owner == 0`；实验态 `uffd.rs` 补齐 `SO_PEERCRED`、溢出/对齐/边界校验并清零 8 处 `clippy::manual_is_multiple_of`；
  - **B7 (`manifest.rs`)**：拒绝 `ExpectedSession::Version(0)`；
  - **B8 (`execution.rs`/`scheduler.rs`)**：非终态 `Paused` 且 `is_reclaimed && is_pending_release` 纳入 cleanup 工作流（`DrainReleasingSlot`）；
  - **B9 (`DataDrain`)**：`lease_sc == None` 时 `known_exit = false`，强制校验 `host_routes_drained`；`DataDrain/Contract.lean` 收紧为精确 `↔`；
  - **B10 (`snapshot_store.rs`/`snapshot_bundle.rs`/`snapshot_policy.rs`)**：`SnapshotStore::begin` 采集 `start_epoch` 并在 `SnapshotStage::publish` 传入 `Some(self.start_epoch)`，`cache_epoch_permits_install(None, Some(_))` 改为 `false`，`BundleIntegrity/Contract.lean` 收紧为精确 `↔`。
- **分层验证证据（代码候选 `475cfc8a`）**：
  - *独立对抗 CR*：`CR-Phase0-Full`（`pro` 模型）Round 2 **`VERDICT: PASS`**（Redlines 1–5 = `0`、prod `unwrap`/`expect`/`panic!` = `0`、Lean `sorry`/`admit`/`native_decide`/自定义 `axiom`/`have _` = `0`、`Cargo` 改动 = `0`）；
  - *离线单测与检查（`ning` `slot-1`）*：`cargo fmt --all -- --check`、`clippy --workspace --all-targets --offline --locked -- -D warnings`（0 警告）、`scripts/check-v03-core.sh`、`test_hot_fanout.py`、`sandbox-controller-core`、`sandproof-controller-service --lib`（518/518，2 ignored）、`iron_triangle_retention`（2/2）、`sandproof-host-service`（55/55 lib + 全集成测试）、`sandproof-protocol`（全绿）、`sandproof-guest-runtime`（131/131 lib + 全集成测试）、`sandproof-guest-service --lib`（530/530，75 ignored，含 B5 `branchd_sdk_251_files_and_proc_root`）与 `--test session`（14/14）、`sandproof-node`（241/241，17 ignored）、`sandproof-server`（54/54，13 ignored）；`sandbox-runtime` 在 ext4 上 259 passed / 49 failed（45 个为 `same XFS filesystem`、4 个为 `snapshot_store::tests` 的真实 `FICLONE` 检查，含 `b10_stage_publish_does_not_clear_concurrent_failure_barrier` 需 XFS 验证），**11/11 `template_create::tests`（含全部 5 个 `b6_*`）通过**；
  - *确定性崩溃矩阵*：`deterministic_crash_matrix`（3/3）、`promote_crash_matrix`（7/7）、`m2_prewarm_and_template_crash_matrix`（4/4）；
  - *全量 Lean（`ning` `slot-1`）*：对干净提交 `475cfc8aff3170abdebd828e50855760caba25b0`（`--base c64071c6fc95fd9762a616920e080e707c55ebdd`）执行 `qedup sync`（`units=688, properties=400, boundaries=12`）与 `qedup verify --full --accept-coverage aa491a18d9f2f74f6676933caec9d479c1328247bd5f2326bc9053ace84bb355 --pin --jobs 8`：**`status: passed`、`49/49` 单元通过、`gaps: []`、`execution.gaps: []`、耗时 `447s`**，钉住清单 **`df501d5bbc26c0c88c7e88d740219d1600966757918d2890e6d2eb6fcd9a5a5b`**；`qedup bounds` 为 **400/400 `own_L3`**（**398/400 `eff_L3`**、2 条 `L0:ReviewedBoundary` 为端到端包络与可达性见证）、**12** 条纯外部边界。

#### Route B Phase 1：清零生产哑参 / 死根、收紧 17 份单元规约、`CrossServiceLiveness` 去字面 `true` 与 `External` 透明审计（`integration` · 11 个被验 Crate · **408/408 `own_L3`**，**406/408 `eff_L3`**，12 条纯外部边界）

本阶段仅合入 `integration`（`main` 仍保持 `e9b221c5`，不晋升、不打标）。全部 **8 条**新增定理与 **33 条**收紧/去假规约均通过 `qedup` 内核检查（`Truly deleted = []`），**0 真实 `sorry` / 0 `admit` / 0 `native_decide` / 0 未登记 `axiom` / 0 `have _h` 死绑定 / 0 新增外部公理**，外部 TCB 严格维持 **12 条纯外部原语契约**；`tools/check_external_tcb.py` 已接入 `scripts/check-v03-core.sh` 作为 CI 门禁：

- **Worker-1A（Center + Protocol 清哑参与收紧规约）**：消除 `center/core/src/lifecycle/{resume,unloaded}.rs`、`center/store/src/{authority.rs,store.rs,authority/lifecycle.rs}`、`center/service/src/{deployment/carrier_append.rs,lifecycle_continued.rs,lifecycle_dispatch.rs}` 与 `shared/protocol/src/lifecycle/manifest.rs` 中的哑参/旁路（含 `CenterAuthority::attach_observed` 保留 CAS 修订钉定与 `registration_matches` 校验、不重读）；收紧 `Protocol/Lifecycle`、`CenterCore/{Leaf,ValidityProof}`、`CenterService/LifecycleDispatch` 规约；新增 **`unit:center_core::leaf#sandbox_phase_of_exhaustive`** 与 **`unit:center_service::lifecycle_dispatch#decide_reconcile_terminal_observation_not_ready_iff`**。
- **Worker-1B（Host + Guest 清哑参/`debug_assert_eq!`/死根与收紧规约）**：消除 `snapshot_material_retirement.rs`、`template_create.rs`、`branchd/registry.rs`、`branch_ns.rs`、`retirement.rs`、`DeltaBoxGuard`（`deltabox_guard.rs`/`recording.rs`/`window.rs`/`native_retirement.rs`）、`startup_inventory.rs`（`host_slot_requires_launch_options` 迁出 `feature = "durable"` 供无 durable Charon 抽取并单行委托）与 `full/unloaded.rs` 中的哑参/`debug_assert_eq!`/死根；`handle_ingress`/`handle_egress` 显式标注预留给 Phase 3 M4 `#1351`；收紧 `BundleIntegrity`、`RestoreLineage`、`RetirementPlan`、`BranchPath`、`StateMachine`、`PauseCommit`、`Resume`、`FullCapture`、`StartupInventory`、`TemplateRestore`、`DeltaBoxGuard` 规约。
- **Worker-1C（`proofs/External/**` 隐形 TCB 透明化 + `ContentDigest` 修复）**：将 `External/SandproofCenterCore/TypesExternal.lean` 与 `EndToEndTcbEnvelope.lean` 中的 `ContentDigest` 从 `String` 修正为 `Aeneas.Std.Array Std.U8 32#usize`；新增 `proofs/Properties/ExternalBridgeEquiv.lean`（**5 条**零 `sorry` 桥接定理：`effect_id_command_bridge_equiv`、`incarnation_id_checked_next_bridge_equiv`、`capture_handoff_may_stop_original_bridge_spec`、`capture_handoff_commit_bridge_spec`、`unload_outcome_continued_bridge_spec`；其中 `CaptureHandoff::commit` 与 `UnloadOutcome::continued` 尚无直接 Aeneas 抽取对应体，现按 Rust 源码逐字段/逐构造器证明等价，待后续 Charon 批处理直接抽取）；新增 `tools/check_external_tcb.py`（审计 **20** 个 `@[rust_type]`、**36** 个 `@[rust_fun]` 与 **5** 条桥接定理，禁止 `axiom`/`sorry`/`admit`/`native_decide`/`unsafe`/`partial`/`opaque`/`extern`/`implemented_by`）。
- **Worker-1D（`CrossServiceLiveness.lean` 去字面 `true` 重构）**：在 `internal_health.rs` 导出并验证纯函数 `available_resource`（新增 **`unit:controller_service::lifecycle_inbox#available_resource_exact`**）；重构 `proofs/Properties/CrossServiceLiveness/CrossServiceLiveness.lean` 中全部字面 `true` 跨服务定理，改为绑定共享状态结构体、结构推导函数与真实抽取的 `available_resource`。
- **分层验证证据（代码候选 `116e1f36`）**：
  - *独立对抗 CR*：`CR-Phase1-Full`（`pro` 模型）Round 1 发现 3 项非 Lean 阻塞项（`shared/protocol/src/lifecycle/promote_diff.rs` 重复零调用 `validate_diff_manifest` 传硬编码 `false, false, false`、`carrier_append.rs` 二次 `read()` 丢失 CAS pin、`tools/check_external_tcb.py` 缺 `extern`/`implemented_by`）；已在 `fb6eaed3`–`116e1f36` 全部修复，Round 2 返回 **`VERDICT: PASS`**（Redlines 1–5 全部为 `0`、prod `unwrap`/`expect`/`panic!` = `0`、`Cargo` 改动 = `0`）；
  - *离线单测与检查（`ning` `slot-1`）*：`cargo fmt --all -- --check`、`clippy --workspace --all-targets --offline --locked -- -D warnings`（0 警告）、`scripts/check-v03-core.sh`（180 份文档、`external_tcb_check: OK (rust_types=20, rust_funs=36, bridged=5, forbidden=0)`、5/5 核 crate）、`tools/check_external_tcb.py --self-test`（7/7 OK）；`sandproof-center-core`（64+2）、`sandproof-center-store --lib`（10/10）、`sandproof-center-service --lib`（117 passed / 10 failed — 10/10 均为 `SANDPROOF_REDIS_SERVER` 缺失）、`sandproof-protocol`（全绿）、`sandbox-controller-core`（224+7）、`sandproof-controller-service --lib`（523/523，2 ignored）、`sandproof-host-service`（全绿）、`sandproof-node`（241/241，17 ignored）、`sandproof-server`（54/54，13 ignored）、`sandproof-guest-runtime`（全绿）、`sandproof-guest-service --lib`（531/531，75 ignored）与 `--test session`（14/14）；`sandbox-runtime --lib` 在 ext4 上 260 passed / 50 failed（48 个显式报 `same XFS filesystem`/`FICLONE`/`reflink`/`EOPNOTSUPP`，其余 2 个观测/变更用例亦因 clone 返回 `EOPNOTSUPP` 提前终止）；
  - *确定性崩溃矩阵*：`promote_crash_matrix`（7/7）、`m2_prewarm_and_template_crash_matrix`（4/4）、`deterministic_crash_matrix`（3/3）；
  - *全量 Lean（`ning` `slot-1`）*：对干净提交 `116e1f3657055df39250fe754a659d97f7000c67`（`--base 4935b968bb9f788e5d63a1b22db40e63c528aa0c`）执行 `qedup sync`（`units=688, properties=408, boundaries=12`）与 `qedup verify --full --pin --jobs 8 --accept-coverage e483544ee81c61df41e8944bdccb9a424db976bc1cb5b00f67006142597520b1 --json`：**`status: passed`、`50/50` 单元 `checked`、`gaps: []`、`execution.gaps: []`、耗时 `463s`**，钉住清单 **`fe78b7181c588f36357388f46707a922d62ac677a3001fd008660d601e86ceb2`**；`qedup bounds --json` 为 **408/408 `own_L3`**（**406/408 `eff_L3`**、2 条 `L0:ReviewedBoundary` 为端到端包络与可达性见证）、**12** 条纯外部边界。

---


### 3. 历史切片与过程覆盖流水

`2026-12-08` 之前按 PR / 切片记录的全部历史证明与实机证据完整保留在 [历史证明覆盖流水](proof-coverage-history.md)（只读历史记录，各自绑定原提交与输入，不自动背书当前 `main`）。
