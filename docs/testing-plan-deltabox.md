# DeltaBox 训练热分支与持久检查点验收

[文档目录](README.md) · [Stage1 验收清单](testing-plan.md) · [DeltaBox 模块合同](module-contracts-deltabox.md)

> 本页对应已随 `v0.2-deltabox-functional` 合入主干的 DeltaBox 扩展验收（已实测、未形式化验证，不在 v0.3 最小验证内核范围内）。

## 单 VM 训练热分支验收

使用确切的启用模板、宿主与中心配置、Firecracker、内核及 SDK 版本，分别记录以下证据：

- 经公开入口从同一 VM 派生 N 个分支，校验热起点的内存标记与独立进程。以屏障确认 N 条 SDK 命令同时在途。
  通过同一路径的双向读写验证文件与命令都路由到同一分支。安装测试包并核对原父机和其余分支的根文件系统。
- 覆盖 N 为 1、0、上限及越界、两批争抢同一额度、同键同参数和同键不同参数、部分启动失败及清理。
  关闭一个分支后检查其他分支可用、旧凭据在端口复用后失效、旧流无后继执行资格。
- 核对关闭或重启管理进程、父 VM 终止或复用、父机卸载与分支创建竞争、跨租户和在途命令与文件收尾。
  从原中心和宿主责任定位批次，确认旧 VM、来宾进程、端口、文件和额度的最终回收。
- 对照 N 台独立 VM 执行相同任务。分别报告热起点准备时间、开始请求至最后一条分支完成 SDK 文件和命令的时间、
  包含起点准备的总时间、实际内存和磁盘峰值。记清缓存条件、总资源预算、轨迹写入量和热起点复用次数。

#1186 的定向组件检查覆盖零活动路由但仍处于创建或清理的批次，以及重新连接管理 socket 时拒绝旧端点。
整机恢复实机检查应在同一会话执行 pause/resume，观察新 VMM、真实管理监听和 envd 都就绪，再使用
原预备起点派生并执行 SDK 命令。待公开保存接通后再增加保存 B 后派生的路径。分别记录两个入口的实际结果。

现有固定 Firecracker 1.16.1 的继续原机切片使用 [hot_fanout_host.py](../tests/system/hot_fanout_host.py)。
沿用其获批素材和独占 KVM 调度，增加 `--firecracker-sha256 <批准的二进制摘要>`，
分别以 `--vsock-capture-boundary before-snapshot-create` 和
`--vsock-capture-boundary after-snapshot-create` 启动两次独立运行，每次使用新的输出目录。
前者观察 Paused 后未发送快照请求就继续原机，后者观察真实 SnapshotCreate 成功响应和新材料后继续原机。
每次核对原 VMM 的受保护 socket 对端、原来宾监听身份和新建管理连接，独立记录 Running 与管理探测结果。
探测失败的结果为不可用并返回非零，仍保留报告、串口和原进程退出证据。这一离线切片使用预置只读监听器，
产品 envd 授权、来宾运行代换绑和原操作收尾仍由整机组合验收见证。
同一入口的 `--vsock-capture-boundary restore-new-vmm` 额外在原 VMM 已确认退出后启动独立的
Firecracker 进程，加载完整快照。新宿主端点和运行状态核对后，来宾只读探针必须读回快照中的监听器身份。
产品新管理代须通过自己的保护初始化并拒绝旧计划，单凭上述物理读回无法发布。


实际隔离范围及 API 见[模块合同](module-contracts-deltabox.md#单-vm-训练热分支1026开发候选)。


## 训练分支持久检查点验收（#1178、#1182）

[公开夹具](../crates/shared/protocol/tests/checkpoint_examples.json)从零派生分支的同一个起点保存 B，
分别描述原地回滚、第 20 步继续运行并从 B 派生、丢回复后的原键重放。夹具附失败、
已接受待核对、未知提交、异参、跨 owner 和额度拒绝，并核对当前目标派生、关闭、删除及新键版本拒绝。
目标与列表样例验证模板能力、设备、分支数、截止时间各自独立。运行
`cargo test -p sandproof-protocol --locked --test checkpoint_examples` 核对共享类型、键和结果形状；
[HTTP 组件用例](../crates/shared/api/src/checkpoint/tests.rs)使用共享夹具和受控权威替身，
分别验证原键未知、202、pending、ready，未发布对象及跨 owner 不可读。
[HTTP／Redis／SQLite 组合](../crates/center/service/tests/business_authority/checkpoint_http.rs)
使用原中心权威、原宿主材料接管和真实文件目录。依次注入 Redis 接受丢回复、宿主提交后丢回复及
错回执，按原键确认一次初派、只观察续办与 B 可见性，另查来源代及材料字节预算拒绝。
公开逻辑删除用同一 HTTP 入口和原 Redis 账本。用例核对新键版本 400、跨 owner 404、同参重放
202 和异参 409。原操作查询返回 `Deleted` 及原留存截止，B 立即关闭新读取，存储占额在物理退役前保留。
[宿主捕获接管回归](../crates/host/service/tests/durable_https/branch_control.rs)从原宿主 application
验证初派丢回复、原捕获观察、两个独立本地 socket 流、 SQLite 重开和原接管重放。
中心和宿主的装配回归分别核对隔离门 A 描述符与运行 pin，覆盖未配置、同名替换资产、
外部署、外租户及非回环中心监听。在受保护中心和宿主配置的 `checkpoint_save` 下各设
`isolated_validation`，包含同一个 `deployment`、数字 `tenant` 及 32 字节 `descriptor_digest`。
摘要使用已登记的完整 `TemplateBinding::canonical_digest()`。中心模板绑定的 `owner` 使用该租户，
部署只登记该租户的凭证和预算。宿主 `checkpoint_save.local_descriptor_digest` 与
`native.hot_fanout.template.descriptor_digest` 使用同一份本地缓存路径及本地 owner 投影的摘要，
并令启动检查点 ID 与 `checkpoint_save.native_pin` 相等。现有隔离
[部署装配](../tests/system/_runtime_services.py)以 `hot_fanout` 接收已封存的最终启动镜像回执，
以 `checkpoint_save` 接收 scope、材料根、工具清单摘要和两端预算。
[模板配置投影](../tests/system/_hot_fanout_config.py)在原部署配置封存前填充两端配置。
同一 VMM 先完成原启动探测；首次保存的 `checkpoint_probe` 使用原 VMM ID、本地运行代与
`available`，中心 incarnation 与目标代按原计划分别核对。
该配置只用于一次独立租约，产品凭证与批准另行登记。
来宾字节和宿主传输由组件夹具提供；SDK 跨层文件边界及真实冷恢复按下面的产品路径取证。

- 通过公开入口存 A 后存 B，独立按 ID 查询。移除热副本后以原宿主冷恢复 B，用固定 SDK
  核对内存步数、工作区字节和打开文件偏移属于同一步，并检查后台命令与并发文件写入边界。
- 在材料发布、宿主接管和中心发布前后分别丢回复或退出。查询原操作并比对登记、派发和回执，
  验证 B 仅在两层的持久条件齐备时可见，半成品不可读，A 可独立恢复。核对跨 owner、过期、
  非法目标与未支持范围的拒绝，以及固定 SDK commands/files 的原请求。
- 以同一初始 B/C 分别验证原地回滚与历史派生：核对逻辑目标、父 VM 运行代、目标代、撤销凭据、
  新分支 ID、预留及退额；覆盖父 VM 离线后在同宿主恢复、删除与已有引用竞争、多分支部分失败收尾。
  证据按确切候选记录，原型的本地账本结果与产品实机回执分开。

### 保存失败与原宿主退出清退（#1182）

定向组件核对原打开盘、剩余链接、同名替换、VMM 过程身份，以及 SQLite 的原派发、原槽／启动身份、同键重开和迟到清退拒绝。真实 KVM 需要从正式 Save 前登记起取得原私有根盘和运行代，触发实际宿主材料空间失败，验证原 Destroy 后的同一物理清退和已提交 Observe，并依据中心原键结算。旧实机只有 ENOSPC 或已清除 Sandbox 时仍缺退出证据。

### 整机恢复分支名单组件（#1186/#1187）

原 Redis 组件用 `branch_parent_exit` 的空名单正反例验证重开后仅重用原许可，公开快照中
同一父会话 Running 且零分支路由。逐成员路径另核对宿主确证名单、错成员及错目标代，
以及追加关闭在重开或丢答后只释放其原成员，实际新 VMM 和公开产品接线按门 C 组合验收。

### 训练检查点宿主材料组件（#1180）

以原宿主 SQLite 和隔离目录运行 `controller::checkpoint_material::tests` 定向用例。一次性真实文件覆盖封存、原回执重开、原输入撤除后读回和同名同长替换。另测封印、目录发布和接管提交边界，区分结果未落盘、已落盘但未知和同键重放；错误来源代、错误依赖回执及无封印目录不能接管。未知或清理未证的候选保留原占额与物理依赖，已接管父本仍可读。另核对只有宿主输出的明确空间失败在原暂存清理并同步后退额，源读同 errno 不退额。

组件在三个耐久边界分别退出子进程并重开原库，另用原提交故障点覆盖两种提交未知。实际 ENOSPC 入口为 `cargo test --locked -p sandproof-controller-service --lib -- --ignored --exact controller::checkpoint_material::tests::actual_enospc_releases_exact_child_after_reopen`。宁上仅从受管的专用本地卷为本轮设置 `SANDPROOF_CHECKPOINT_ENOSPC_ROOT`，先核对该卷剩余空间能存放父本且不足以容纳 2 MiB 后继；保留实际内核 ENOSPC 和项目额度记录。独立 inode 硬限用例为 `actual_mkdir_inode_limit_releases_exact_child_after_reopen`，在目标暂存目录 mkdir 被内核拒绝时同时读取项目 inode 达限和全盘余量。产品冷恢复须另用线 2/8 从原运行代产生的 CRIU 镜像及标准整根文件层，在宿主和中心分别核对原回执。DeltaFS 另按实际受保护组合取证。原型中的探针日志及归档仅作为观测证据。

传输组件通过受保护宿主调用入口核对原父运行代，并以真实 Unix 字节流检查断线后读取仍持久存在。物理回收组件验证 A→B→C 的原先后继、已截止后新引用拒绝、已有读者保留、错位目录继续持额和重开后复用原回收结果。来宾文件层格式与真实 vsock 导入、导出由 #1179 联验。

### 运行中检查点来宾验收（#1179）

[私有协议组件回归](../tools/tests/test_checkpoint_guest.py)覆盖样例、旧 probe、运行代和版本拒绝、重开后按原计划读回丢失的效果以及迟到准备的丢弃围栏。组件入口使用受控效果，原版 SDK 与 CRIU/DeltaFS 的接线须在主控登记的 ning KVM 租约下另行检查。

离线装配用 [build_workspace_checkpoint_guest.py](../tools/build_workspace_checkpoint_guest.py) 的 `--assets`、`--inventory-sha256`、`--output`。
受信材料目录提供 `inputs.json`，按文件名登记 `bytes` 和 `sha256`，包含 `rootfs.ext4`、`kernel`、`criu-real`、动态加载器 `loader` 及 CRIU 依赖的实际 SONAME 文件。装配器用[原型输入锁](../references/checkpoint-guest.json)核对前三项，并用独立提供的清单摘要核对全量输入。使用受信 Linux x86_64 的 e2fsprogs 对私有镜像装配，读回并比对安装的字节、原 envd 和输出摘要；装配不会启用监听器。
重建修订 `lane8-criu411` 通过独立的[修订输入锁](../references/checkpoint-guest-lane8-criu411.json)指定原型锁、线 8 原回执、六件运行依赖和独立清单摘要。装配命令增加 `--revision lane8-criu411`，并使用锁中的 `E2FSPROGS_FAKE_TIME`。两次独立构建都比较整盘摘要和逐件读回；只在实际摘要相等时记录镜像字节等价。该修订仍使用原型内核和基盘的原版 envd。
固定模板启动时在自己的私有工作盘运行 `probe_workspace_tools`，以实机 CRIU check 和独立测试 OverlayFS 的 DeltaFS ioctl 验证配置。该回执只用于证明能力探测，仍须核对模板与宿主设备及实际监听器。原型核验的是 QEMU/KVM 使用的内核；候选 Firecracker 启动、裁剪配置、动态依赖封存和第二次干净装配需要各自原始回执。

[材料专项回归](../tools/tests/test_checkpoint_material.py)覆盖错作用域、操作变更、超额、截断、多余与错摘要字节、原导入重放，以及真实 ext4 镜像中的文件内容、硬链接、属主、xattr。真实白化设备、受保护属性、挂载和 CRIU 恢复仍使用下述 KVM 场景。

原型的 Linux 6.8 内核未内置或配置 vsock。可把固定 Linux v6.8 构建出的完整三件 virtio-vsock 模块集装入禁用镜像作候选，装配器只核对来源清单和安装字节。启用前须核对固定 ELF 导出、模块 ABI 和加载结果，并由实际 Firecracker 经宿主 UDS 发送管理探针。模块装配或内核版本字符串相同仅用于进入后续探测。

真机试次固定源码提交、来宾镜像、工具和内核摘要。原版 SDK 在已登记的 `/work` 写第 12 步内容并启动保留内存计数及打开文件偏移的进程。捕获后原进程继续到 C；私下重建 B，核对候选仍暂停且 C 的 PID、启动时钟、内存与文件独立。丢弃后验证原 C 继续，读取候选精确 cgroup、进程及挂载归属确认收尾。另从已接管材料在原父 VM 退出后尝试冷恢复；保留错误监听器、错误执行代、不支持活动和老预备起点 N 路分叉用例。

标准整根独立来宾使用[离线构建与逐件读回](whole-root-guest-build.md)。用同一
原 SDK 命令和文件入口核对私有 `/etc`、包数据库、文件与打开的 FD，保留源和
兄弟隔离、错代拒绝及退场证据。组件回归记录同一 Save 完整清单清退和丢回复
后的原键观察。它与实际公开 Save 失败结算分别签收。DeltaFS 切层只用于独立能力试验。

### 检查点跨库材料退额组件（#1185）

以原 Redis 业务包络、原宿主 SQLite 和一次性材料目录检查同一保存键的截止、已有宿主读者、物理删除、丢回执、宿主重新打开和中心退还原上界。在正常链中宿主只回报原接管的实际字节，中心仍保留完整上界直至 Redis 确认。另拒绝异令牌和不同实际字节。入口为 `sandproof-center-service/test:business_authority checkpoint::original_host_retirement_receipt_survives_reply_loss_and_settles_center_upper_bound`；受控调用替代节点传输，真实产品 mTLS 与 KVM 另验。

## 训练检查点的组合实机验收

[场景选择与收据读回](../tests/system/training_checkpoint_acceptance.py) 使用原版 E2B SDK 2.51.0、
2 GiB 内存及 10 GiB 盘。B 批覆盖原始和派生目标、选择失败与丢回包、N=1/2/4 历史派生、
父机退出后冷恢复、删除依赖、真实 ENOSPC、部分启动和并存预算。C 批覆盖无活动分支和有活动
分支的整机恢复、旧快照与删除或到期竞争，以及 Redis 和 SQLite 各自的提交前后四个独立故障。
宿主异常重启在部署承诺该恢复能力时另行验收。

固定原版 SDK 提交为 `ccaf9fc0ffe6ac39c7ec786af7608ab1de19467b`。标准整根使用
`Sandbox.connect` 后直接调用 `commands.run` 和 Files。普通命令观察 `id -u` 为非零、
用户为 `ubuntu`、工作目录为 `/home/ubuntu`，不传用户覆盖。选用登记了此启动配置和默认用户读回的修订。安装固定离线包所需的提权
步骤与默认用户读写分别记录。B 前安装 jq，形成 C 时再安装 tree。通过默认用户重读命令
和文件，核对 chmod/重命名/删除、dpkg 版本、不同分支及原 B 的内容。

历史 Fork 的换版验收在同一次部署先登记新旧两套载体，保存 B，确认原父 VMM 退出，
再更换默认写入版本。从 B 发起 Fork 后，核对实际启动的 VMM、来宾摘要和宿主持久读者
均属于 B 原登记，再经原版 SDK 读出原进程的内存、文件内容和偏移。回退默认版本时
对新 B 做反向检查。错配材料须拒绝产生可连接分支，并保留原 B 和可查询的操作结果。
第 k 支启动失败的试次须见到先前子项实际启动、整批始终未公开、同键结果和退出后的额度结清。


```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_acceptance.py --batch B --plan
bash scripts/python-entry.sh tests/system/training_checkpoint_acceptance.py --batch C --plan
```

加 `--case ID` 可选单项，也可多次传入不同的同批场景。省略时选择整批。
`--plan` 输出场景、步骤和 `fault` 屏障名称。`--verify` 读回该批选中的原回执。
实际启动使用下文门 A/B/C 驱动和场景表。正式执行需要候选的公开路由、中心 Redis、宿主
SQLite、真实来宾、选定的故障生产者以及主控持有的隔离 KVM/部署租约。
每次试次分配独立请求键及受管资源，保留真实关闭与租约释放记录。

每场保存 Git commit/tree、批准配置与输入摘要、描述符和内核/rootfs 摘要、中心/宿主
ELF、Redis、来宾工具、Firecracker/Jailer、CRIU 及 SDK 的来源和摘要。清单的 `deltafs`
仍登记批准的输入，实际后端在原运行回执中另记。标准整根选择普通 OverlayFS 冻结复制。
只有明确换版时才执行旧/新写者、旧 B 冷读与回退矩阵。版本未升级时仍验证固定模板的
普通 Save、Restore/Fork 和资源回收。复用按实际代码、二进制、媒体、SDK、故障设置与原
证据匹配逐项登记。动态切层、异步增量或按需读页仍关闭时，只核对标准路径和拒绝误启。

主控可在正式启动前运行[只读输入核对](../tests/system/training_checkpoint_inputs.py)。

```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_inputs.py \
  --bundle "$PRIVATE_INTAKE" --bundle-sha256 "$APPROVED_INTAKE_SHA256" --commit "$CANDIDATE_COMMIT"
```

受保护清单包括 `candidate`、`template_id`、`ci_state_root`、
`kernel_build: {kernel_sha256, config_sha256}` 和 `inputs`。每个输入提供绝对 `path`
与独立批准的 `sha256`。原始输入分别为 `host`（[宿主前置检查](../tools/check_kvm_host.py)
输出）、`fixture`（当前受保护运行配置）、`guest`（离线镜像构建回执）、`kernel_config`
（实际构建配置）、`quota`（本次项目 readback）、`deployment`（原静态准入收据）、`captures`
（原捕获设置）。实际模板必须与构建回执和宿主检查指纹一致，使用内置 vsock 的固定内核。
原型 DeltaFS 内核缺 vsock。正式宿主保留有界 `console_policy=discard`，读回使用公开接口、
SDK、原服务日志和宿主审核。输入核对只读取既有租约标记和原配额输出，产品功能与资源结算
由正式监督运行提供。

[内容负载](../tests/system/_training_checkpoint_workload.py) 在已登记的捕获范围运行原命令和
文件调用。B 时计数与打开文件偏移均为 12、文件为 `twelve`；C 为 20、文件为 `twenty`。
确认准备失败后，C 的原 PID、启动时钟和进程生成的 nonce 保持，下一步为 21。
从 B 恢复的工作负载有原 nonce、计数及偏移，能走到 13，文件保持 `twelve`。
有旧写流的试次另取原写者 PID 与启动时钟的退出读回，并核对旧授权明确拒绝和新代文件未污染。
命令超时只代表未知。请求使用[公开操作查询](../tests/system/_training_checkpoint_routes.py)
关联原键，重复请求必须保留原请求。物理材料读回按原检查点和 manifest 登记
base/rootfs 摘要以及冻结层、CRIU 镜像的对象身份、摘要与字节数，可独立核对持久接管，
大盘按宿主租约规则回收。资源观察逐项列出进程、VMM、cgroup、端口、槽位、卷、材料引用及
中心额度；保留初始、活动及收尾观察。记录实际阶段纳秒和覆盖本次试次的内存、磁盘与写入样本。

```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_acceptance.py --batch B \
  --verify "$RECEIPT" --raw-evidence "$PRIVATE_EVIDENCE_DIR" \
  --commit "$CANDIDATE_COMMIT" --tree "$CANDIDATE_TREE" \
  --configuration-sha256 "$CONFIGURATION_SHA256" --inputs-sha256 "$INPUTS_SHA256"
```

C 批将 `--batch B` 改为 `--batch C`。只验子集时复用计划中的同一组 `--case`。
批回执顶层包含 `schema`、`batch`、`candidate`、`assets`、`sdk_commit`、`shape`、
`sources`、`closeout` 和 `trials`。每场记录 `steps`、`material`、`workset_mib`、
`resources` 的 before/active/after、`timing_ns` 和覆盖原窗口的 `resource_samples`。
故障步骤用原操作键核对 `point`、`hits`、提交前后状态、实际 errno 及原件 SHA。

私有目录包含 `public-http.json`、`e2b-sdk.json`、`center-redis.json`、
`host-sqlite.json`、`linux-kvm.json` 与 `closeout.json`。监督者从对应原件生成各源
回执，独立核对摘要。保留各实际驱动单场报告及原件，按批回执的事件定义汇总。
合成读回、原型、组件回归、实机和证明各自登记。

### 门 A 的单次产品 Save

[门 A 驱动](../tests/system/training_checkpoint_gate_a.py) 使用 #1030 的真实受保护角色
暂存、原 HostLease、模板登记、独立 Redis 和固定 E2B SDK。主控提供同一整合候选的实际中心及
宿主程序、批准的热 donor 回执、最终产品 guest 资产和已装好的原配额文件系统。产品模板须在同一
VMM 的 770 提供原热启动和工作区探测，并让原受保护登记的 B 工作负载接受 SDK 观察。
运行目录需要空的原 `db`、`state`、`p`，及独立空的 `checkpoint-materials`。材料根须与原配额在同一
设备，且其目录项目编号和继承标志均从实际文件系统读回。主控在配额凭据中登记 Save 的额外物理上限。

```sh
gate_a_args=(
  --center "$CENTER" --host "$HOST" --candidate-manifest "$CANDIDATE_MANIFEST"
  --redis-material "$REDIS_MATERIAL" --tls-material "$TLS_MATERIAL"
  --service-staging-parent "$STAGING_PARENT" --service-cgroup-record "$SERVICE_CGROUP"
  --capture-settings "$CAPTURE_SETTINGS" --center-uid "$CENTER_UID" --center-gid "$CENTER_GID"
  --redis-uid "$REDIS_UID" --redis-gid "$REDIS_GID"
  --quota-receipt "$QUOTA_RECEIPT" --quota-receipt-sha256 "$QUOTA_SHA256"
  --deployment-receipt "$DEPLOYMENT_RECEIPT" --deployment-receipt-sha256 "$DEPLOYMENT_SHA256"
  --run-root "$PRIVATE_RUN" --fixture "$LIFECYCLE_FIXTURE" --fixture-sha256 "$FIXTURE_SHA256"
  --ci-state-root /var/lib/sandproof-ci/supervisor --native-lock "$ORIGINAL_NATIVE_LOCK"
  --hot-receipt "$HOT_RECEIPT" --hot-receipt-sha256 "$HOT_SHA256"
  --tools-manifest "$SEALED_GUEST_TOOLS_MANIFEST"
  --save-profile "$SAVE_PROFILE" --save-profile-sha256 "$SAVE_PROFILE_SHA256"
)
bash scripts/python-entry.sh tests/system/training_checkpoint_gate_a.py "${gate_a_args[@]}"
```

主控独立核准的 Save profile 记录 `scope`（受保护工作区），`workload`（原 B 工作负载名称的
32 位十六进制后缀），`root`（材料根），`tool_sha256`（最终工具清单摘要）、
`storage_bytes`（单次上限），
`max_checkpoints`、`max_bytes`、`stream_timeout_ms`（宿主上限）及中心 `limits`。
中心 limits 含 `max_operations`、`max_storage_bytes_per_owner`、`max_executions_per_owner`、
`default_retention_ms`、`max_retention_ms` 和 `result_retention_ms`。

[静态输入核对](../tests/system/_gate_a_guest_assets.py)读取专用镜像的实际 worker、独立健康
探针、systemd 单元、静态 profile 和原 donor 归档清单，逐字节绑定原工作负载源。运行 ID 和
本地代由已授权首次 770 绑定产生，逻辑目标来自原 Create 登记。原中心与宿主 staging 各计算
完整描述符摘要，仅该隔离部署设 `checkpoint_bootstrap=true`。首次绑定、原 Create 登记和
双探测的只读观察均匹配同一原 socket inode、VMM PID 与本地代。

[输入渲染器](../tests/system/gate_a_inputs.py) 使用 #1030 原独立 seed、新 donor、实际管理程序和
Redis 计算单租户单位置的完整物理容量。真实 XFS 项目硬限包含原生命周期重叠下界及额外 Save
存储。使用原静态核对器独立读回 mount、工具、项目和 lock，再用原配额入口取得本轮 HostLease
绑定收据。通过原 SDK 读取 B 的内容、
内存见证和文件偏移后，驱动先保留原 Save 请求及键，再检查 202、原操作 ready、公开 B 查询、
宿主 SQLite 接管和逐卷 seal/摘要。重启中心并保留同一 Redis 后重查原键和 B，再核对精确重放。
原运行资源退出和结算后，保留已发布 B 与原部署租约，供主控执行原文件系统收尾。
保存完成后，[独立核验入口](../tests/system/training_checkpoint_saved_b_verify.py)可读取受保护
证据包、原 Save intent、宿主 SQLite 与逐件归档材料。证据包保存原 SDK PID/start ticks、RAM nonce、
FD 偏移、marker、原 Redis 键和原 SQLite manifest 字节。包、数据库和材料均须保留在私有目录。

门 A 驱动通过受保护回环连接只读核对原 Redis 业务键。主控可让输入渲染器和门 A 驱动同时使用
`--cold-fork`。该片保留两个顺序会话的额度，物理部署仍只有一个位置。
原运行物理退出后，由公开历史 Fork 在原登记宿主上创建一个新私有承载 VM。其只读 reader、
准备摘要、真实 VMM 身份和原 B 摘要与 Redis 相符，固定 SDK 见证原 RAM nonce、marker 及 FD
12→13，再用 SDK 撤销唯一分支，核对承载 VM 退出和原 B 仍可读。需使用已含正式历史
Fork 接收器和对应来宾 hook 的精确组合。门 B 的并存、分支独立和故障片仍独立签收。

### 门 B 的公开 Restore 与历史 Fork

[门 B 驱动](../tests/system/training_checkpoint_gate_b.py)在主控已启动的真实隔离部署上
对同一原键发出公开操作。每片使用单独的原 Create 与请求窗口，先用固定 SDK 观察 B/12、
公开 Save 并核对 SQLite 接管，随后把同一原进程推进到 C/20。驱动从原 Redis 业务包络和原
SQLite 只读事务观察同一键、同一材料和有序准备摘要。实机及故障发行由主控持原租约执行。

```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_gate_b.py --plan --case historical-fork-2
bash scripts/python-entry.sh tests/system/training_checkpoint_gate_b.py --case "$CASE" \
  --profile "$PRIVATE_DEPLOYMENT_PROFILE" --profile-sha256 "$APPROVED_PROFILE_SHA256" \
  --output "$PRIVATE_RECEIPTS"
```

成功的 Restore 核对同一逻辑目标、新执行代、原 C 宿主退役回执、旧 SDK 凭据拒绝以及
新执行从 B/12 到 13。`--case branch-restore` 从同一 B 派生两支，在其中一支写入独有标记并保存。
该分支推进到 20 后，恢复它自己的检查点；同一分支身份应以新执行代从 12 走到 13。原 SDK 连接
上的兄弟进程和父进程各自再走一步，关闭两支后检查点仍可查询。此场景使用两个可保留的检查点，
检查点执行额度至少能容纳两条派生分支和一个恢复候选。由原宿主监督者从零建立试次时，
为 `gate_a_inputs.py` 和 `training_checkpoint_gate_a.py` 同时选择 `--gate-b --gate-b-branch-restore`，
并沿用固定整根输入。分支内实际安装的 tree 与 dpkg 记录也须随回滚消失，父机则保留 tree。实际回读写入 `gate-b-branch-restore/branch-restore-result.json`。
Fork 可分别取 1、2、4，实际读各支、写不同磁盘标记并重读互不影响，
原 C 继续到 21。逐路用固定 SDK 的 `kill` 关闭原分支，检查路由 404、旧数据凭据 401、
兄弟仍可访问及原 Redis 执行额度归零。
读回复后以原键复查；原样重放保持原结果，同键修改须返回 409。

`fork-client-cancel` 也可用[专用驱动](../tests/system/training_checkpoint_fork_reply_loss.py)
执行。调用者只发一次初始 Fork POST，保持原回复未读，使用第二条连接和原 Redis 只读快照核对
同键已受理，再关闭原连接。随后只 GET 原键取得终态，成功后另外执行同参重放及异参 409，
重查同一 Redis 分配与 SQLite 准备。已启动部署保留 `effect-submission.json` 与 `effect-replay.json`。从零启动时，普通门 A 冷派生
命令加 `--gate-b-fork-reply-loss`，沿用相同的 stock 渲染选项，从原父 VMM 已退出的 B 取证。
保留 `cold-fork-submission.json`、`cold-fork-replay.json`、原载体与退场回执。宿主子项启动
回包故障另行验收。失败片可选择
`selection-abort`、`selection-reply-loss`、
`coexistence-budget` 或 `fork-partial-start`，传 `--fault-directory` 接原故障生产者。并存不足
须真实返回 429、原键查询 404、原 Redis 和 SQLite 无原工作，C 继续。部分派生在原屏障
停住时实际枚举未发布的路由，最终核对原逐路清理和 C 继续。该驱动保持准备、发布和真实
资源收尾分开取证。完整物理与租约收据由主控归档。

从零运行固定整根的第一批，可在同一运维 shell 复用上面的 `gate_a_args`。先用
[输入渲染器](../tests/system/gate_a_inputs.py) 按同一模式准备部署，主控取得租约后再调用驱动。
例如父机退出后从 B 冷开两支：

```sh
whole_root_args=(
  --whole-root-packages-manifest "$PACKAGES_MANIFEST"
  --whole-root-packages-sha256 "$PACKAGES_SHA256"
  --whole-root-packages-source "$PACKAGES_SOURCE"
)
bash scripts/python-entry.sh tests/system/training_checkpoint_gate_a.py \
  "${gate_a_args[@]}" "${whole_root_args[@]}" --gate-b --cold-fork
```

| 第一批场景 | 产品选择与原回执 |
|---|---|
| `session-restore` 与准备失败保 C | 门 A 加 `--gate-b --gate-b-live-restore`。只在失败片加 `--gate-b-prepare-failure-directory`，接同一原请求的 definitive-unavailable 证据。根盘、配额和渲染器同选 live Restore。 |
| `branch-restore`、`parent-offline`、`delete-shared` | 分支 Restore 使用上面的专用选择。父离线批回执的 `parent-offline` 选择要求 N=1，采用已有的一路冷读（如整根三份归档的 B）；上面的两支命令保留自己的冷读回执。旧 B 已有在途读者的删除另加 `--gate-b-delete-shared` 和对应的批准读者屏障。 |
| `historical-fork-1/2/4`、`fork-client-cancel` | 对已启动部署用门 B 的各 `--case`，保留 `gate-b-result.json` 与原请求和 Redis/SQLite 读回。父离线的冷读另核 VMM 退出。每个有效备份使用其原登记读者。 |
| `selection-abort`、`selection-reply-loss`、`fork-partial-start`、`coexistence-budget` | 门 B 用对应 `--case` 与 `--fault-directory`。生产者须与 `--plan` 的原屏障一致，提供本次键的 armed/hit 原件和结算。旧写流还须证明原写者退出、旧授权拒绝及新代未污染。 |
| `save-enospc` 与其他 Save 失败条件 | 使用原专用配额卷与受保护故障生产者，读取实际 errno、原有 B 与 C 的继续执行。一般磁盘空间测试或材料组件 ENOSPC 另留组件证据。 |

并存预算不足有两个取证边界。门 B 的 `coexistence-budget` 查中心拒绝的 POST 429 与同键
GET 404。来宾容量不足的专用部署先接受 Restore（202），按原键读回 `Failed / RestoreFailed`。
按实际命中的边界取证。两种情况都核对原 C 在破坏性切换前受保护、原身份仍可续行，并记录
峰值、时序、路由与资源结清。

门 A 保存 `gate-a-save-result.json`、`gate-a-intent.json` 与 `gate-a-saved-b.json`。
冷场另保留原父退出与冷分支读回，失败场保留首个故障和结算。批回执引用原公开操作键、
真库和 KVM 原件，使用上面的批 verifier 复核。

### 标准整根三份完整归档

同一原父 VM 连续保存 A、B、C，并用默认用户 SDK 在三次 Save 之前写入不同的
`/home/ubuntu` 内容。渲染器与门 A 驱动同时选择 `--gate-b --cold-fork --whole-root-abc`，
模式分别为 `delete` 和 `expiry`。每种使用独立的两槽部署、三份完整材料的配额和
固定离线包。原会话从现场 C Restore 到 B。确认原 VM 退出后，核对 A 的公开 Delete 或
原绝对期限到期、Redis 与 SQLite 退休回执、A 的目录消失。随后由原 B、C 各冷 Fork(1)，
用默认 SDK 命令、Files、PID、内存与文件偏移核对各自原内容，逐一关闭并确认资源归还。
最后退休 B、C，检查同一材料根为空、A 仍不可读。原归档逐份记录
`logical_parent=null` 和 `physical_parents=[]`。存储组件的共享物理父边另外按原
FileLayer 依赖和物理回收收据验收。

### 门 C 的整根 Unload 与 Resume

使用候选已批准的专用封存媒体，例如 `wholecheckpoint/stable-memcg-gate-c-v2`。在独立输入渲染器传 `--gate-c`，每种模式使用各自的隔离部署与原租约。驱动还要求已核准的 `--whole-root-packages-manifest`、对应
`--whole-root-packages-sha256` 和 `--whole-root-packages-source`。阶段 C 的角色配置必须在首次
启动前核对并封存。B-only 媒体保留其原公开行为。第二批的产品命令复用上文的参数数组。
`GATE_C_MODE` 取 `idle`、`retain-both`、`revoke-one`、`retain-inflight-write`、
`delete-history` 或 `expire-history`。

```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_gate_a.py \
  "${gate_a_args[@]}" "${whole_root_args[@]}" --gate-c "$GATE_C_MODE"
bash scripts/python-entry.sh tests/system/training_checkpoint_gate_c_verify.py \
  --run "$PRIVATE_RUN" --stopped "$STOPPED_RECEIPT" --candidate "$CANDIDATE_COMMIT" \
  --lease "$EXISTING_HOST_LEASE" --mode "$GATE_C_MODE"
```

| 第二批场景 | 产品选择与原回执 |
|---|---|
| `resume-idle-device`、`resume-active-branches` | 分别选 `idle` 与 `retain-both`。暂停期间撤销一条活分支用 `revoke-one`，单列原成员。 |
| 原版 SDK 在途写 | 选 `retain-inflight-write`，保留两支并暂停第一支的原上传。生产者停在 256 KiB 前缀，独立 verifier 核对来宾原已写前缀在恢复后逐字保留且不超过 256 KiB，原转发进程在 Unloaded 时退出、原 SDK 调用在 Resume 前以错误结束。恢复后的新写入保持原值，兄弟分支看不到该文件。 |
| `snapshot-vs-delete`、`snapshot-vs-expiry` | 分别选 `delete-history` 与 `expire-history`。原历史 B 的 Delete 和自然到期各签一场，记录发生时的设备阶段、旧 B 不能复活、独立 B 仍能冷读。只有观察到计划中的提交屏障才签并发时点。 |
| `redis-before-commit`、`redis-after-commit`、`sqlite-before-commit`、`sqlite-after-commit` | 用批选择器单选具体故障。实际运行还需该库和提交边界的受保护生产者，逐场登记同键、实际提交前后与结果。普通 Gate C 模式和批计划本身不会注入这些故障。 |

在途写的原实机回执逐字读回 256 KiB，SDK 尾部实际发送 0 字节。旧代尾部在新代启用后
才抵达的场景仍待实机取证。

活成员故障按实际停点分别取证：宿主捕获、首个或最后一个成员复核、中心发布前和中心发布后。
每个停点可使用对应的受控管理进程重启或丢回执，核对原键、发布和逐成员结果。

每个模式都要从同一原 Create 和 Save 读回实际 B。确认 Full 捕获的原 VMM 与 helper 退出，
原位置 Free 后再发原 Resume。重启管理服务后按原键查询和重放，核对新代 770 与旧令牌拒绝。
父进程通过默认用户 SDK 持续观察 C/20→21、PID、RAM nonce、文件偏移、`/home/ubuntu` 和
jq/tree。空名单模式在 Unloaded 时独立读回零派生操作。恢复后按原 Resume 的目标代保存新 B，
核对新 Save、原 Redis、宿主 SQLite 和逐件摘要，公开 Fork 一支。默认用户 SDK 见证该分支
从新 B 的 21→22，父进程仍为 21。验证关闭后的旧令牌拒绝和额度归还，独立归档新旧两份 B。
活成员模式分别确认两支或撤销后的单支从原 B/12→13；关闭一支后再读兄弟。
保留 `gate-c-result.json`、原 Save intent 和 B 归档、原停止回执及所选模式的原件。
[独立核验](../tests/system/training_checkpoint_gate_c_verify.py)返回 `product_settlement`、
`physical_slot` 与原回执摘要。卷、cgroup 和 HostLease 的真实释放由主控按同一试次单独签收，
批回执的 `closeout` 须绑定原释放证据。

### 首个 B 的来宾能力试次

[计划与运行入口](../tests/system/training_checkpoint_guest_probe.py) 只运行一次 B。主控在批准候选整合
线 2 的 770 协议（含 `checkpoint_material_observe`）后，于独占租约对固定 Firecracker、内核、CRIU、
envd、10 GiB 镜像及原版 SDK 逐项核对。[暂存入口](../tests/system/training_checkpoint_guest_stage.py)
从受保护镜像建立一次性副本，写入独立试次的 init 和 Firecracker 配置。示例参数如下。

```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_guest_probe.py --plan --mode stable
bash scripts/python-entry.sh tests/system/training_checkpoint_guest_stage.py \
  --mode stable \
  --image "$APPROVED_GUEST_IMAGE" --image-sha256 "$APPROVED_IMAGE_SHA256" \
  --kernel "$APPROVED_KERNEL" --kernel-sha256 "$APPROVED_KERNEL_SHA256" \
  --sdk-site "$PINNED_SDK_SITE" --output "$PRIVATE_SHORT_FIXTURE"
```

已批准以内置方式提供 vsock 时省略 `--modules`，已批准独立模块资产时加该开关。
主控使用原物理宿主准入与当前实验租约，从 `$PRIVATE_SHORT_FIXTURE` 启动受控 Firecracker
`--no-api --config-file firecracker.json`，由原监督者持有 VMM 进程并将本次启动独立记录在
该目录的私有 `serial.log`。Firecracker 和探针均使用持有本轮试次目录的非 root 测试账号。
运维在受信检出从[只读观察器](../tools/checkpoint_lease_observer.py)安装固定入口：

```sh
sudo install -d -o root -g root -m 0755 /opt/sandproof-checkpoint-observer
sudo install -o root -g root -m 0755 tools/checkpoint_lease_observer.py /opt/sandproof-checkpoint-observer/observe
```

授权测试账号以无交互 sudo 运行这个安装入口。观察器仅接收一个 64 位十六进制 ID，只读取
`/var/lib/sandproof-ci/supervisor` 下的原标记，并用原准入锁及设备/inode 读回核对。
试次前后必须返回同一组原身份，测试账号的自建标记不可用于物理回执。
释放由主控按同一 VMM 和租约身份收尾。

```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_guest_probe.py \
  --mode stable \
  --vsock "$PRIVATE_SHORT_FIXTURE/b.sock" --serial "$PRIVATE_SHORT_FIXTURE/serial.log" \
  --ci-state-root /var/lib/sandproof-ci/supervisor --lease "$EXISTING_HOST_LEASE" \
  --image-sha256 "$STAGED_IMAGE_SHA256" --output "$PRIVATE_B_EVIDENCE"
```

通过真实 770 导出原 CRIU/DeltaFS ext4 材料到宿主，逐件验证长度、EOF 和 SHA-256 并同步；
在同一 VMM 内确认原 SDK 工作负载、工作区和来宾侧原始材料已经销毁后，只从宿主留存的完整材料
导入一份全新的私有候选。原版 SDK 核对 B 的 12→13、打开文件偏移、磁盘标记和原进程内 nonce，
与原 C 的 20 对照。结果区分明确的无 vsock、模块 ABI 拒绝、CRIU check 失败或实际 restore 拒绝、
DeltaFS 首次失败及连续捕获限制。未读到明确原因时保存未定。一次来宾启动按固定 init 准备 devpts、共享内存和 loopback。原能力路径中的同一次
`criu check --no-default-config` 记录真实退出码、超时、有限合并输出和启动环境。记录同时写入私有串口及
`result.json` 的 `criu_check` 字段。另行报告 `criu_restore`，只有实际发出 prepare 后才进入恢复阶段。
成功的 check 继续原 DeltaFS 和捕获路径。取得原 SDK B 见证和捕获回执时分别立即持久记录
`source-before.json` 与 `capture-receipt.json`，后续失败保留这两个文件及其摘要。
源退休未定时按源身份、SDK 推进、第二次捕获、两类 scope 退出、envd 退出和材料去除记录
有限错误与已确认步骤。原 worker 仅在异常退出时打开来宾串口输出原文件操作、errno 和身份；
退休侧另读原 PID/start、pidfd、进程状态和原 cgroup。冷导入未定时记录客户端已写字节、
来宾已读字节、原接收检查点与实际 errno。import v2 写入 `SPC-END\0` 和原清单二进制摘要，
保持连接直到原 ACK。stable 保持原 `/work` 的挂载，导出两卷。源恢复执行后先用原 SDK
完成同进程零步并核对 B，再推进到 C/20。冷准备分配新的私有会话，核对 B/12→13。
DeltaFS 对照片在暂存和探针同时传 `--mode delta`，仅供隔离切层诊断，禁止用于公开捕获。
若切层后原写者退出，则保持捕获未完成。原写者活着且完成导出时才验证连续捕获拒绝。
该来宾试次的验收覆盖隔离 770/771、真实材料和原 SDK。

#### 使用原 B 材料的独立冷导入

主控可在同一独占窗口另外暂存一份新磁盘。暂存与探针均选择 `--mode cold-only-v2`，在 init
中写入独立的来宾运行身份和新运行代。新 VM 使用与原试次相同的批准内核、镜像及 SDK。
运行探针时使用上面的宿主参数并增加以下三份原始摘要。

```sh
bash scripts/python-entry.sh tests/system/training_checkpoint_guest_probe.py \
  --mode cold-only-v2 \
  --vsock "$PRIVATE_COLD_FIXTURE/b.sock" --serial "$PRIVATE_COLD_FIXTURE/serial.log" \
  --ci-state-root /var/lib/sandproof-ci/supervisor --lease "$EXISTING_HOST_LEASE" \
  --image-sha256 "$COLD_STAGED_SHA256" --output "$PRIVATE_COLD_EVIDENCE" \
  --cold-from "$ORIGINAL_RUN" --source-manifest-sha256 "$ORIGINAL_MANIFEST_SHA256" \
  --source-readback-sha256 "$ORIGINAL_READBACK_LIST_SHA256" \
  --source-results-sha256 "$ORIGINAL_RESULTS_LIST_SHA256"
```

原盘必须保留在其已记录路径和设备/inode，原 VMM 退出回执与三卷固定材料必须可读。入口只读
复核源盘合成文件、独立 B nonce、PID/启动时钟及原清单和保存键。对目的 VM 先 import、再查询
原 imported 状态，然后 prepare 和 SDK 验证 B 的 12→13。只有新候选进入清理。此入口
不重新 capture，不比较 C 的第 20 步，也不签收中心或宿主账本。


