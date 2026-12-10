# 证明覆盖与剩余义务

[文档目录](README.md) · [验证设计](formal-verification-design.md) · [本地状态机](state-machine.md) · [证明流程](proof-workflow.md)

<a id="current-status"></a>
## 当前总览与最小验证内核基线（2026-12-08 · `main` `ad1fa8c7` / `v0.2-deltabox-functional`）

本节是全仓证明适用状态与 v0.3 冻结期验证边界的**唯一当前总览**；下文所有历史章节均绑定各自记录的源码提交与输入，不得外推至最新 `main`。

### 1. 基线快照（`main` `ad1fa8c7` / `integration` `fbc35657`）

- **工程实测状态**：PR #1256 已通过 5/5 必需检查（`pr-title`、`pr-policy`、`harbor-inputs`、`sdk-contract`，以及 `msra` 受控 E2E `r18`：DK01–DK06 6/6 与 `polyglot-c-py` / `db-wal-recovery` 2/2 全部通过，官方 Go envd 门禁；未运行实验性 `rust_envd_acceptance`）。
- **历史 Lean 资产洁净度**：全仓共有 816 份 `.lean` 与 964 份 `.lean.in`（6,422 条定理/引理），**0 `sorry`、0 `admit` 策略、0 活跃自定义 `axiom`**（仅 13 份未导入的 Aeneas `*_Template.lean` 保留原始模板占位）。历史 Open PR 的 18 个零 `sorry` 叶子证明分支（664 份唯一文件）已完整归档至远端分支 `archive/proof-vault-20261208`。
- **历史 `.sha256` 清单漂移现状**：47 份顶层 `verification/*inputs.sha256` 中仅 **3 份匹配当前 `main`**（`acceptance-inputs`、`data-drain-inputs`、`first-chain-inputs`），**44 份因后续产品/DeltaBox 改动与宽工作区闭包而漂移**（其中 6 份零生产 Rust 漂移，9 份仅 1–2 个生产 `.rs` 变化；3 份清单仍引用已删除的 `controller-service/src/controller/internal_inbox/{validation.rs,tests/validation.rs}`）。在重新验收前，旧定理只适用于各自原登记提交，不自动背书当前 `main`。
- **DeltaBox 与未验证外壳**：DeltaBox 整根检查点 / 热分支 / 历史 Fork 路径（约 3.9 万行 Rust）属于**已实测、未形式化验证的扩展层**，不宣称已在 Lean 证明。

### 2. v0.3 最小验证内核覆盖与 8 周收敛目标

本轮聚焦“暂停/卸载 → 管理服务崩溃重启 → 恢复不丢用户数据”（`LC-G1` + `LC-G2` + `LC-G3`），实行**老证明冻结不动、新证明与按需切片渐进迁入 `qedup` v1.0** 的策略：

| 模块 | 当前 `main` 真实证明状态 | v0.3（8 周）收敛定位 |
|---|---|---|
| **V0** 底座与边界（#632） | 已有大量底座与边界合同（多份绑定历史提交，存在宽清单漂移） | `status:deferred`（仅按需支持内核调用） |
| **V1** `sandbox-center-core`（#633） | **Wave 3 核心已收口（20 条 `L3:KernelProved`）**：`next_lifecycle_version`（3 条，W0-1 `#1264`）、`Leaf` 重放幂等/冲突/`running_incarnation`/`StateLost` 占优/`Unload` 相位投影/`normalized_renewal_end` 防溢出夹紧（6 条，W3-1 `#1273`）、`Transitions` unload/resume/terminal 观测与 `StateLost` 不可逆守卫（7 条，W3-2 `#1274`）、`ValidityProof` 容量边界/高水位防溢出/分配前置与单调编号预留（4 条，W3-3 `#1275`） | **核心 P0（已收口并接入 V9 总装）**：0 公理 `proofs/External/SandproofCenterCore/` |
| **V2** `sandbox-center-store`（#634） | **Wave 3 核心已收口（10 条 `L3:KernelProved`）**：`Ledger` `BoundedWriter` 防溢出/帧长边界/编码前置/写围栏拒绝/CAS 未知响应必升围栏/普通错误不清围栏（6 条，W3-4 `#1276`）、`Authority` attach/commit 门禁/重放必耐久 `ReaffirmOnly`/`recover` 三步全过才解围栏（4 条，W3-5 `#1277`）；已登记 `RedisBoundary` 外部契约 | **核心 P0（已收口并接入 V9 总装）**：0 外部依赖纯 Lean 抽取 |
| **V3** 协议与收件（#635） | 资产最厚（3,400+ 定理 + 金库 `#1229`/`#1148`/`#1128`）；W0-1 已回收金库 `#991` 单调血统模型至 `proofs/Models/RestoreLineage.lean`，W2-4（#1272）已收口 `InboxAdmission` 3 条 `L3:KernelProved` 性质并接入 V9 | **核心 P0（已收口并接入 V9 总装）** |
| **V4** `controller-core`（#636） | **Wave 1 核心已收口（22 条 `L3:KernelProved`）**：`reduce_slot`（8 条，W0-1/W1-3）、`PauseContinue` 失败保活与 M1 对照（4 条，W1-1 `#1265`）、`Resume` 准入与 `begin_resume`（5 条，W1-2 `#1266`）、`PauseCommit` `CaptureHandoff`/`commit_snapshot`/`stop_vm` 停机许可守卫（5 条，W1-4 `#1268`） | **头号 P0（已收口并接入 V9 总装）**：剩余 `validate_terminal_cleanup`（Aeneas `Iterator::find` 限制）后续按需跟进 |
| **V5** `controller-service`（#637） | **Wave 2 核心已收口（19 条 `L3:KernelProved`）**：`RestoreClaim` 写一次激活屏障 / 重载禁令 / 退役互斥（6 条，W2-1 `#1269`）、`Retirement` release 完备性 / witness 写一次 / Settled 不可变 / M3 pin 闭包门禁 / `SuccessorAdopted`（6 条，W2-2 `#1270`）、`FullCapture` 非终态停机保护 / CaptureEnd 后禁令 / unloaded 门禁（4 条，W2-3 `#1271`）、`InboxAdmission` Resume 永不续期 lifetime / 过期拒绝（3 条，W2-4 `#1272`）；已登记 `DeltaBoxNoOp`（4 处）与 `SqliteBoundary` 契约 | **核心 P0（已收口并接入 V9 总装）**：6 处纯决策保行为微拆分（含 Wave 4 `closure.rs` 调用点短路顺序修正）+ 0 公理 `proofs/External/SandproofControllerService/` |
| **V6** 宿主与执行（#638） | 仅 `snapshot_policy::accepts`（6 定理）；W0-1 已在 `proofs/Contracts/HostExecution/ScContracts.lean` 形式化登记 `S-C1..S-C6` | 显式外部合同 `S-C1..S-C6` + KVM 实测，底层 syscall/FD 延后 |
| **V7 / V8** 公开 API / 数据网关（#639/#640） | 仅 `DataDrain` / `Tunnel` / JSON 叶子；HTTP 与全异步网关未抽取 | 延后；仅保留 `DataDrain` 与显式鉴权/排空前置合同 |
| **V9** 系统组合（#641） | **Wave 4 跨模块系统总装已收口（+9 条 `L3:KernelProved`，全仓 `qedup` 共 85/85 `own_L3`）**：`PauseContinueSafety`（`LC-G1` + M1，W4-1 `#1278`）、`ResumeLineageSafety`（`LC-G2` + M2，W4-1 `#1278`）、`MaterialRetentionSafety`（`LC-G3` + M3 + `LC-G4` `#1122`，W4-2 `#1279`）、`SystemCompositionV9`（纯控制面总装 `V9SystemCompositionMaster`，`eff_L3`，0 未解边界，W4-3 `#1280`）、`EndToEndTcbEnvelope`（端到端 TCB 包络，显式暴露 14 条外部边界契约，W4-3 `#1280`） | **最终交付已收口（控制面核心 L3 完整证明；端到端运行以 14 条显式 TCB 契约 + `msra` KVM E2E 验收为前提）** |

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

---


### 3. 历史切片与过程覆盖流水

`2026-12-08` 之前按 PR / 切片记录的全部历史证明与实机证据完整保留在 [历史证明覆盖流水](proof-coverage-history.md)（只读历史记录，各自绑定原提交与输入，不自动背书当前 `main`）。
