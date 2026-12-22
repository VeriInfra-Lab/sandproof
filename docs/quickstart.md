# CertiBox 5 分钟快速上手

[文档目录](README.md) · [系统架构](ARCHITECTURE.md) · [模块合同](module-contracts.md) · [DeltaBox 扩展合同](module-contracts-deltabox.md)

本页介绍如何使用 `sdk/python/` 中的 `certibox` Python SDK（纯标准库零重依赖）、统一命令行工具、本地部署运维助手及原生 stdio MCP 服务器接入 CertiBox（`sandproof-center` + `sandproof-host` + 独立 Redis）。

> 状态说明：本 SDK、CLI、运维助手与 stdio MCP 服务器已通过本地单元测试（macOS/Linux），并在 Linux/KVM + XFS `prjquota` 实机上完成 `certibox doctor` → `certibox up`（1-slot/1-lane）→ `create`/`exec`/`write`/`pause` → 管理面 `SIGKILL` 重启 → `resume`（0 B 丢数据且 guest 进程存活）→ `certibox mcp` stdio 调用 → `certibox down` 零残留验证；完整正式晋升验收仍以 [系统验收清单](testing-plan.md) 为准。在 macOS 上可通过 `--url` / `CERTIBOX_URL` 远程连接运行在 Linux/KVM 宿主机上的 `sandproof-center`。

## 1. 安装

需要 Python `>=3.11`。核心 SDK 与 MCP 服务器仅依赖 Python 标准库（无第三方重依赖）：

```sh
pip install -e sdk/python
# 可选：若需要同时安装固定版本的 E2B 兼容 SDK
pip install -e 'sdk/python[e2b]'
```

验证安装：

```sh
certibox --help
```

## 2. 环境自检（`certibox doctor`）

在部署前检查宿主机 KVM（`/dev/kvm`）、cgroup v2、XFS `prjquota`、必需二进制、`openssl` 以及 Firecracker Jailer UNIX 套接字 `sun_path <= 108` 字节预算：

```sh
certibox doctor
# 指定自定义状态目录或 chroot_base 检查字节预算：
certibox doctor --chroot-base /var/lib/sandproof-host/capture/v
```

当工作目录较深导致最长路径 `<chroot_base>/firecracker/vm-<16hex>-18446744073709551615/root/api.socket` 达到或超过 `108` 字节（Linux `sockaddr_un.sun_path` 上限含尾部 NUL）时，`certibox init` 会自动分配短路径别名 `/run/cb/<4-char>`（root Linux 下优先 `mount --bind`，否则使用符号链接），确保套接字路径预算静态通过。

## 3. 初始化与启动（`certibox init` / `certibox up`）

在具备 Linux/KVM、Firecracker、Jailer、Redis 以及已编译 `sandproof-center` / `sandproof-host` 二进制的宿主机上，可使用一条命令完成初始化与启动（`--data-dir` 与 `--state-dir` 等价，且同时支持放在子命令之前或之后）：

```sh
# 一步完成初始化并启动（自动分配非 root 的 center/redis UID，默认优先识别
# sandproof-center/sandproof-redis，否则回退为 64001/64002；自动生成 365 天本地
# mTLS CA/叶子证书、以 0o400 暂存不可变模板镜像、以 0o500 暂存私有服务二进制、
# 生成严格匹配 deny_unknown_fields 的 host.json/center.json/redis.conf，
# 并轮询 GET /sandproof/readyz 等待节点、执行槽与模板缓存就绪）：
sudo certibox up --data-dir /var/lib/certibox \
  --template /path/to/template-dir \
  --slots 2 \
  --inbox-sessions 4 \
  --vcpu 1 \
  --memory-mib 512

# 或先显式初始化再启动（也可分别用 --kernel / --rootfs、--center-uid / --redis-uid 指定）：
sudo certibox init --data-dir /var/lib/certibox \
  --kernel /path/to/vmlinux \
  --rootfs /path/to/rootfs.ext4 \
  --slots 2 \
  --memory-mib 512
sudo certibox up --data-dir /var/lib/certibox

# 查看进程状态与 /sandproof/readyz 实时资源余量
certibox status --data-dir /var/lib/certibox
```

如需平滑轮换本地 mTLS 叶子证书（保留旧证书双 pin 过渡窗口）：

```sh
sudo certibox tls renew --data-dir /var/lib/certibox
# 确认 peer 重载完成后收紧为单 pin：
sudo certibox tls renew --data-dir /var/lib/certibox --finalize
```

## 4. 三种使用方式

`certibox` CLI 会优先读取 `--url` / `--api-key`，其次环境变量 `CERTIBOX_URL` / `CERTIBOX_API_KEY`（兼容 `SANDPROOF_URL` / `SANDPROOF_API_KEY`），最后自动读取 `<state-dir>/run/deployment.json` 与 `api.key`。

### 方式 A：统一命令行（CLI）

```sh
SB=$(certibox create --template base)
certibox write "$SB" /workspace/note.txt --data "hello certibox"
certibox exec "$SB" -- cat /workspace/note.txt
certibox ls
```

### 方式 B：Python SDK（Mode 1 持久化生命周期 & Mode 2 推测分支）

```python
from certibox import CertiBoxClient

client = CertiBoxClient(
    base_url="http://127.0.0.1:3000",
    api_key=open("/var/lib/certibox/run/api.key").read().strip(),
)

# 1. 就绪探测（PR 1 /sandproof/readyz 合同）
ready = client.readyz()
assert ready.ready

# 2. Mode 1：创建 -> 执行 -> 暂停 -> 恢复 -> 销毁
#    SDK 自动维护 (window, sequence) 与 expected_version，
#    仅对 503 与 429(request_admission_limit) 做同键幂等重试，
#    对 429(capacity_exhausted) 立即抛出 CertiBoxCapacityError。
with client.create(template="base") as sb:
    sb.write_file("/workspace/state.txt", "before-pause\n")
    res = sb.exec("cat /workspace/state.txt")
    assert res.stdout == "before-pause\n"

    sb.pause()   # POST /sandproof/lifecycle/sessions/{id}/unload + 轮询至 unloaded
    sb.resume()  # POST /sandproof/lifecycle/sessions/{id}/resume + 刷新 envdAccessToken

    assert sb.read_file("/workspace/state.txt") == "before-pause\n"

    # 3. Mode 2（需服务端启用 branching 扩展，未启用时抛出 CertiBoxUnsupportedError）
    with sb.speculate(count=3, checkpoint="default") as batch:
        results = [b.exec("pytest -q") for b in batch]
        winner = next(b for b, r in zip(batch, results) if r.exit_code == 0)
        batch.promote(winner)  # 保留胜出分支，自动关闭其余失败分支
```

### 方式 C：接入智能体（原生 stdio MCP 服务器）

将 `certibox mcp` 注册为标准 stdio MCP 服务器（支持 `initialize`、`tools/list`、`tools/call`、`ping`，提供 `sandbox_create`、`sandbox_exec`、`sandbox_read_file`、`sandbox_write_file`、`sandbox_pause`、`sandbox_resume`、`sandbox_destroy`、`sandbox_status`、`sandbox_branch_speculate`、`sandbox_promote` 共 10 个工具，并支持缺省/命名沙箱自动复用）：

```sh
export CERTIBOX_API_KEY="$(cat /var/lib/certibox/run/api.key)"
agy mcp add --env "CERTIBOX_URL=http://127.0.0.1:3000" --env "CERTIBOX_API_KEY=$CERTIBOX_API_KEY" certibox -- certibox mcp
```

## 5. 验证故障恢复：Pause → SIGKILL → Resume

验证“暂停/卸载后即便管理进程被 `SIGKILL` 强杀并重启，恢复后内存进程与磁盘数据均不丢失”：

```sh
# 1. 创建沙箱并启动常驻内存进程 + 写入磁盘文件
SB=$(certibox create --template base)
certibox exec "$SB" -- sh -c 'echo "persist-ok" > /tmp/marker && sleep 600 &'

# 2. 持久卸载（快照完整 RAM 与磁盘并等待 phase=unloaded）
certibox pause "$SB"

# 3. 模拟管理面崩溃：SIGKILL 终止 center/host 后重新拉起
sudo certibox down --data-dir /var/lib/certibox --force --keep-alias
sudo certibox up --data-dir /var/lib/certibox

# 4. 恢复并校验内存进程与磁盘文件完好
certibox resume "$SB"
certibox read "$SB" /tmp/marker
certibox exec "$SB" -- pgrep -a sleep

# 5. 清理沙箱
certibox destroy "$SB"
```

## 6. 日志查看与零残留停止（`certibox down`）

```sh
certibox logs --data-dir /var/lib/certibox --service all --tail 100
sudo certibox down --data-dir /var/lib/certibox
```

`certibox down` 按 `center → host → redis` 顺序终止已登记进程、卸载或删除 `/run/cb/<4-char>` 短路径别名、清理已配置 `cgroup_parent` 下的空 VM 子 cgroup，并执行零残留核验（含进程、别名与残留子 cgroup 检查）。
