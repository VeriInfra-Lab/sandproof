# VeriNest

[English](README.md) · **简体中文**

[![Lean 4.31](https://img.shields.io/badge/Lean%204.31-385%2F385%20L3%20Proved-2ea44f)](#机器检查的形式化验证)
[![Zero Sorry](https://img.shields.io/badge/Proof%20Integrity-0%20sorry%20%C2%B7%200%20Rust%20TCB%20Placeholders-0969da)](#显式经删除反证的-tcb-边界)
[![Mode 1 KVM](https://img.shields.io/badge/Mode%201%20Launch-94.7%20ms%20(33x%20vs%20Cold)-6f42c1)](#实机评测与故障注入结果)
[![Mode 2 Rollouts](https://img.shields.io/badge/Mode%202%20Density-425.9%20rollouts%2Fmin%20%C2%B7%200.31%20MiB-d97706)](#实机评测与故障注入结果)

**VeriNest** 是一个基于 **Rust** 与 **Lean 4** 构建的**形式化验证、崩溃安全双模有状态沙箱系统**，面向长周期 AI Agent、强化学习（RL）多分支探索与有状态计算负载。针对“重型 MicroVM 启动慢、内存重、暂停恢复控制面易出错”与“轻量容器隔离弱、进程崩溃即丢状态”的经典矛盾，VeriNest 在统一的形式化验证控制面与跨层 **`Promote`** 协议之上，融合了 **Mode 1（崩溃安全有状态 MicroVM）** 与 **Mode 2（零内核补丁高密度热分支）**。

---

## 核心亮点

- **跨 11 个生产 Rust Crate 的 385 / 385 `L3:KernelProved` 定理**：通过 **`qedup` v1.0** 编排 **Charon + Aeneas** 直接抽取**真实生产 Rust 代码（657 个函数 / 31,897 行抽取 Lean）**，配合 **96 份手写 Lean 证明（33,684 行）** 经 Lean 4.31 内核完整检查：**0 `sorry`、0 `admit`、0 `native_decide`、0 未登记 `axiom`、0 条 Rust 占位边界、0 死绑定**。
- **真实抽取状态机滞步精化、有界活性与闭环可达性**：顶层证明串联 `LC-G1..G4`（状态连续性、唯一执行权威、安全材料回收、不可逆销毁）、过渡态有界活性、直接驱动真实抽取 Rust 函数的滞步精化（含显式 `crash` + `recover` + `Promote`）、`Center ↔ Host` 跨服务活性、冷启动槽位盘点完备性、全 12 指令崩溃路由总表、宿主调度器静止无空转，以及机器检查的全生命周期可达性见证（`V9EndToEndReachabilityWitness`）。
- **捕获并根除 33 项真实生产 Bug**：覆盖全部证明规约与外围 Rust 调用点的对抗审计捕获 **29 项缺陷（7 Critical / 13 High / 9 Medium）**（PR #1307/#1308，补齐 **73 项回归单测**），真机长程 Agent 实测挖出 **2 项运行期缺陷**（PR #1323：满槽暂停 `Resume` 429 死锁与空闲暂停 SQLite 自旋），全窗口随机 Mid-Pause `SIGKILL` 压测再挖出 **2 项崩溃恢复缺陷**（PR #1333/#1335）——**33/33 全部修复**并配套 12 指令确定性崩溃矩阵（PR #1336）与精确双向 `↔` Lean 4 契约。
- **零重依赖 Python SDK、统一 CLI 与原生 stdio MCP（`sdk/python/`）**：完全构建在已验证 Rust 内核之外（零 TCB 膨胀），提供 `verinest doctor`/`init`/`up`/`down`/`tls renew` 本地运维编排、支持 Mode 1 + Mode 2 + `Promote` 的 Python 3.11+ 客户端，以及面向 `agy`/Claude Code/Codex 的 10 工具原生 stdio MCP 服务。
- **33.0× 加速 MicroVM 启动与 0 字节崩溃丢失（Mode 1）**：在 XFS 上，2 GiB Firecracker 启动由 **3,121.5 ms 降至 94.7 ms**（File Lazy），UFFD 按需分页将单 VM 宿主内存由 **159.7 MiB 压至 9.85 MiB（降低 16.2×）**；4 GiB 模板 XFS `FICLONE` 暂存仅需 **10.22 ms**，10 GiB 稀疏 `Merkle4M` 校验仅需 **32.21 ms**；实机 KVM **6 组强制崩溃故障注入（`DK01–DK06`）6/6 通过**且全部 `exact_cleanup: passed`。
- **零内核补丁 425.9 Rollouts/min 与崩溃安全 `Promote`（Mode 2）**：基于原生内核 Btrfs COW + Linux Namespace + `sandproof-branchd`，在真实 Python 仓库（`bottlepy/bottle`，206 项单测/胜出分支）`G=64` 并发探索下达到 **425.9 rollouts/min**，单分支来宾 PSS 仅 **0.31 MiB**（含完整 KVM 宿主内存仅 **17.1 MiB/rollout**）——吞吐为调优 MicroVM-per-branch 基线的 **2.38×**、宿主内存低 **12.5×**，吞吐为 Docker 容器沙箱的 **7.5×**；经形式化验证的 `Promote` 将胜出分支晋升至持久 Mode 1 在 `G=64` 下仅引入 **6.3% 均摊开销**，且 `SIGKILL` 下 **100% 0 字节丢失**。

---

## 5 分钟快速上手

安装零第三方重依赖的 Python 3.11+ 统一 CLI、SDK 与原生 stdio MCP 服务（详见 [5 分钟快速上手指南](docs/quickstart.md)）：

```sh
pip install -e sdk/python

# 1. 检查宿主机 KVM、cgroup v2、XFS prjquota、依赖二进制与 108 字节 Jailer sun_path 预算
verinest doctor

# 2. 一键初始化本地 mTLS 证书与配置，拉起 Redis + Host + Center
#    （自动等待 GET /sandproof/readyz 节点健康且模板缓存就绪）
sudo verinest up --data-dir /var/lib/verinest --template /path/to/template-dir --slots 2 --inbox-sessions 4

# 3. 通过统一 CLI、Python SDK 或原生 stdio MCP 使用
SB=$(verinest create --template base)
verinest exec "$SB" -- "uname -a"
verinest pause "$SB" && verinest resume "$SB"

# 一行接入 Coding Agent（agy / Claude Code / Codex）
agy mcp add --env "VERINEST_URL=http://127.0.0.1:3000" \
  --env "VERINEST_API_KEY=$(cat /var/lib/verinest/run/api.key)" verinest -- verinest mcp

# 4. 零残留停止并校验无遗留进程、挂载与 cgroup
sudo verinest down --data-dir /var/lib/verinest
```

```python
from verinest import VeriNestClient

client = VeriNestClient("http://127.0.0.1:3000", api_key=open("/var/lib/verinest/run/api.key").read().strip())
with client.create(template="base") as sb:
    sb.write_file("/workspace/state.txt", "persist-ok\n")
    sb.pause()   # 经 Lean 4 证明的崩溃安全持久化卸载
    sb.resume()  # 跨管理面 SIGKILL / 重启 0 字节丢数据续跑
    assert sb.read_file("/workspace/state.txt") == "persist-ok\n"
```

---

## 系统架构

> **命名说明**：内部底层 Rust crate 与二进制沿用 `sandproof-*` 引擎命名，以保持形式化验证抽取符号与钉住证明清单的稳定。

VeriNest 将全局权威协调与本地宿主执行彻底解耦，且**不假设** Redis、SQLite、XFS/Btrfs 快照与 Firecracker 之间存在跨层原子事务：

```text
                       ┌────────────────────────────────────────────┐
                       │         中心权威控制面 (V1/V2)             │
                       │  Center Core · 单调生命周期版本 · 操作键   │
                       │  幂等重放 · Redis CAS + AOF 持久化围栏     │
                       └─────────────────────┬──────────────────────┘
                                             │ mTLS RPC + 协议不变式 (V3)
                       ┌─────────────────────▼──────────────────────┐
                       │          宿主控制器 (V4/V5/V8)             │
                       │  SQLite 持久收件箱 · 冻结前在途写入排空    │
                       │  单次激活围栏 · Promote 日志 · 材料精确 GC │
                       └──────────┬──────────────────────┬──────────┘
                                  │                      │
             ┌────────────────────▼──────────┐  ┌────────▼─────────────────────┐
             │ Mode 1：崩溃安全有状态微虚机  │  │ Mode 2：零内核补丁高密度分支 │
             │ Firecracker + Jailer + XFS    │  │ 原生 Linux Btrfs + NS +      │
             │ • TemplateSnapshotCreate      │  │ sandproof-branchd            │
             │   (File Lazy / UFFD 按需分页) │  │ • 零内核补丁                 │
             │ • 4 MiB 稀疏 Merkle4M 校验    │  │ • 常量时间 SHA-512 Token鉴权 │
             │ • 严格定序 restore-intent /   │  │ • 持久 root_fd + pidfd 绑定  │
             │   restore-loaded 与血统校验   │  │ • nsenter env_clear() 防逃逸 │
             │ • 防 PID 复用停机守卫         │  │                              │
             └────────────────────▲──────────┘  └────────┬─────────────────────┘
                                  │                      │
                                  └── 形式化验证 Promote ┘
                    Idle → WinnerPinned → Mode1Applying → Mode1Committed → Settled
                         (SQLite WAL 事务持久化 · SIGKILL 零丢失)
```

### 双模协同与跨层 `Promote`

- **Mode 1（崩溃安全有状态微虚拟机）**：通过冻结前在途数据租约排空与写路由撤回（`DataDrain` + `AccessGate`）保证 **状态连续性（`LC-G1`）**；通过单调执行代围栏与写一次恢复认领保证 **唯一执行权威（`LC-G2`）**；通过引用闭包与退役清单保证 **安全材料保留（`LC-G3`）**；并通过 **不可逆销毁（`LC-G4`）** 确保历史卸载不干扰当前活跃连接。
- **Mode 2（零内核补丁瞬时热分支）**：在宿主机隔离的 KVM MicroVM 内利用原生 Btrfs 子卷、Linux Namespace 与 `sandproof-branchd` 运行高密度推测分支。分支注销后全部 HTTP 路由（含 `/health`）无条件返回 `401 Unauthorized`；`Arc<OwnedFd>` 持久 `root_fd`、40 跳绝对/相对符号链接重锚定、`pidfd` 绑定、`0o600` + `SO_PEERCRED` 控制 UDS 以及 `env_clear()` 后置环境变量注入全面封堵跨分支与容器逃逸路径。
- **跨层 `Promote`**：通过 5 态纯状态机（`promote.rs` + `promote_journal.rs`）将 Mode 2 胜出分支安全晋升为持久 Mode 1 沙箱，机器检查证明在 Mode 1 持久提交落盘前绝不删除 Mode 2 胜出数据，在任意时刻发生 `SIGKILL` 均可幂等恢复、零数据丢失。

---

## 实机评测与故障注入结果

以下所有结果均在同一台裸金属 KVM 评测机（`msra`：96 vCPU AMD EPYC 9V74、377 GiB 内存、Firecracker 1.16.1 + Jailer、`/e2` XFS 持久存储）上实测得到。

### 1. Mode 1 微虚拟机性能与崩溃故障回归（已对齐最新 `integration` `e63ce5f0` 实测）

| 配置（`msra`，`/e2` XFS，4 MiB 脏内存） | 创建 P50 | 首轮 Diff 暂停 P50 | 恢复 P50 | 单 VM 宿主 RSS | 崩溃丢失 |
|---|---:|---:|---:|---:|---:|
| Firecracker 冷启动（512 MiB / 2 vCPU） | 3,110.3 ms | — | — | 124.23 MiB | 0 B |
| **VeriNest Mode 1 — File Lazy（512 MiB）** | **110.8 ms** *(28.1×)* | **204.9 ms** | **146.8 ms** | **26.79 MiB** | **0 B** |
| **VeriNest Mode 1 — UFFD Lazy（512 MiB）** | **152.5 ms** *(20.4×)* | **402.0 ms** | **189.1 ms** | **9.90 MiB** *(降 12.5×)* | **0 B** |
| Firecracker 冷启动（2048 MiB / 2 vCPU） | 3,121.5 ms | — | — | 159.73 MiB | 0 B |
| **VeriNest Mode 1 — File Lazy（2048 MiB）** | **94.7 ms** *(33.0×)* | **196.4 ms** | **143.1 ms** | **26.52 MiB** *(降 6.0×)* | **0 B** |
| **VeriNest Mode 1 — UFFD Lazy（2048 MiB）** | **156.6 ms** *(19.9×)* | **464.4 ms** | **250.7 ms** | **9.85 MiB** *(降 16.2×)* | **0 B** |

`e63ce5f0` 其余同机实测验证指标：
- **XFS `FICLONE` 模板暂存（2 GiB 内存 + 2 GiB rootfs + 4 MiB 状态，`--release`）**：**10.22 ms**（`template_create` 5/5 通过）。
- **10 GiB 稀疏 `Merkle4M` 完整性校验（367 MiB 实际分配，`--release`）**：**32.21 ms**（有效分配吞吐约 11.4 GiB/s，`merkle` 6/6 通过）。
- **活跃负载 UFFD 密度扩展（512 MiB/VM + 4 MiB 活跃脏写与文件写入）**：稳定扩展至 **N = 32 并发 VM**，单 VM 活跃宿主内存仅 **34.4 MiB**（16 GiB 虚拟内存仅占 **1,102 MiB 物理内存**，**0 UFFD 错误**）。
- **强制实机 KVM 崩溃故障组（`DK01–DK06`）**：`e63ce5f0` **6 / 6 全部通过**且 **6 / 6 `exact_cleanup: passed`**（执行清单 `4a280c03c10c9bdf...`）；同步通过 **48 / 48** 实时 Redis C1 AOF 集成测试、**642 / 642** Mode 2 安全测试与 **239 / 239** V4/V5 `Promote` 及审计回归测试。

### 2. Mode 2 高密度 Agent/RL 多分支探索与同机对比（`G = 64`）

在 `msra` 上运行真实代码修复 + 多次回滚负载（`bottlepy/bottle`，258 文件，206 项单测/胜出分支，`K = 5` 轮，`G = 64` 并发轨迹）：

| 系统（`msra` 同机实测） | 吞吐 (`G=64`, rollouts/min) | 中途检查点 P50 | 回滚 P50 | 单轨迹宿主内存 | 暂停态 `SIGKILL` 崩溃持久性 |
|---|---:|---:|---:|---:|---|
| **VeriNest Mode 2（KVM 内 Btrfs + `branchd`）** | **425.9** *(35.5 turns/s)* | **32.3 ms** | **83.0 ms** | **17.1 MiB** *(来宾 PSS 0.31 MiB)* | 推测探索层（外层 KVM 隔离） |
| **VeriNest Mode 2 + 验证 `Promote`（Warm）** | **399.2** *(仅增 6.3%)* | **32.3 ms** | **83.0 ms** | **17.9 MiB** | **0 B 丢失**（206/206 全过；133.4 ms 恢复） |
| VeriNest Mode 1（每分支独立 512 MiB 微虚机） | 66.9 | 5,730.3 ms | 993.0 ms | 86.9 MiB | **0 B 丢失**（形式化验证 + DK01–DK06） |
| E2B Embed（Firecracker v1.17 + UFFD 调优） | 179.1 | 3,557.6 ms | 439.4 ms | 213.9 MiB *(总计 13.7 GiB)* | 无管理面崩溃持久性证明 |
| OpenSandbox（Docker + `execd` v1.3.0） | 56.9 | — | 14,687.5 ms | 10.9 MiB *(容器 cgroup)* | **`FAIL_STATE_LOST_ON_SIGKILL`**（内存态全丢） |

> **`Promote` 均摊分析**：将胜出轨迹晋升至持久 Mode 1 的热/冷 P50 耗时分别为 **605.5 ms / 697.9 ms**（`SIGKILL` 恢复仅 **133.4 ms**，5/5 次故障注入 100% 零丢失），在 `G = 64` 批量探索下仅增加 **6.3% / 7.2%** 总端到端耗时。

---

## 机器检查的形式化验证

VeriNest 通过 **`qedup` v1.0** 编排 **Charon + Aeneas** 直接将**真实生产 Rust 代码**抽取为 Lean 4.31 并完成内核级证明（[proofs/](proofs/README.md)）。全仓全部性质均经 Lean 4 内核检查：**0 `sorry`、0 `admit`、0 `native_decide`、0 未登记 `axiom`、0 死绑定 `have _h`**。

### 分 Crate 证明覆盖总览（`385 / 385 own_L3`，`383 / 385 eff_L3`）

| 层次 / 生产 Rust Crate | 非测试 / 总 Rust LoC | 抽取函数 / 抽取 Lean LoC | 手写 Lean 文件 / 行数 | 已证定理 (`L3`) | 核心机器检查保障 |
|---|---:|---:|---:|---:|---|
| `sandproof-protocol` (V3) | 3,549 / 7,994 | 33 / 2,243 | 3 / 1,884 | 14 | 代次单调递增、拒 `Version(0)`/`Absent`、Create/Unload/Destroy/Resume 精确观测与清单上界 |
| `sandproof-center-core` (V1) | 4,299 / 9,904 | 38 / 2,021 | 12 / 3,063 | 46 | 生命周期版本单调、幂等重放、`StateLost` 不可逆、全量状态/配额、分拆执行槽恢复、续期压缩与销毁槽位恒保留 |
| `sandproof-center-store` (V2) | 1,703 / 6,223 | 12 / 305 | 4 / 283 | 10 | `BoundedWriter` 帧长防溢出、不确定 CAS 写围栏、重放耐久确认、三步恢复解围栏 |
| `sandproof-center-service` (V1) | 22,465 / 48,074 | 14 / 704 | 2 / 771 | 14 | 续期检查点路由、Create fail-closed 就绪、Unload 准入/重试、协调与等待轮询分发 |
| `sandbox-controller-core` (V4) | 16,087 / 31,205 | 392 / 14,528 | 20 / 10,008 | 78 | 完整 `&World` 主状态机（暂停/恢复/销毁/发布/效应/调度/中止/工作流）、全访问门禁、清理与跨层 `Promote` |
| `sandproof-controller-service` (V5/V8) | 46,303 / 101,493 | 99 / 9,500 | 22 / 6,329 | 100 | 写一次恢复认领、退役 Pin 闭包、`DataDrain` 冻结前排空、4 处 `DeltaBoxGuard`、SQLite 收件箱、分拆执行槽与已完成卸载守卫、协调流、`StartupInventory`（9）、全 12 指令 `CrashDispatch`（21） |
| `sandbox-runtime` (V6) | 11,402 / 31,348 | 47 / 1,896 | 10 / 1,617 | 42 | 快照与 `Merkle4M` 完整性、`RestoreIntent`/`diff_parent` 血统、`TemplateRestorePhase` 严格定序、防 PID 复用与物理退役 |
| `sandproof-node` (V6) | 15,870 / 30,011 | 2 / 137 | 2 / 347 | 5 | 冷启动宿主槽位盘点分类与全部合法 WAL 滞后对 `CrashStartupAdmissionCompleteness` |
| `sandproof-host-service` (V6) | 6,603 / 17,453 | 4 / 206 | 2 / 339 | 10 | 调度器候选过滤、`SchedulerQuiescence`、`SchedulerProgress`、释放优先与维护不自激 |
| `sandproof-guest-service` (Mode 2) | 12,780 / 62,616 | 9 / 190 | 2 / 216 | 10 | 分支注销后全路由无条件 401（含 `/health`）、常量时间 SHA-512 鉴权、跨分支 PID 信号隔离 |
| `sandproof-guest-runtime` (Mode 2) | 11,256 / 37,032 | 7 / 167 | 2 / 199 | 5 | `root_fd` 拦截 `.`/`..`、`pid <= i32::MAX`、40 跳绝对与相对符号链接重锚定 |
| `Models + Contracts + Properties` (V9) | — | — | 15 / 8,628 | 51 | `LC-G1..G4`、有界活性、真实抽取状态机滞步精化、`CrossServiceLiveness`（12）、`V9SystemCompositionMaster`（16 子组合）、12 边界 TCB 包络与全生命周期可达性见证 |
| **合计（11 被验 Crate + 顶层总装）** | **152,317 / 383,353** | **657 / 31,897** | **96 / 33,684** | **385 / 385** | **383 条纯 `eff_L3` + 2 条显式 12 边界端到端定理 · 0 `sorry`** |

### 对抗式形式化审计与真机实测捕获的典型真实缺陷

通过对证明规约与外围 Rust 调用点进行对抗审计，共定位并修复 **29 项真实生产 Bug（7 Critical / 13 High / 9 Medium）**（PR #1307 / #1308，补齐 **73 项回归单测**），并在真机长程 Agent 实测中补修 **2 项运行期缺陷**（PR #1323），全部收紧为精确双向证明：

| 编号 | 模块 | 捕获的根因 | 修复前影响 | 修复与验证闭环 |
|---|---|---|---|---|
| **C1** | V2 `center-store` | 默认 5s `health_check_ttl` 缓存静默跳过写后 Redis `INFO persistence` 检查 | CAS 期间 AOF 失败仍误判已提交，宕机丢失权威状态 | 写后强制绕过 TTL 实查持久化 + 实时 Redis 回归 |
| **C2** | V1 `center-core` | SDK 续期压缩删除旧续期后未同步 `Unload` 前驱有效截止时间 | 经历 Renew → Unload → Renew 后沙箱永久报 `Invalid` 卡死 | 为 `Unload` 补齐 `previous_effective_end_at_ms` + 双向证明 |
| **C3–C5** | Mode 2 `branchd` | `nsenter` 继承租户 `LD_PRELOAD`；丢弃 `root_fd` 且无 `pidfd`；控制 UDS `0o755` 无鉴权 | Mode 2 完整容器逃逸与跨分支/宿主机根接管 | `env_clear()` 后置注入、持久 `Arc<OwnedFd>` + `pidfd`、`0o600` + `SO_PEERCRED` |
| **C6–C7** | V4 `controller-core` | `AbortPrepare` 与中止覆盖逻辑硬编码仅允许 `Create`，排除 `Resume` | `Resume` 准备/激活失败或超时触发永久 `Revoking` 死锁 | 统一放开 `Create \| Resume` + `WorkflowEffects` L3 证明 |
| **H1–H2** | V4/V8 排空 | `spawn_data_relay` 硬编码 `Phase::Running`；Mode 1 跳过排空后二次校验 | `Pausing` 期新 `Exec` 写入与 `FreezeVm` 竞态，危及 `LC-G1` | 传入真实相位并强制 Mode 1 放锁后二次核验 |
| **H11** | V6 `template_create` | 先激活模板 VM（`resume_vm=true`）再落盘 `restore-intent.json` / `restore-loaded.json` | 崩溃窗口遗留无记录 VM 并破坏首轮 Diff 血统 | 引入严格单调 `TemplateRestorePhase` 状态机并 L3 证明 |
| **R1–R2** | V1/V5 容量与空闲轮询 | 宿主将空闲保留通道报为 `free.instances`，导致满槽暂停后 `Resume` 永久 429；已完成卸载反复唤醒并使 SQLite 70–85% CPU 空转 | 满槽暂停沙箱永久无法恢复；空闲宿主持续空耗 CPU | 分拆 `free_execution_slots` 并补证 `decide_lifecycle_capacity_slots_exact` 与 `unload_completed_locally_iff`（PR #1323） |

### 显式、经删除反证的 TCB 边界

VeriNest 不隐藏任何信任假设，所有剩余可信计算基（TCB）分为四层透明呈现：

1. **形式化外部原语边界（12 条 `@[qedup.boundary]` 契约，0 条 Rust 代码占位）**：登记在 `proofs/Contracts/` 并汇聚于 [EndToEndTcbEnvelope.lean](proofs/Properties/EndToEndTcbEnvelope.lean)，已在 `ning` 经机械删除测试确认 **12 / 12 均为真实承重前提**（删任一条 Lean 4 均编译失败）：
   - **Mode 1 宿主/VMM/文件系统/加密原语（`S-C1..S-C6`，6 条）**：Firecracker 冻结/恢复/停机、Linux `unlinkat`/信号、文件系统原子性、SHA-256/SHA-512 抗碰撞性。
   - **Mode 2 内核隔离原语（2 条）**：Linux Namespace（`setns`/`pidfd`）隔离与 Btrfs COW 子卷写隔离。
   - **存储引擎原语（4 条）**：Redis `scripts::CAS`、`store::check_health` AOF、`WriterLease` `flock`（3 条）与 SQLite `WorldTransaction::commit` WAL ACID（1 条）。
2. **被验 Crate 内的未抽取异步/I/O 胶水**：Tokio 异步调度、锁序、SQL/Redis/Firecracker 驱动封装以及约 3.9 万行 DeltaBox 扩展路径（Mode 1 内核态已由 `DeltaBoxGuard` 证明确定性 `NoOp`），通过 73+ 项审计回归单测与实机 KVM `DK01–DK06` 故障注入守卫。
3. **7 个未验证外围外壳 Crate（17,644 行非测试 Rust，占全仓 169,961 行非测试 Rust 的 10.4%）**：HTTP/gRPC/CLI 进程入口、节点守护与数据流转发外壳（`sandproof-server`、`sandproof-internal`、`sandproof-center`、`sandproof-api`、`sandproof-data-transport`、`sandproof-stream-codec`、`sandproof-guest-core`）。
4. **编译与证明工具链**：`rustc`/LLVM、Charon + Aeneas（及 4 份 0 公理 `proofs/External/` 桥接定义）、Lean 4.31 内核。

精确提交绑定、钉住的 `qedup` 清单哈希与实机验收证据见 [证明覆盖记录](docs/proof-coverage.md#current-status)。

---

## 仓库结构

| 目录 | 职责 |
|---|---|
| [proofs/](proofs/README.md) | 现役 `qedup` v1.0 四空间验证工作区（`Models/`、`Contracts/`、`Units/`、`Properties/`），覆盖 11 个 Rust crate（385/385 `own_L3`） |
| [sdk/python/](sdk/python/) | 零重依赖 Python 3.11+ SDK、统一 `verinest` CLI、本地运维编排（`doctor`/`init`/`up`/`down`/`tls renew`）与 10 工具原生 stdio MCP 服务（位于已验证 Rust TCB 之外） |
| [crates/center/](crates/center/) | 中心控制面：`core`（V1 生命周期与校验）、`store`（V2 Redis CAS/AOF/围栏）、`service`（V1 调度与协调）、`server`（入口） |
| [crates/host/](crates/host/) | 宿主栈：`controller/{core,service}`（V4/V5/V8 状态机、SQLite 收件箱、`Promote`、写排空、`DeltaBoxGuard`）、`runtime`（V6 Firecracker/XFS/Merkle4M/物理退役）、`node`、`service`、`server` |
| [crates/guest/](crates/guest/) | 来宾与 Mode 2 栈：`runtime`（`branch_ns`、`root_fd` 防逃逸）、`service`（`sandproof-branchd` 鉴权与控制面）、`core` |
| [crates/shared/](crates/shared/) | `protocol`（V3 协议不变式）、`api`、`internal-rpc`、`data-transport`、`stream-codec` |
| `scripts/`、`tools/`、`benchmarks/` | 本地/CI 校验、`qedup` 工作流、实机 KVM `DK01–DK06` 故障注入与 `benchmarks/sosp_eval/` 评测套件 |
| [docs/](docs/README.md) | 系统架构、模块合同、验证设计、覆盖记录与系统验收清单 |
| `SandboxModel/`、`verification/` | 历史 Lean 模型与旧版抽取工具归档（冻结参考） |

---

## 快速校验、证明复现与基准测试

### 1. 核心 Rust、Python SDK 与文档检查
```sh
# 5 个核心 crate（protocol、center-core、center-store、controller-core、controller-service）+ 文档链接/锚点检查
bash scripts/check-v03-core.sh

# 零重依赖 Python SDK、CLI、运维编排与 stdio MCP 单元测试
PYTHONPATH=sdk/python bash scripts/python-entry.sh -m unittest discover -s sdk/python/tests -v

# 完整 Linux 功能基线检查（需设置 SANDPROOF_REDIS_SERVER）
bash scripts/check-function.sh
```

### 2. 复现全部 385 条 Lean 4 内核证明（`qedup` v1.0）
配置好固定版本的 Lean 4.31、Charon、Aeneas 与 `qedup` v1.0 工具链后（详见 [证明操作流程](docs/proof-workflow.md) 与 [proofs/README.md](proofs/README.md)）：
```sh
qedup sync --json
qedup verify --full --pin --base origin/integration --jobs 8 --json
qedup bounds --json
```
*（`ning` 证明机实测：8 路全量检查全部 48 组证明单元 + Tier-0 Rust 边界测试耗时 **421 s**；`qedup bounds` 耗时 **< 1 s**。）*

### 3. 运行实机 KVM 与 XFS 微基准（Linux KVM + XFS 宿主）
```sh
# Release 版 XFS FICLONE 模板暂存与 10 GiB 稀疏 Merkle4M 校验（TMPDIR 指向 XFS 挂载点）
TMPDIR=/e2/tmp cargo test --release --offline --locked -p sandbox-runtime --lib -- template_create --nocapture
TMPDIR=/e2/tmp cargo test --release --offline --locked -p sandbox-runtime --lib -- merkle --nocapture

# 实机 KVM Mode 1 冷启动 vs. TemplateSnapshotCreate（File Lazy / UFFD Lazy）
sudo python3 benchmarks/sosp_eval/bench_mode1_template_uffd.py --memory-mib 512 2048 --iterations 3 --dirty-mib 4 --work-parent /e2
```

---

## 文档导航

完整设计与工程文档索引见 [文档目录](docs/README.md)：

- [5 分钟快速上手](docs/quickstart.md) · [系统架构](docs/ARCHITECTURE.md) · [模块合同](docs/module-contracts.md) · [项目蓝图](docs/project-blueprint.md)
- [形式化验证设计](docs/formal-verification-design.md) · [证明覆盖与钉住清单](docs/proof-coverage.md#current-status) · [证明操作流程](docs/proof-workflow.md)
- [系统验收清单（KVM & Terminal-Bench）](docs/testing-plan.md) · [CI 运行环境](docs/ci.md) · [开发指南](CONTRIBUTING.md)
