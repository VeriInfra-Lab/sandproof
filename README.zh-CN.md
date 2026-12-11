# CertiBox

[English](README.md) · **简体中文**

**CertiBox** 是一个基于 Rust 与 Lean 4 构建的**形式化验证、崩溃安全有状态沙箱系统**。面向长周期 AI Agent 与有状态计算负载，CertiBox 在控制面崩溃重启、请求重试与并发数据面写入交错下，提供机器检查保障的暂停卸载、无损恢复、安全材料回收以及零内核补丁的高密度热分支隔离。

> **命名说明**：为保持已钉住的 135 条形式化证明清单与构建缓存稳定，仓库内 Rust crate 与代码路径暂保留历史前缀 `sandproof-*`。

---

## 核心架构

CertiBox 在统一的可验证控制面与宿主运行时底座上提供两种互补运行模式：

```text
                       ┌───────────────────────────────────────────┐
                       │           中心控制面 (Center)             │
                       │  全局授权 · 租约 · 操作键幂等 · Redis(V1/V2)│
                       └─────────────────────┬─────────────────────┘
                                             │ mTLS RPC + Operation Keys
                       ┌─────────────────────▼─────────────────────┐
                       │          宿主控制器 (V3/V4/V5/V8)         │
                       │  持久收件箱 · SQLite · 在途写入排空       │
                       │  单次激活围栏 · 恢复材料精确回收          │
                       └──────────┬─────────────────────┬──────────┘
                                  │                     │
              ┌───────────────────▼──────────┐ ┌────────▼───────────────────┐
              │ Mode 1：崩溃安全有状态微虚机 │ │ Mode 2：零内核补丁热分支   │
              │ (Firecracker + V6 Runtime)   │ │ (原生 Linux Btrfs +        │
              │ • 4 MiB 稀疏 Merkle4M 校验   │ │  Namespace + branchd)      │
              │ • syncfs + UFFD/模板快恢复   │ │ • 零内核补丁               │
              │ • 血统校验与防 PID 复用停机  │ │ • 分支 Token 常量时间鉴权  │
              │                              │ │ • root_fd 路径防逃逸       │
              └──────────────────────────────┘ └────────────────────────────┘
```

### Mode 1：崩溃安全的有状态微虚拟机
CertiBox 将全局协调（Redis 权威中心）与本地宿主执行（SQLite + Linux/KVM + Firecracker）解耦，且**不假设** Redis、SQLite、快照文件与 VMM 之间存在跨层原子事务：
- **状态连续性（`LC-G1`）**：`Unload` 接纳后先排空全部在途数据租约并撤回写路由，再进入 Freeze；在同一冻结区间内一致捕获全量内存、VM/设备状态与私有磁盘（结合 4 MiB 稀疏 `Merkle4M` 完整性校验、`syncfs` 与 UFFD/模板快恢复），然后卸载旧执行实例。
- **唯一执行权威（`LC-G2`）**：每次恢复推进单调执行代（incarnation），配合单次激活围栏与客户端操作键幂等查询，杜绝重复请求、迟到回执或旧执行者导致的脑裂双活。
- **安全材料回收（`LC-G3` / `LC-G4`）**：卸载后立即释放运行槽位，同时维持恢复材料引用闭包，确保正在被恢复流程、运行 VM 或活跃连接依赖的材料绝不提前删除。

### Mode 2：零内核补丁高密度热分支（`branchd`）
面向原生 Linux 内核上的高密度瞬时分支场景，CertiBox 结合 Btrfs Copy-on-Write、Linux Namespace 隔离与来宾守护进程 `branchd`：
- **销毁即刻拒绝**：分支注销后，所有 HTTP 路由（含 `/health`、`/init` 与受保护接口）均无条件返回 `401 Unauthorized` 并关闭连接，已颁发 Token 立即失效。
- **跨分支强隔离**：常量时间 SHA-512 Token 校验、基于 `root_fd` 的路径穿越拦截与 40 跳符号链接环路保护（绝对符号链接强制重锚定至分支根），以及按分支命令表隔离的进程信号控制。

---

## 机器检查的形式化验证

CertiBox 通过 **`qedup` v1.0** 编排 **Charon + Aeneas**，直接将**真实生产 Rust 代码**抽取为 Lean 4.31 程序并完成内核级证明（[proofs/](proofs/README.md)）。全仓全部已证性质均通过 Lean 4 内核检查：**0 `sorry`、0 `admit`、0 `native_decide`、0 未登记 `axiom`**。

### 证明覆盖总览（`135 / 135 own_L3`，`134 / 134 eff_L3`）

| 层次 | 抽取的生产 Rust Crate | Lean 4 机器检查保障（`L3:KernelProved`） | 定理数 |
|---|---|---|---:|
| **顶层抽象模型** | *（纯 Lean）* | `LC-G1` 状态连续性、`LC-G2` 唯一执行、`LC-G3` 安全材料保留、恢复血统单调唯一性 | 5 |
| **V1 中心核心** | `sandproof-center-core` | 生命周期版本单调性、操作重放幂等与冲突拒绝、`StateLost` 不可逆、卸载/恢复相位投影、容量与高水位防溢出 | 20 |
| **V2 中心存储** | `sandproof-center-store` | `BoundedWriter` 帧长与防溢出、不确定 CAS 必升围栏、重放耐久确认、三步恢复才解围栏 | 10 |
| **V3 / V4 本地核心** | `sandbox-controller-core` | 宿主槽位分配与释放（`reduce_slot`）、`PauseContinue` 失败保活（M1）、`Resume` 准入、`PauseCommit` 停机交接、`handle_file_write` 写门禁 | 24 |
| **V5 本地服务** | `sandproof-controller-service` | 恢复激活写一次与重载禁令（M2）、退役完备与 Pin 闭包门禁（M3）、`FullCapture` 非终态停机保护、`InboxAdmission` 寿命不续期 | 19 |
| **V6 宿主运行时** | `sandbox-runtime` | 快照包与稀疏 `Merkle4M` 完整性/防溢出、`RestoreIntent` 与 `diff_parent` 血统/单次激活、`(pid, start_time_ticks, boot_id)` 防 PID 复用停机守卫 | 23 |
| **V8 并发写排空** | `sandproof-controller-service` | `DataLease` 引用计数与 `local_routes_dropped` 排空、`Unload`/续期撤销判定、Freeze 前置排空门禁（已接入 `LC-G1`） | 9 |
| **Mode 2 `branchd`** | `sandproof-guest-service`、`sandproof-guest-runtime` | 已注销分支全路由无条件 401、常量时间鉴权/注册/跨分支 PID 信号隔离、`root_fd` `..` 越权拦截与 40 跳 symlink 重锚定 | 14 |
| **V9 系统总装** | *跨 crate 组合证明* | Mode 1（`LC-G1..G4`、M1–M3、V1–V6、V8）+ Mode 2（`branchd`）统一主定理（`V9SystemCompositionMaster`）与显式 TCB 包络（`V9EndToEndWithTcbBoundaries`） | 11 |
| **合计** | **7 个生产 Rust Crate** | **135 条 `own_L3`（134 条纯 `eff_L3` + 1 条显式 TCB 包络）** | **135** |

### 显式、窄化的 TCB 边界（14 条类型化契约）

CertiBox 不使用隐藏全局公理，所有剩余可信计算基（TCB）均以 `@[qedup.boundary]` 类型化契约显式登记在 [EndToEndTcbEnvelope.lean](proofs/Properties/EndToEndTcbEnvelope.lean) 中（可通过 `qedup bounds` 透明审计）：
- **宿主执行原语（`S-C1..S-C6`，6 条）**：Linux 内核/KVM、Firecracker VMM 冻结/恢复/停机原语、文件系统原子性与 SHA-256/SHA-512 密码原语（V6 Rust 策略、血统与防 PID 复用逻辑已提升至 L3 证明）。
- **外部存储与未验证扩展隔离（8 条）**：Redis 持久边界（3 条）、SQLite 持久边界（1 条）以及核心验证模式下的 4 处扩展回调 no-op 边界。

精确的提交绑定、钉住的 `qedup` 清单哈希与实机 KVM E2E 验收记录统一维护于 [证明覆盖记录](docs/proof-coverage.md#current-status)。

---

## 仓库结构

| 目录 | 职责 |
|---|---|
| `proofs/` | 现役 `qedup` v1.0 四空间验证工作区（`Models/`、`Contracts/`、`Units/`、`Properties/`），覆盖 7 个 Rust crate |
| `sandbox-center-core/`、`sandbox-center-store/` | 中心纯决策核心与 Redis 权威持久化协调 |
| `controller-core/`、`controller-service/` | 宿主本地状态机、SQLite 持久化、并发写排空与生命周期编排 |
| `sandbox-runtime/`、`sandbox-node/` | Firecracker 微虚机运行时、稀疏 `Merkle4M` 快照库、UFFD/模板恢复与防 PID 复用进程控制 |
| `sandbox-guest-core/`、`sandbox-guest-runtime/`、`sandbox-guest-service/` | 来宾守护进程（`branchd`）、Btrfs/Namespace 路径隔离与分支鉴权平面 |
| `sandbox-protocol/`、`sandbox-internal/`、`sandbox-data-transport/`、`sandbox-stream-codec/` | 线协议、mTLS 内部 RPC 与数据面帧编解码 |
| `sandbox-api/`、`sandbox-center-service/`、`sandbox-host-service/`、`sandbox-center/`、`sandbox-server/` | 公开 API 外壳、服务装配层与可运行二进制入口 |
| `scripts/`、`tools/`、`benchmarks/` | 本地/CI 校验、`qedup` 证明流程与 KVM/Terminal-Bench 评测入口 |
| `docs/` | 系统架构、模块合同、验证设计、覆盖记录与实机验收清单 |
| `SandboxModel/`、`verification/` | 历史 Lean 模型与旧版全仓抽取归档（冻结参考） |

---

## 快速校验与证明复现

### 核心 Rust 与文档检查
```sh
# 快速核心验证检查（5 个核心 crate + 文档链接/锚点检查）
bash scripts/check-v03-core.sh

# 完整 Linux 功能基线检查（需设置 SANDPROOF_REDIS_SERVER）
bash scripts/check-function.sh
```

### 复现 Lean 4 / `qedup` 形式化审计
配置好固定版本的 Lean 4.31、Charon、Aeneas 与 `qedup` v1.0 工具链后（详见 [证明操作流程](docs/proof-workflow.md) 与 [proofs/README.md](proofs/README.md)）：

```sh
qedup sync --json
qedup verify --full --pin --base origin/integration --json
qedup bounds --json
```

---

## 文档导航

完整设计与工程文档索引见 [文档目录](docs/README.md)：

- [系统架构](docs/ARCHITECTURE.md) · [模块合同](docs/module-contracts.md) · [项目蓝图](docs/project-blueprint.md)
- [形式化验证设计](docs/formal-verification-design.md) · [证明覆盖与钉住清单](docs/proof-coverage.md#current-status) · [证明操作流程](docs/proof-workflow.md)
- [系统验收清单（KVM & Terminal-Bench）](docs/testing-plan.md) · [CI 运行环境](docs/ci.md) · [开发指南](CONTRIBUTING.md)
