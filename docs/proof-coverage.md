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
| **V1** `sandbox-center-core`（#633） | **0 份 Stage1 Lean**（原 `accept_lifecycle` 曾卡 Aeneas 循环提前 return） | **核心 P0**：保行为微拆并抽取 `accept_lifecycle` / `replay` / `version` |
| **V2** `sandbox-center-store`（#634） | 无当前 `AuthorityState`/`RedisLedger` Lean 精化 | **核心 P0**：单包络提交未知与重启不丢责任窄合同 |
| **V3** 协议与收件（#635） | 资产最厚（3,400+ 定理 + 金库 `#1229`/`#1148`/`#1128`），受宽清单漂移影响 | **核心 P0**：止血收口并精准回收金库高价值引理 |
| **V4** `controller-core`（#636） | 暂停前半段已有 Aeneas 切片（绑定历史提交）；**Resume / `MayHaveExecuted` / Pause 失败继续 / 材料退休无 Rust 对应 Lean** | **头号 P0**：补齐 Resume、失败继续、材料退休与 3 个必选反例 |
| **V5** `controller-service`（#637） | 已有 `WorldTransaction.commit` / `StandardRecord` 局部切片；缺少完整卸载/恢复/退休事务对应 | **核心 P0**：抽取核心同步事务决定与 pin/retire 互斥守卫 |
| **V6** 宿主与执行（#638） | 仅 `snapshot_policy::accepts`（6 定理） | 显式外部合同 `S-C1–6` + KVM 实测，底层 syscall/FD 延后 |
| **V7 / V8** 公开 API / 数据网关（#639/#640） | 仅 `DataDrain` / `Tunnel` / JSON 叶子；HTTP 与全异步网关未抽取 | 延后；仅保留 `DataDrain` 与显式鉴权/排空前置合同 |
| **V9** 系统组合（#641） | **0 份 `S × O × C × H × J × Q` 组合 Lean** | **最终交付**：零 `sorry` 顶层 `LC-G1/G2/G3` 组合主定理 |

---


### 3. 历史切片与过程覆盖流水

`2026-12-08` 之前按 PR / 切片记录的全部历史证明与实机证据完整保留在 [历史证明覆盖流水](proof-coverage-history.md)（只读历史记录，各自绑定原提交与输入，不自动背书当前 `main`）。
