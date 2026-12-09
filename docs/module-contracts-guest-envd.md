# Rust 来宾守护进程（envd）模块合同（#311）

[文档目录](README.md) · [Stage1 模块合同](module-contracts.md) · [Rust envd 验收清单](testing-plan-guest-envd.md)

> 本页为实验性 Rust envd（`sandbox-guest-*`）的独立合同，不在 v0.3 控制面最小验证内核范围内。

### Rust 来宾替换的合同入口（#311）

Rust 来宾配置版本 3 的 `input_chunk_bytes` 只限定一次内部 pipe/PTY 写入的借用切片，不是公开 SDK 单次调用或累计命令输入上限。较大的单次 `send_stdin` 在原 HTTP 请求总字节、帧、条数、并发和绝对期限内接受；完整解码请求仍计入原请求驻留预算，不宣称任意大小或零复制。所有内部切片绑定同一原身份和同一写锁，重叠请求不能交叉写入或建立等待队列；每块后让出调度，原终局/请求取消仍可中断，已交付前缀不重放。原命令正文预算超限在写入前以 HTTP 429 / Connect `resource_exhausted` 和 `command request exceeds configured body limits` 拒绝；占用写锁和未知 I/O 不伪装为大小拒绝，不关闭原 stdin、不换 PID。版本 2 的 `stdin_bytes` 不作为别名或旧模式保留，新不可变模板须绑定新版配置与实际产物摘要；现役 Go 模板不变。

正式来宾监听器在原套接字读取处执行 `buffer_bytes` 的单次读取边界，不仅依赖 HTTP 库的缓冲增长配置；分配器余量不能变成一个更大的实际读取。仍使用原正文/帧/条数限制、原连接/请求期限和单次准入；没有拼接重放、扩大请求总量或放宽上传完成确认。此边界不是整个进程的内存上限，HTTP 库预分配及内核缓冲仍属于原显式边界之外的资源。

来宾处理器在正文未读完时返回响应，会明确关闭该连接的复用。原 HTTP 层完成响应写入后先结束发送，传输层继续有限接收并丢弃未完成的输入：额外读取最多 `buffer_bytes` 个原始字节，使用 1024 字节缓冲；收尾期限取“开始收尾加 `header_timeout`”与原连接截止点的较早值，输入不能刷新期限。HTTP 层已经读取的缓冲和内核缓冲不计作这项额外读取，也不因此免除原预算。清理一直占用原连接名额，没有额外任务或等待队列；到达清理上限或读取失败计入连接失败，原绝对期限耗尽仍计入到期。响应写入完成、TCP 发送结束和 SDK 已解析错误是不同事实，不承诺错误响应必达，也不自动重放请求。

本页的“头拒绝不读取正文”指业务准备/解码不轮询被拒绝的正文；上述拒绝后的传输清理只接收并丢弃原始字节，不解析 JSON、解压、执行命令、写文件、授权或派发下一条请求。正常已完整消费的请求不进入此收尾。该策略只接入原来宾 HTTP/1 监听器；不将明文 TCP 的关闭流程当作 TLS、外部代理或中心/宿主全部入口的保证。

上传与一元文件回复的有限 JSON/gzip 载荷共用[有限响应所有权](../sandbox-guest-service/src/finite_body.rs)：阻塞编码结束后不保留等待下一块的阻塞任务；最后数据块持有原请求/文件名额，全部字节副本释放后归还，不要求 HTTP 再读取一次 EOF。中间块仍须完整释放才交付下一块，取消编码仍等实际工作退出后归还；原预算和绝对期限不变。未知长度下载继续使用原阻塞源，不把有限载荷与真实流读取混为一谈。

现役模板继续使用固定 envd。#311 在同仓库实现来宾命令/文件服务，公开路径仍经中心和私有宿主网关；中心/宿主链冻结并完成对应实机验收后才切换新不可变模板。下面区分冻结合同、组件、正式入口接线与各层验收；精确版本、通过项和未运行项在[#311](https://github.com/VeriInfra-Lab/sandproof/issues/311)记录。合同样例和组件实现不代替实际来宾替换的独立证据。

固定依据为 SDK 2.51.0 / `ccaf9fc0ffe6ac39c7ec786af7608ab1de19467b` 和 runtime `f455fd58fa3f289e78ce1de690c35968d8d29322` 的 [process.proto](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/spec/process/process.proto)、[filesystem.proto](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/spec/filesystem/filesystem.proto)。[共享协议样例](../tests/compat/guest-service-contract.json)由固定 SDK 的生成类型读取并往返编码；同一文件也由 [Rust 命令协议](../sandbox-guest-runtime/tests/protocol.rs)、[文件协议](../sandbox-guest-runtime/tests/file_protocol.rs)和[初始化组件](../sandbox-guest-service/tests/session.rs)消费；共享样例不是另一份能力矩阵，也不代表完整协议对照已通过。

| 入口 | 保留的行为与当前边界 |
|---|---|
| `process.Process/Start`、`Connect` | Connect JSON 流；保留 cmd/argv/cwd/env/user、stdin 的缺省/显式值、Start→原字节 Data→真实 End；非零退出原样返回。Connect 不重新执行命令、不重新计执行期限；无订阅期间完整输出重放不在既有承诺中 |
| `List`、`SendInput`、`CloseStdin`、`SendSignal` | 固定选择器和错误映射；输入是 bytes，空输入与关闭 stdin 不同；信号请求成功不等于主进程或后代全部退出。结束记录先保存再从活跃表移除；短期保留需有条数/字节/期限界 |
| PTY `Start` / `Update` / 输入 | 当前进程路由及固定 SDK 已有该协议，不因首批实现只覆盖管道而删除；PTY 输出使用单独通道，关闭 stdin 的适用性按固定端点合同 |
| `GET/POST /files`，`Stat/MakeDir/ListDir/Move/Remove` | 保留普通/流式与批量组合、文件属性、相对路径/home、归属和部分失败。文件 `user` 不是来宾用户间 DAC 边界；原固定行为见本页文件合同 |
| `GET /health`、`POST /init` | 健康不等于已鉴权或模板就绪；初始化由宿主管理通道执行，重复的同一受限初始化须符合既有恢复合同，公开网关不新增初始化入口 |
| 文件 watcher | 固定 SDK/端点具有 WatchDir/CreateWatcher/GetWatcherEvents/RemoveWatcher，但[当前两端路由](../sandbox-data-transport/src/request.rs)拒绝这些调用。保留现状并显式记录；扩大公开范围需先复核，不以 proto 中存在接口当成已经支持 |

**错误交付阶段：**错误码目录只列 Connect 一元状态，不能代替流式 EOS、原始文件 JSON 或传输失败的端点合同。当前交付边界如下；每项仍受原连接绝对期限约束，连接已经断开或到期不能保证客户端收到回复。

| 阶段 / 触发 | 对外观察 | 效果与容量责任 |
|---|---|---|
| 监听连接池已满、头解析或连接期限失败 | 关闭连接；尚无完整业务错误响应 | 不创建新连接任务或重放业务；已经占有的任务按原期限收尾 |
| 命令普通/控制、文件 RPC、原始文件请求池已满 | 固定 HTTP 429、`application/json`，正文 `{"code":"resource_exhausted","message":"request capacity exhausted"}`；`Connection: close`、`Cache-Control: no-store`；HEAD 仅返回同一表示长度及头 | 鉴权、账户查询、正文读取与业务执行前拒绝；不启动阻塞编码、不排队、不占已满请求池，发送及有界丢弃归原连接预算 |
| 已准入，已分类的令牌/账户、方法、Connect 头/JSON/gzip、查询/路径或业务拒绝 | 保留下文各原端点的状态、完整文本、顺序和响应格式；流式协商后的错误按 HTTP 200 + Connect EOS，一元和 `/files` 按各自错误响应 | 保留原名额、期限与所有已发生效果；是否有副作用取决于实际阶段，不能只看状态码 |
| 已准入但无法分类的账户/资源/配置/时钟/I/O 错误，或错误编码本身超限/失败 | 继续关闭连接，不反射内部诊断，不伪造 429、504 或业务成功 | 未收齐结果不等于没有执行；原工作和最后字节副本退出前不归还其容量，不自动重试 Start/文件修改 |
| 响应头已发送后正文来源、期限或传输失败 | 中止正文；不补成功 EOF、Connect EOS 或替换 HTTP 状态 | 保留已发送字节及已完成的文件/进程效果；signal 成功也不替代实际 wait/VM 收尾 |

[准入拒绝共享样例](../tests/compat/guest-service-contract.json)由实际 GuestHttp 和固定同步/异步 SDK 消费；具体执行入口见[测试清单](testing-plan.md)。上述 429 是本地容量拒绝合同，不宣称固定 Go 在相同负载下存在同一容量或拒绝点。其余未知失败的细化映射不从通用码表推断。

**已确认的 PID 政策与待接通边界：**内部事件必须绑定来宾服务会话、命令编号及真实 PID/创建证据，控制操作使用稳定进程句柄或等效的原进程绑定。固定 SDK 公开选择器只有 PID 或 tag；内部增加会话字段无法区分迟到的旧 PID 请求与同号新进程请求。owner 已确认下述同 VM 内拒绝复用、跨服务重启保留及异常时拒绝启动的方案；这不表示纯核心已经解决公开句柄歧义或完整命令入口已启用。envd 重启后旧命令可按既定合同不可重连/未知，不能认领同号新进程或重执行旧命令。

选定方案保留真实 PID：在同一 VM 内记录已保留用于发布的 PID，启动子进程先停在可信执行闸门，取得稳定句柄和创建证据，确认该 PID 从未使用并持久保存记录后才执行用户命令。拒绝复用发生在用户代码执行前，不自动重试另一个 Start。记录跨服务重启保留，与原 VM/启动身份绑定；记录缺失、损坏、写入不确定、容量耗尽或 PID 超出可表示范围时拒绝新启动。位图中的 PID 不因进程结束、启动失败或回复丢失清除；原活跃表丢失后不接管进程。tag 的确定性查询、重复启动拒绝及 30 秒保留/复用清理已获 owner 单独确认，具体语义见下文；公开错误映射与部署配置仍须技术复核。

[持久 PID 集](../sandbox-guest-runtime/src/pid_claims.rs)已实现独立文件端口，调用方显式提供原 VM 的受信任绑定摘要、私有目录 FD、预期 UID 和包含上界的 PID 范围 1..=max_pid，表示上限为 4,194,304，没有生产默认值。首次 create 仅供可信的新 VM 制备，采用排他创建；正常重启必须 open 已存在且完整的同绑定/范围文件，缺失/损坏时不新建、修复或清空。固定版本头、PID 0 保留位、尾部未用位及 SHA-256 校验覆盖整个位图；最大持久图像 524,373 字节，校验读取另有同尺寸副本，哈希/文件系统分配另计。文件为预期 UID 的私有普通单链接文件，NOFOLLOW/NONBLOCK 打开并持有单写者锁；通过同一目录 FD 核对名称/inode。claim 在原写者上置位并同步后才返回绑定完整 CommandIdentity 的不可克隆回执；写入/校验失败或 panic 毒化当前写者。重开只接受完整有效图像并重新确认同步，不修复中断状态；没有发布回执的写前失败可仍为旧图像，已完整保存的新位继续拒绝复用。目录来源/祖先、VM 绑定生产、首次制备唯一性及真实持久存储由调用方保证；不能抵抗来宾 root、同 UID 篡改、有效旧图像回滚或虚假 fsync。

[服务会话分配](../sandbox-guest-runtime/src/pid_claims/session.rs)在同一单写者文件的 44..52 字节保存 little-endian u64 高水位。可信新 VM create 初始为 0；allocate_session 校验原图像后递增，写计数与摘要、fsync 并复核后才返回非零编号。回复丢失或后续启动失败不回收已持久编号，u64 耗尽拒绝且不回绕，不新增随历史增长的文件或日志。会话写与 PID 写共用毒化状态，写入未知或 panic 后两类操作都拒绝；重开只接受完整图像并重新确认同步。此编号只供同一次启动的原活跃表和命令装配，不是访问令牌，也不接管旧进程。格式从 v1 变为 v2；原 v1 文件即使校验正确也原样拒绝，不自动迁移、清空或在同一 VM 重建。新模板只允许可信的新 VM 制备 v2；需要保留既有 v1 VM 时应继续使用相配旧实现，后续迁移须另行复核，不能删除文件绕过拒绝。VM 绑定摘要仍采用原 v1 域，格式升级不改变 VM 身份。

[正常启动状态装配](../sandbox-guest-service/src/startup.rs)在 Unix 将同一可信元数据源、原 Session 和已存在 PID 集连接起来。先验证启动/初始化/PID 范围配置，无队列占用一个共享启动名额；在同一绝对期限内读取元数据，再将原目录 FD 交给阻塞任务调用 PidClaims::open。正常入口没有 create、修复、迁移或空表回退；缺失、损坏、绑定/范围不符及另一写者按原有类型拒绝。打开后在同一原期限/阻塞任务内持久分配服务会话；成功返回该非零编号、未初始化 Session 和仍锁定的原 PID 集，供 daemon 共同装配，不认领旧活跃进程。

VmIdentity 的稳定绑定为 SHA-256：域字节 `sandproof/guest/pid-binding/v1` 加 NUL，然后依次加入 instanceID、templateID 的 u64 小端 UTF-8 字节长度和原字节。两个 ID 须非空、无 NUL，合计字节不超过显式上限；访问令牌、默认上下文和服务重启不参与摘要。可信新 VM 制备可调用同一派生函数再显式 create；旧任意绑定格式不自动转换。前提是受控 MMDS 的 instanceID 永远对应原 VM 创建身份且模板身份不变，不以摘要本身证明身份真实性，也不抵抗旧有效盘回滚或来宾 root。

返回 Session 的 PinnedMetadata 保留同一元数据源和不可变 ID，每次原 Session 需要新的元数据交换时，先拒绝 ID 改变，再允许原令牌验证/轮换；原同 token 重复初始化行为保持。启动读取的令牌 hash 不预先授权客户端，不保存在身份对象里。目录祖先/预期 UID、元数据响应与先行分配、阻塞线程数仍由可信装配约束。排队/运行中的文件打开不能被超时中断，原名额保留到任务和遗留结果实际退出；取消后结果持有的锁定 FD 先释放，再归还启动名额。排队任务在开始及 open 返回后检查等待者是否已取消；已进入的计数写入不能中断，取消/超时仍可能烧掉编号，绝不自动回收。启动取消或故障不会重放用户命令。下述正式入口消费该组件；不可变模板安装和 E04/E06/E09 整体验收按[验收清单](testing-plan.md)独立核对，版本证据在[#311](https://github.com/VeriInfra-Lab/sandproof/issues/311)记录。

[来宾正式入口](../sandbox-guest-service/src/daemon/entry.rs)实现 Linux 二进制 `sandproof-guest-service check|initialize|serve --config /absolute/config.json`。只接受一个显式配置路径，不读取生产预算、PATH、账户或 MMDS 地址的环境变量替代值。配置文件最多 1 MiB，在同一 FD 上以固定缓冲读取并检查实际字节，再按[唯一结构](../sandbox-guest-service/src/daemon/config.rs)解码；版本为 3，全部字段必需，未知/重复/错类型字段拒绝，时长采用 Serde 的 secs/nanos 表示。字段直接复用原组件预算类型；进程配置、响应、登记、文件和时区校验也复用原规则，不把 JSON 解码成功当成可启动许可。[测试配置](../sandbox-guest-service/src/daemon/tests/configuration.json)只为可执行回归材料，worker 指纹是三个字节 abc 的测试摘要，不是可执行文件、生产默认或已复核的部署预算。

两个 Linux 二进制另接受唯一参数 `--version`，输出[服务](../sandbox-guest-service/src/build_info.rs)/[worker](../sandbox-guest-runtime/src/build_info.rs) 的紧凑 JSON，不读取配置、打开 gate、连接 MMDS 或创建运行时。字段区分自身包版本、配置版本、私有 worker 协议与 PID 存储格式，并报告编译目标 OS/架构；与[输入锁](../references/v1-baseline.json)逐项回归核对，不冒用 Go envd 0.9.0，也不改变 SDK 协商字段或健康响应。包版本不是精确源码或二进制身份；这些输出不宣称已安装、就绪、协议完全兼容或已证明。

配置 v3 必须显式给出 worker 的 package_version、protocol_version 和 artifact.bytes/sha256；静态阶段拒绝与本服务所链接 runtime 的包/协议版本不一致，以及零/不可表示长度、非 64 位小写十六进制摘要。旧 v1/v2 配置原样拒绝，没有缺省指纹或自动迁移；旧版安装材料须按精确构建产物重新制备 v3，不能只更改版本号或改写旧运行实例。initialize/serve 在原受信任 worker FD 上[核对指纹](../sandbox-guest-runtime/src/artifact.rs)，从偏移零用固定 8 KiB 缓冲及一字节超长探针读取，前后核对普通文件类型/长度，比较实际完整内容的 SHA-256；每段及完成前检查原启动期限。错长度/摘要或 I/O 失败在 MMDS、PID 文件访问与监听之前拒绝，不执行候选文件来相信它的自报版本。配置中的版本与摘要由可信制备者共同登记；校验不是签名、ELF 适配或源码出处证明。下述准备入口登记源码与双二进制摘要；配置与受保护不可变模板描述的消费、实际构建/安装仍须按[验收清单](testing-plan.md)的 E09 核对。

[来宾产物准备](../tools/prepare_guest.py)提供 `scripts/python-entry.sh -m tools.prepare_guest --config /absolute/private.json`，只在受控、可回收的 Linux x86_64 构建环境运行，不启动 VM 或安装模板。配置精确包含 candidate（40 位 Git 提交）、checkout、output、cargo_home、toolchain_bin、timeout_seconds（1..3600）和 max_log_bytes（1..16 MiB）。已有输入目录及输出父目录须为调用者的规范私有目录，output 须为与检出、缓存、编译器分离的新目录；失败后也不复用原目录。工具链目录提供固定原生 cargo/rustc，不使用 rustup 代理或联网补料；缓存与构建镜像须预先审核，编译脚本不是租户输入。构建临时盘、内核、链接器、动态库/编译器后端及残留回收由该隔离环境负责，工具自身的日志/产物字节界不冒充整个构建的内存或磁盘界。

准备从该提交的 Git 对象导出 source.tar，显式固定归档权限、至多 128 MiB/10,000 个条目，复用原[归档校验/展开](../tools/template_inputs.py)，不把脏工作区或未跟踪文件当成编译输入。归档中的工具 Python 文件集合及字节必须与运行配方一致；核对归档内 Cargo.lock、输入锁和 Rust 工具链版本。两个二进制在本次独立 target 中一起以 release、locked/offline、Linux GNU x86_64 构建，release debug assertions 明确关闭，不开启 SDK 测试 feature。复用原[有界命令执行](../tools/template_worker.py)的单一期限、日志上限与实际退出检查；新增 cwd 参数只作用于子进程，不改变父进程或既有默认行为。子进程环境按白名单建立，不继承 App 密钥、代理或 RUSTFLAGS；工具只保证依赖离线，没有为构建脚本另造网络/执行隔离边界。

准备实际执行两份新产物的 --version，经原有界 JSON 命令读取器与同一输入锁逐项核对，读取前后核对二进制/编译器指纹，再复制并同步固定文件名的产物。最终[清单](../tools/guest_artifacts.py)记录 Git commit/tree、源码归档、Cargo/输入锁/配方摘要、工具链报告与入口文件摘要、服务/worker 精确字节和 SHA-256，沿原一次性持久写入发布；失败保留本次目录，不自动重建、重放或替换旧材料，发布后失败可能已留下清单。清单不含模板已验收或运行成功判据。消费方必须先从独立受保护输入取得 manifest_sha256；load 再核对原清单、source.tar 和双二进制，不能用清单自己的内容批准自己。worker_configuration 只返回原配置 v3 的 worker 片段，不生成生产预算或代替静态 check；本次私有 source/target/log 等诊断材料不属于安装载荷。

同一消费者的 template_identity 另接受独立批准的私有配置路径及其 SHA-256，在同一有限 FD 读取中核对配置实际摘要、版本和完整 worker 片段与原清单一致，再产生上述 guest 描述。配置的其他预算/路径仍由原 daemon check 校验；该读取器不执行产物，不声称配置已可启动或文件已经进入 rootfs。下述显式安装/暂存入口消费该描述；下述自助监督通过显式受保护配置接入，省略配置时现役 Go envd 路径和 SDK 协商字段不变。实际 release、链接库/镜像兼容、安装字节与描述一致性及 KVM 验收分别补证。


[原模板 worker](../tools/template_worker.py)在原 assigned disposable Linux VM 守卫内接受显式 `--rust-guest-profile /absolute/private.json`；省略参数仍使用固定 Go。受保护 profile 至多 16 KiB，精确包含 release（原私有双产物目录）、manifest_sha256、configuration（原私有完整配置文件）和 configuration_sha256，不来自租户构建请求。宿主完整审计源码归档，worker 使用独立的 runtime profile 读取入口，只复核已上传的清单、双二进制和配置；配置必须监听 `0.0.0.0:49983`、owner_uid 为 0，worker 为 `/opt/sandproof/sandproof-guest-worker`、PID 目录为 `/opt/sandproof/state`、gate 为 `/run/sandproof-guest/gates`。Rust 模式的原工具 profile 不再包含 envd，BusyBox 另须具备 mv/sync；Go profile 不变。

[安装器](../tools/template_guest.py)复用原 `/opt/sandproof` 保留路径和镜像内路径解析，只在新候选目录复制固定 service/worker、guest-config.json 和 guest-manifest.json，复用原有限长度/摘要复制并复查副本。根、opt、平台目录须为调用者所有且无组/其他写权限，不通过修改无关镜像目录绕过 daemon 的祖先检查。二进制为 0500，配置/清单为 0400，state 目录为 0700；源码归档/target/日志不安装进 rootfs。复制后的实际 service 在原 Commands 绝对期限和日志预算内执行 `check --config`，成功后重新核对已安装载荷；失败不产生新 VM 制备标记或成功候选。该检查在 builder 环境执行，不能替代新镜像内的动态库兼容和实际启动检查。

安装器写入私有 new-vm 标记；原 BusyBox boot 在网络与新 `/run` tmpfs 建立后，创建私有 gate 目录，先把 new-vm 重命名为 initialization-attempted 并调用 sync，再执行一次 `initialize`。无新标记时绝不执行 initialize，重复/符号链接标记拒绝；首次初始化即使在创建 PID 文件前失败，也已消耗自动制备资格。成功后才写原 boot-ready 标记，原 agent gate 保持并改为只执行 `serve --config`；respawn 不跑 initialize。整 VM 再启动也只打开原 PID 状态，缺失/损坏不补表，仍由原宿主责任路径处理失败和销毁。这是已确认 PID 政策的安装连接，不抵抗来宾 root、有效旧盘回滚或虚假持久化；尚无真实断电/文件系统故障证据。

**不可变模板与迁移：**Rust 服务作为新模板修订发布，受保护 profile 将源码清单、service/worker、配置版本、worker 协议、PID 格式及各实际摘要绑定到同一产物。制备、安装、模板验证和实际运行身份分别核对，不接受把已有 Go rootfs 重标为 Rust，或只改版本号而沿用旧字节。Rust 初始化/验证失败保留原失败和精确资源责任，不回退另一实现来生成成功结果。

既有 Go 模板及其运行实例按原不可变修订继续使用原服务；新 Rust 修订不改写其运行盘、命令登记或句柄。旧 Rust 配置/PID 格式同样按上文版本合同保留或拒绝，不对原实例自动迁移、补表或清空。原模板与别名机制保持；改变默认 `base` 是另一次显式别名发布，须先完成对应新修订的同提交验收，不能由安装器或 CI 选项静默切换。旧修订的退休沿原模板管理和引用规则处理，不因新实现验收通过便删除仍使用的旧材料。


候选状态包含安装时的 guest 身份。原[暂存入口](../tools/template_stage.py)同样接受独立的 `--rust-guest-profile`，只读取受保护材料，不在宿主执行二进制、解包或挂载镜像；状态中的 guest 必须与独立 profile 相同，不能自行选择信任 pin。新建与原编号恢复均将完整身份绑定到原 manifest，下载文件名消失后的交接恢复也不得丢失或更换它；没有受保护 profile 时拒绝带 Rust 身份的状态。暂存仍不是 Ready，后续登记/真实启动/精确收尾门保持。自助监督的显式接线见下文；真实 builder/运行 VM 的 E06/E09 使用[验收清单](testing-plan.md)中的独立实机入口，具体版本结果只在[#311](https://github.com/VeriInfra-Lab/sandproof/issues/311)记录。

[自助监督器](../tools/template_build_service.py)接受可选受保护配置 `rust_guest_profile`，值为上述私有 profile 的绝对路径；租户请求不能选择或替换它。完整 profile 与派生 guest 身份共同进入原 BuildStore 不可变配置摘要，同一路径换 pin 也不能重开旧库。创建私有窗口/VM 前重新审计并与原配置比对；构建 VM 仅收到 `/input/rust-guest/release` 下的清单/双产物，以及固定 config.json/profile.json，原源码归档留在宿主。额外 helper、配置和产物纳入上传大小与构建盘必要空间检查；worker 在上传后仍检查实际可用空间，不把必要条件视为可构建保证。

Rust 模式下全部准备上传由[有界上传适配器](../tools/template_build_upload.py)使用固定 SDK 2.51.0 的异步文件接口执行，复用原保护中心地址、helper/租户头和原 VM 访问令牌，不调用 SDK create/connect 或新增持久身份。每次只等待一个上传，文件读取 executor 固定为一个线程；文件以同一普通 inode、至多 64 KiB 块和一字节超额探测计数/散列，实际 EOF、路径/FD 身份及回执均检查原作业期限。SDK 对流式正文禁用自身总超时，因此外层 asyncio 期限覆盖等待响应并取消请求；迟到成功、未读到完整 EOF、替换/增长/截断或摘要变化均不能运行下一阶段。外层 owner 在 Python runner 的有限 executor 等待窗口结束后仍继续等待实际读取线程退出，随后才关闭文件；不可中断的宿主文件 I/O、固定 SDK/传输库及原中心网关仍是依赖，不宣称硬实时或内核 I/O 强制中止。取消不代表 VM 已清理，仍走原 Cleaning/精确结算；Go 上传路径保持原行为。

监督器在候选磁盘下载前严格比较 worker 报告与独立 guest 身份，发布前再次复核，并把原 profile 交给原暂存入口；重启及源文件名已消失的交接继续使用同一身份。已尝试发布但结果未知时保持原观察流程，不因材料变化重建或重发；原确定发布回执仍可观察。身份字段按 JSON 类型比较，不能以布尔代替整数。此接线已通过本地组件/回环检查，未默认启用生产 Rust 来宾，真实 Linux release、完整服务与 KVM 验收仍待补证。

`check` 读取原私有配置并构造原有界池，验证预算、路径语法、工作目录一致性和配置 owner 与内核有效 UID 一致；不访问 MMDS、安装路径、PID 文件或 MIME/时区来源，不绑定端口、不执行命令。线程数、阻塞线程数、线程栈及退出等待上限也显式配置，检查表示范围和基础约束，不承诺机器有足够内存。`initialize` 只供可信的新 VM 制备：可信安装者须先创建私有状态/gate 目录并安装 worker；读取实际快照和固定 Firecracker MMDS 身份后排他 create 原 PID 文件。它不由 serve 隐式调用，不覆盖已有或中断文件；取消前尚未开始的制备任务跳过写入，已进入的调用可能留下完整或不完整文件，失败不表示没有副作用。

`serve` 在同一启动绝对期限内观察输入、读取 MMDS、open 原状态、烧掉新服务编号并[装配原组件](../sandbox-guest-service/src/daemon/assembly.rs)，之后才绑定显式地址。命令注册表与登记器使用同一 VM/服务编号，初始化、命令、文件传输和文件 RPC 共享同一 Session 与有界账户池；普通与控制命令各有独立请求池。加载实际固定 Linux MIME 来源和配置选定的时区文件，不使用测试路由或内建 UTC 替身。配置读取在运行时建立之前完成；期限不能中断文件系统调用，已排队/运行的工作继续拥有原路径/FD 至实际退出。入口只启动一次，不自动重试或重建状态。SIGTERM/SIGINT 停止接受连接并沿原连接期限排空，之后按配置等待运行时；输出的 transport stopped 只表示传输停止，不能作为用户进程、后代、文件操作或 VM 已收尾的回执。

正式 `serve` 在配置的阻塞线程总额至少为 2 时，将其中 1 个划给 CloseStdin、SendSignal 和 Update，其余供普通请求使用；独立控制执行器不增加异步工作线程或线程栈总数。所有路径保留原共享账户池及完整准入额度，预留控制执行器不缩减普通账户名额；显式 Basic 的控制请求仍可能在共享账户池耗尽时被拒绝。阻塞线程总额为 1 时保留原共用执行行为，不声称存在预留执行容量。控制请求从账户预检、正文解码、原错误编码到一元响应编码使用同一执行器；可检查的 Ready 即使稍后换到另一任务执行，也保留该选择。普通 Start、文件工作和流式响应不继承控制执行范围，底层 `CommandHttp::new` 仍由装配方显式提供可选控制执行器。两个运行时的停机等待共用原配置总时长，取消、排队及运行中任务仍计费至实际释放；分区不强制中断系统调用，不保证任意控制负载的一秒延迟，也不预留账户名额。

[受信任启动路径](../sandbox-guest-runtime/src/startup_files.rs)从 `/` 的原目录 FD 逐层 openat，不跟随任何配置/状态/gate/worker 路径中的符号链接；祖先须为 root 或当前 daemon owner 且不可被组/其他用户写入。最终目录为原 owner 的私有目录，配置为私有普通单链接文件，worker 为不可被组/其他用户写入的可执行普通单链接文件；非阻塞打开后先检查类型，FIFO 不进入读取。时区仍按原专用 loader 允许受信任的 `/etc/localtime` 链接。路径及启动摘要观察不抵抗 root/同 owner 篡改、挂载替换或旧有效盘回滚，也不把随后按路径 exec 绑定到已关闭的原 FD；可信安装必须在服务生命周期内保持 worker 及祖先不变，来源与版本仍须绑定不可变模板。

上述正式入口由受保护模板配置接入，tag 使用下述共用 HTTP 分派。组件、静态 check、Go/Rust 双端、真实 MMDS/daemon 故障及资源/KVM 结果各自按[验收清单](testing-plan.md)核对；配置预算或某一层通过不使全部 E01–E10 自动成立，具体交付状态归 #311。

[命令准备所有者](../sandbox-guest-service/src/command/preparation/owner.rs)将原目录/socket/管道/PTY/worker spawn 放入一次阻塞任务，避免这些同步操作占用异步执行线程。进入队列前已持有原命令记录，排队和运行期间继续持有同一授权、请求及准备参数；不新增重试队列或刷新期限。阻塞任务实际开始时重新核对原绝对期限、请求/等待者是否仍在和是否已有撤回决定，已撤回或到期不调用 spawn。开始后取消不能中断 syscall 或提前归还额度；正常错误确认未创建 child 后，将失败通知与原记录随阻塞结果保留到异步准备任务消费或丢弃该结果，再按原顺序先归还记录、后报告 Stopped；尚未继续轮询的准备任务不能在原记录已复用后积累。成功则连同原 child 移交至既有异步握手/登记/清理。若等待者已丢失而返回可能已有 child，析构仅请求停止并隔离原记录，不能伪造实际 wait；panic 同样保留未知责任。队列项数由原命令记录额度约束，线程数由原 daemon 阻塞线程配置约束，不等于内核 I/O 可中断、系统调度实时性或整机内存峰值已验收。

[准备到 PID 登记连接](../sandbox-guest-service/src/command/registration.rs)通过 PendingCommand::register_pid 等待原 gated worker，将同一票据移入阻塞持久化任务。PidRegistrar 克隆共享独立的单写入名额，进入等待/阻塞队列前预留，原进程即使已到期并收尾，存储名额仍保留到实际文件任务退出；繁忙直接拒绝，不用进程名额代替磁盘任务预算。排队取消在写入前检查，执行中取消可保守烧掉 PID，但不会自动放行代码。返回的 PidRegisteredCommand 固定原票据和实际持久回执，仍须由调用方先安装同一身份的活跃选择器预留，再消费 commit；原执行/准入期限不刷新。失败/丢弃沿原准备所有者停止和 wait，容量只在实际收尾后释放。持久位图本身不是活跃登记表；下述组件连接内存 PID 记录与终局保留，PID/tag 查询已接入共用命令 HTTP 装配；正式 daemon/config 由上文入口装配，不恢复跨服务活跃进程；实际部署和重启故障须使用同提交产物，按[组合验收](testing-plan-guest-envd.md#rust-envd-的组合验收311)分别核对。

[有界 PID 登记](../sandbox-guest-service/src/command/registry.rs)已连接持久回执和原命令 owner，并供共用命令 HTTP 装配使用；该 Linux 组件通过上文正式 daemon 装配进入显式 Rust 不可变模板，不单独形成另一部署入口。调用方显式配置 VM 绑定、服务会话、登记条数、逐记录编码字节与终局保留时长；固定 Go 和已确认的公开规则均为 30 秒；底层组件仍接受显式正时长；CommandHttp 构造及正式 daemon 静态配置只接受精确 30 秒，其他值在 MMDS/PID 工作前拒绝。prepare 前预留登记名额并按最大 PID 检查整条 List 元数据编码，保存调用方原配置的副本；编码字节不冒充容器/分配器或整个进程 RAM 上界。publish 拒绝错 VM/会话和已有 PID，先装入精确记录再派发原票据。独立登记任务在 HTTP 等待者之外保留 commit、控制句柄和原始订阅：受理前取消停止原 gated worker，受理后丢失 Start 回复只丢失该回复/订阅，不丢失登记、不重执行。准备清理未知或 owner 丢失保持 unavailable 并继续占额。

live 只取已启动未终结的原控制句柄，connectable 另允许保留期内的原终局订阅；都不凭数值 PID 接管进程，正式分派仍须每请求重新鉴权。List 只编码当前已观察活跃项，完整回复有独立预算。真实 wait 与对应输出收尾完成时由命令 owner 保存 completed_at；终局到期从此时计算，重连、延迟唤醒或 Start 回复丢失均不刷新。读取路径即使早于定时器清理也拒绝到期项；删除只匹配原记录，未知责任不按 TTL 释放，失败不能缓存成成功 End。登记元数据到期后可归还自身名额；仍持有命令/订阅/输出的外部使用者继续占原 CommandOwners 记录名额。登记组件已实现下述 tag 仲裁/查询，并由公开 Start、Connect 和控制分派调用，不恢复跨服务活跃进程。

固定 Go 的 tag 行为还包含遍历顺序差异：[getProcess](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/service.go) 跳过 nil tag，匹配后继续，遇到第一个不同的非 nil tag 就停止；因此重复 tag 取停止前最后一个匹配，唯一目标也可能因别的 tag 先被访问而返回 not_found。原 sync.Map 不保证遍历顺序。[lookupTerminated](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/connect.go) 则跳过不匹配项并取第一个匹配；clearTerminatedForTag 清除全部同 tag 的旧退出记录，以指针比较避免删除期间替换的新记录。空 tag 与 nil 不同。上述原方法已有受控遍历顺序观察，不表示完整 envd/SDK 双端已运行；owner 已单独批准 Rust 修正漏查并采用确定性规则：同一 VM/服务会话内，存活 tag 被占用时在执行前返回 already_exists；结束结果保留 30 秒，新命令复用 tag 时清除旧结果。该批准不表示完整入口或 VM 验收已完成。

登记组件在同一表锁内检查原记录和准备中的 tag 预约，再占用原登记名额；两个并发 Start 不能同时取得同 tag，空字符串是有效 tag，与缺失字段不同。逐记录 List 编码界仍先检查；每个预约最多另持有一份不超过该界的 tag 字节及有限集合/引用开销，预约集合条数不超过原 records 额度，不新增历史表。已存在的存活/准备记录返回 AlreadyExists，未知/失败但未清理责任返回 Unavailable，不能把未知当作已退出。查询跳过所有非匹配项，只取唯一匹配的原记录；重复内部记录视为异常，拒绝任意选一个。live_tag/connectable_tag 与 PID 查询共用状态、原完成时刻和期限判断；查询不刷新保留。

取消预约或 publish 的 VM/会话/PID 检查失败只释放新预约，旧结束记录仍可查询。持久 PID 票据成功装入新记录时，在同一锁内清除该 tag 的旧成功终局记录，然后放行原 worker；清除同时影响旧 PID 与 tag 查询，已取得的旧命令/订阅仍绑定原进程并持有自己的额度。旧定时任务被单次通知唤醒、实际退出后释放其登记名额；迟到删除仍比较原 PID 与记录指针，不触及新记录。新启动随后失败不恢复旧结果，不重放命令；登记满额仍可拒绝复用，不提前虚报旧任务容量已释放。tag 表示当前名称绑定，不能提供旧 tag 请求与新绑定的区分；永久 PID 拒绝复用规则保持。公开 tag Start/Connect/控制和对应重复/缺失错误映射、正式 30 秒装配已接通；固定 SDK、真实双端及重启差异须分别按原验收入口核对，不从登记组件测试推断整体验收通过。

已加入的 [sandproof-guest-core](../sandbox-guest-core/src/lib.rs) 只承担两个有限局部决定，不依赖 HTTP、Tokio、文件系统或宿主控制器：

| 类型 / 入口 | 输入及决定 | 适配器仍须履行的责任 |
|---|---|---|
| `CommandStream` | 每订阅的完整内部身份、输出模式、驻留字节预算、实际管道/PTY EOF、主进程退出与输出消耗；仅退出及输出完整排空才给出可发送的 End，非零码保留 | 在同一登记会话匹配原进程及管道；真实 wait/读写不能伪造。订阅数量、消息编码、实际分配/内核缓冲另有预算；慢消费者不能无限阻塞其他订阅 |
| `Transfer` | 单文件总预算、驻留预算、可选长度、实际接收/短写与 EOF；完整输入/写入及必要 close/metadata 成功后显式 `finish`；断流/磁盘错误保留已写字节 | 有界读取和实际文件 I/O、路径/账户处理、元数据与错误映射；不能将写入计数当作 fsync、整体事务或回滚证据 |

命令驻留计数在消费后归还，不累计全部输出；文件总量预算与驻留预算分开。取消/超时只结束相应订阅/传输，不推断进程已停止或文件未改变；失败对象不会自动退还尚未确认释放的底层资源。实际服务的进程、连接、订阅、请求、终局保留和日志预算仍须在后续实现中逐项接通并验收，不能用数值边界测试冒充整机资源测量。

新增的 [sandproof-guest-runtime](../sandbox-guest-runtime/src/lib.rs) 是已接入共用来宾 HTTP 组件、尚未部署到正式来宾服务的 Linux 执行端口。`CommandProcess::prepare` 只启动受信任安装路径的私有 worker：创建独占临时 Unix socket，核对内核 peer PID/UID、pidfd 与 `/proc` 创建时钟，传入有界执行上下文，再停在放行闸门。调用者须在 prepare 前预留进程容量、在 `release` 前保存公开选择器归属；持久 PID 集及准备交接见上文，内存 PID 登记与共用 HTTP 的 PID/tag 命令查询已接通；正式 daemon/config 的实现见上文，实际部署验收仍待完成。

[可保留的准备对象](../sandbox-guest-runtime/src/process/preparation.rs)在同步 `spawn` 返回前持有原 child；借用式 `finish` 握手只能尝试一次，取消或失败保留原对象供 `abort` 实际 wait。已取得 pidfd 后只信号原内核身份；取得前的 child 停止至多尝试一次，不在未知 wait 后反复按数值 PID 发信号。Drop 只请求停止，不能作为容量归还依据；低层便利方法 `CommandProcess::prepare` 被整体取消时仍只有这一 Drop 保证，需要取消后收尾的调用方使用准备对象或下面的管理入口。

`release` 第一次进入即记录“已尝试、未知”，取消、超时或诊断丢失不会恢复为可再次放行。闸门的 EOF 只记为 `NoExecErrorObserved`，不是抵抗 worker 崩溃的完整执行证明；明确 exec 错误走私有诊断，不混入用户 stderr，也不冒充用户退出码。主动中止未放行 worker 后禁止再次放行。对象丢弃会请求停止未放行 worker，但丢弃本身不是已观察回收；`abort_prepared` 才等待实际退出。已放行/未知进程不因对象丢弃主动发送 kill，生产编排仍须让进程所有者独立于 HTTP 请求存活；管道关闭或最后一个终端 master 关闭导致的 hangup 可能影响用户程序，不能承诺它必定继续存活。

原连接已认证且 READY 后，执行 owner 在最后检查原执行期限前，同步尝试 unlink 本次 gate 的 launch socket，再 rmdir 本次私有目录；低层直接 release 调用在发送放行字节前补做同一次尝试，不重复删除。已连接句柄继续传递原放行/诊断，不重新解析路径。路径删除不释放进程、请求或登记名额，不证明子进程结束，也不把 Unknown 改为成功。删除成功后解除原 TempDir 的自动删除责任，后续同名路径不再属于原对象；任一步文件系统删除失败仍保留原 TempDir guard 供最终析构继续清理，不启动脱离所有者的后台删除。该有限退休只减少进入放行后的普通路径残留，不保证握手前强杀、故障文件系统或阻塞调用的清理/响应时限。

该端口执行管道及 PTY 命令，显式 cwd/完整环境替换父进程环境；可信解析器可提供数值身份，在私有单线程 worker 内、用户 exec 前设置附加组及真实/有效/保存的 GID、UID。任何一步失败只返回私有诊断并退出，不回退服务账号。未给数值身份的模式仍仅供原当前账号组件使用，鉴权上下文解析总是给出完整身份。stdin 独立于 wait 保存，`take_input` 可移交唯一的 `CommandInput`，使大块写入与输出读取/等待/信号并行推进；移交后由该句柄检查原身份及关闭输入，原进程端口拒绝输入/关闭调用，不伪报管道已关闭。服务登记持有句柄，请求只借用，避免断线销毁句柄而隐式关闭 stdin。空输入、关闭输入和取消写入分别处理；失败/取消的写入可能已送入前缀。信号只作用于保留的 pidfd，先核对完整内部身份。输出适配调用原 `CommandStream`，一个未确认消费的块会阻止继续读取；每次读取使用两个有界 scratch 块，已交给消费方的块及其传输分配另归消费方预算，不设累计输出限额。普通路径只有真实 wait、双管道或终端 EOF 和消费确认齐备才产生 End；显式信号/执行期限取消输出等待的适配路径见下文，不伪造纯核心 EOF。主进程退出不等于后代退出。

独立的[命令协议编解码](../sandbox-guest-runtime/src/protocol.rs)已覆盖固定 SDK 的 Start/Connect、List、SendInput、CloseStdin、SendSignal、Update 请求、List/空操作的一元回复，以及 Start/Data/End/keepalive 和 Connect 流终结帧。保留 stdin 缺省为 true、显式 false、空输入、PTY 通道、PID/tag 及未选择的区别；解码不授予 PID 控制资格。Start/Connect 请求须有一个完整数据帧，identity/gzip 与可选 EOS 规则见下文；拒绝不符长度、额外数据消息、非法 flags、重复 protobuf 消息字段和数组式消息，未知方法不伪报成功。编码按固定 Connect 默认 protobuf JSON 省略零 PID/exitCode、false exited、空 status/cmd/args/envs/processes；固定 SDK 解码恢复零值及 false，不能据字段省略推断退出类型。可选 config/cwd/tag/error 的存在性保留，包括空对象/空字符串；非空 args/envs 内的空元素/键/值和 data oneof 的空 bytes 仍输出。List 编码借用调用方已选定的元数据，不复制整张表，不从 PID 推断存活或重建执行默认值，也不新增列表排序保证。输出 bytes 按原字节使用 base64，非零退出码及错误文本保留。进程 End 与 Connect 传输终结不同，EOF 不能替代它们。消息字节预算在 JSON 解码前和编码写入中检查；HTTP 层仍须在收集正文前限额，输出传输及实际分配另有预算，不设置流累计上限。

[命令 JSON 输入](../sandbox-guest-runtime/src/protocol/request_json.rs)按固定 Connect DiscardUnknown 忽略合法未知字段及未知枚举名称；未知数字枚举保留为 i32，由实际命令操作拒绝，未知字段不会重命名成可执行字段。已知字段重复即使首次为 null 仍拒绝，envs 的重复解码键与 null 值拒绝；oneof 的 null 不占分支。PID/PTY uint32 与 signal i32 使用精确十进制、小数及指数转换，不经浮点舍入；信号的数字字符串属于未知枚举名称，不能转换成数字信号。共用预扫描在忽略字段前验证全部字符串及含顶层的 10,000 层容器界；裸 e/E 按原整数词法处理，带符号无数字指数在未知字段中丢弃、已知整数中拒绝。命令使用非整数哨兵，与文件 uint32/字符串所用负整数哨兵分离，不能把无效 signal 变成合法 -1；按需副本等长，原正文预算先行。bytes 依原解析字符串是否含 -/_ 选择字母表、依去除 CR/LF 前字节长度选择 padding，再忽略 CR/LF 并接受非零未使用尾位；空格及其他畸形编码仍拒绝。输入规范化不放宽帧数/flags/原长度约束，也不授予任何执行权限；protobuf JSON 拒绝经下述已观察诊断接入共用命令 HTTP，EOS 的 encoding/json 错误沿后述独立观察入口。

命令 Start/Connect 的完整 flags=0（或已协商 gzip 的 flags=1）、长度=0 消息帧按固定 Connect 解析为默认 protobuf 请求；缺失整个消息、截断首部/载荷及多个数据消息仍拒绝。一元空 JSON 正文不沿此默认规则。首个数据消息之后可有一个[EOS 元数据帧](../sandbox-guest-runtime/src/protocol/end_stream.rs)，按原 Connect 检查终结位、压缩位须已协商 gzip、完整声明长度和 EOF；其他高 flags 不自行拒绝，结束后多余字节不忽略。首消息解码先于 EOS，两个载荷分别受原单消息预算，HTTP 总输入预算另行约束。

EOS 按固定 Go encoding/json 校验已知 error/details/metadata 的形状、null、重复键、字段折叠及 detail value 的标准 base64；有效客户端 error 只表示请求流结束，不能覆盖原命令或变成命令执行错误。该 JSON 的字符串允许原库的无效 UTF-8/未配对 surrogate 替换，规范化副本至多为已准入载荷三倍，容器深度上限为含顶层 10,000；只遍历校验，不保留元数据树。临时字符串及 base64 工作区另受原载荷约束，不宣称整个进程的内存上界。此宽容规则仅用于 EOS，不放宽 protobuf 请求 JSON；帧错误与 protobuf JSON 观察见下文，EOS JSON 错误沿后述独立观察入口。

[帧错误观察](../sandbox-guest-runtime/src/protocol/request_body.rs)在实际接收/解码步骤保留有限标量：零条/多条消息、包头截断、声明与实际载荷长度、未协商压缩、结束帧后的剩余字节和非法 flags。低层旧解码入口仍映射为原 ProtocolError；已选 HTTP identity/gzip 请求使用 decode_request_observed，将该事实连同原请求责任交给已有失败发送器。读取完整 envelope 先于压缩支持判断，非空载荷展开先于特殊帧剩余字节/flags/EOS JSON 检查；第一条 protobuf 消息先于第二条接收，第二条标准消息先解析成功才报告消息过多。第二条必然拒绝时先释放第一条已解码字段，不保留两个命令请求；正文总量和逐消息原始/展开预算不变。

Start/Connect 的帧拒绝回复保留原协商 charset/identity/gzip，HTTP 200 且只有错误 EOS：消息数量错误为 unimplemented，截断为 invalid_argument，未协商压缩、结束后数据及非法 flags 为 internal，文本/数值沿固定 Connect。原始/压缩完整帧预算、编码期限/失败和最后副本仍保持原请求名额；此类事实不能套在一元回复上。JSON/EOS JSON 诊断、真实传输 I/O、资源/期限失败仍保持其原分类，不能冒充已观察的帧错误；完整命令协议和任意错误全文尚未验收。

[命令 JSON 诊断](../sandbox-guest-runtime/src/file_protocol/diagnosis/command.rs)复用文件 protobuf 词法器，仅在真实有界消息解码失败后观察原输入。七种请求的嵌套字段、args、envs、PID/PTY 数值、signal 与 bytes 保留原校验顺序：重复已知字段先于值解析，null 仍占字段但不占 oneof，已占 oneof 的冲突可先于后续值的词法错误，envs 按解码后的键判重。已知消息递归最多四层；未知值迭代扫描并沿原 10,000 层限制。只保留失败位置和原正文内的必要片段，Debug 隐去内容；字段名、map 键集合、bytes 校验及错误副本均是额外工作区，受原消息大小约束，不宣称整机 RAM 上界。

decode_request_observed 将 JsonError 与原请求责任传到已有有限发送器；旧解码入口保留原 ProtocolError。诊断解析若未发现对应错误，继续保留未映射分类。protobuf JSON 错误为 invalid_argument：一元 identity 400，Start/Connect 沿原 charset/identity/gzip 返回 200 错误 EOS，文本保留原 process 类型、行列、字段及 Go 引号/JSON 转义；文件和命令诊断不能互换命名空间。固定 proto: 前缀采用普通空格，对照仅归一化原二进制选择的 NBSP。原始/展开/回复预算和原较早期限不变，错误与编码失败及最后 Bytes 副本保留名额，已结束解码释放鉴权；默认账户、PID 操作与进程副作用尚未开始。EOS 的 encoding/json 另行观察，运输、资源与未分类故障不套 protobuf 诊断，tag 执行政策不因此确定。

[EOS 错误观察](../sandbox-guest-runtime/src/protocol/end_stream/diagnosis.rs)只在实际 EOS 校验失败后运行。按固定 encoding/json 先扫描整个原始载荷的语法，再按有限 schema 检查 error/details/metadata；普通字段保留首个类型错误，error/detail 的自定义解码失败立即覆盖外层已有类型错误。Detail 先完成字段解码且无类型错误时才校验最后一个非 null value 的标准 base64，诊断偏移按解码字符串原始字节（含 CR/LF）计算。固定的语法上下文、错误字节、字段/类型名称及偏移构成观察，不保存用户元数据树或任意错误文本；已知递归深度固定，未知值借用 RawValue，迭代语法栈沿原 10,000 层限制。校验与观察分歧不补造错误。

EOS 语法、类型或 base64 拒绝经原选定 Start/Connect 回复为 200 / internal 错误 EOS，保留原 charset/identity/gzip 与固定 unmarshal end stream message 包装；该事实不能套到一元响应。首消息 JSON、完整 envelope、压缩支持/解压、结束后多余数据及非法 flags 保持较早顺序。合法客户端 error 仍只是结束请求流；无命令副作用，不采纳为进程结果。原消息预算、规范化副本/临时字符串工作区、原期限与请求名额贯穿解码、响应失败及最后字节副本，不刷新执行期限或重放请求；此入口仍不覆盖真实运输错误或整套协议。

[命令请求准入与 PID/tag 分派](../sandbox-guest-service/src/command_requests.rs)增加独立请求池：在 token、Basic 账户等待和正文读取前无队列占额，保存原绝对期限；逐项头部、单帧/总字节、帧数及 trailers 先限额，再收集单个已选定的 identity/gzip JSON 请求。Start/Connect 保留原五字节 envelope，不能把压缩帧当 JSON。显式 Basic 账户先于协议解码查询，缺省/畸形 Basic 的默认账户查询留给 Start；账户来源仍由可信装配提供。阻塞查询和 JSON 解码取消后，原授权与请求名额持续到实际闭包退出；账户池自己的期限只能缩短原期限，调用方提供的已评估协议期限也只能缩短原期限。Ready 保留不可替换的原请求、授权和已选账户。

[共用命令 HTTP 派发](../sandbox-guest-service/src/command_http.rs)按七个精确 process.Process 路径连接原准入、token、显式 Basic、HTTP 选择、identity/gzip 解码和原执行/回复组件。Start/Connect/List/SendInput 使用普通请求池，CloseStdin/SendSignal/Update 使用独立控制池；构造时拒绝两个句柄实际共用同一信号量。所有池无队列准入且先于鉴权/账户/正文工作；已占普通名额不消耗保留控制名额，账户池、运行时与 socket 仍是共享资源，这不保证控制延迟或整机资源上界。

CommandHttp 固定同一 Session、账户池、上下文设置、VM/服务会话、PID 注册表/持久登记器、worker 路径和显式预算；构造核对注册表的 VM/会话和持久登记器原打开对象的不可变 VM 绑定，并调用原进程/准备预算校验器；相对 worker 路径或 worker/gate 路径含 NUL 也在装配时拒绝。绑定快照不获取存储锁、不读文件，不证明当前文件完整性；原 claim 仍核对绑定和持久写入。实际路径、worker 安装及文件系统观察留在原准备/发布前置检查，构造不启动 worker 或消耗 PID。prepare 返回已观察的回复或不可修改的 Ready；外层可检查原请求施加测试限制，不能替换其身份/资源/期限，execute 消费一次原请求。Start 在该装配及全部克隆之间分配递增非零命令编号，失败不回收、耗尽不回绕；同一注册表/会话必须以一个装配作为唯一 Start 入口，不能和底层直接准备的编号混用。原始 PID 永不复用规则仍由持久 PID 集负责，内部编号不替代它。

共用入口发送现有已观察的 token/Basic/头部/gzip/帧/JSON/EOS/默认账户/PID/tag 参数、重复 tag 启动及通道模式拒绝和正常回复；未知路由、未分类操作故障和编码失败保持有类型的原失败、容量与绝对期限，不重新鉴权/查表/执行，不创造公开错误文本。请求取消或回复失败不成为进程退出/副作用未发生的回执。Start/Connect 使用下述已批准的 keepalive 头规则，tag 沿上文已批准的预约/查询规则；该组件由正式 daemon 装配，实际安装和部署验收另行执行。

[keepalive 头选择组件](../sandbox-guest-service/src/command_keepalive.rs)独立观察固定 64 位 Go 的 `Keepalive-Ping-Interval` 首字段：缺失、空值、非十进制及超出 i64 的解析失败得到 90 秒，后续字段不覆盖首值；可解析的符号/前导零整数按 Go time.Duration 乘法回绕为有符号纳秒。正结果返回 Period，零或负结果返回带实际纳秒值的 UpstreamPanic 分类，不执行 panic，也不悄悄改为默认周期。负整数可能回绕为正数，正整数溢出也可能产生亚秒周期；例如 20211507185753197 得到 512 纳秒。组件只借用已受完整头预算约束的输入，不保存原字段或建立 timer。原行为观察保留为独立 select 入口，不能直接作为服务周期；构造 ticker 的库观察不说明实际 Go Start 在这些输入下是否已产生效果。

owner 已确认采用有界正秒政策：HTTP Start/Connect 的首字段成功解析为 i64 时只接受 1–9,223,372,036 秒；零、负数及有符号纳秒乘法溢出在命令执行前拒绝，缺失或解析失败仍回退到 90 秒。符号、前导零及后续字段规则沿原选择；i64 解析溢出属于解析失败，不能与成功解析后的乘法溢出混淆。这是明确的 Go 兼容差异，不采用 panic 或回绕周期。HTTP 选择在原 token/显式 Basic、方法/类型/压缩/版本/Connect timeout 检查后、正文读取和默认账户查询前执行；一元命令不解释该头。已知拒绝发送 200 / invalid_argument 错误 EOS，消息为 `keepalive interval must be between 1 and 9223372036 seconds`，保留原 charset/identity/gzip、响应容量和绝对期限，不回显输入。

选定周期随不可替换的 Ready 传到 start_pid/execute_pid 的响应体，不重新读取请求头，不改变原执行期限或 Connect timeout。HTTP 选择后的周期覆盖 CommandBodyLimits.keepalive；该配置字段仍按组件规则校验，只有未经 HTTP 选择的直接组件调用沿用其显式值。原响应体仍在使用前检查瞬时时间可表示性；响应期限短于周期时可以从不发送保活。完整网络时序、实际 SDK 双端及部署验收仍待执行。

固定 Python SDK 2.51.0 的同步/异步普通命令和 PTY Start/Connect 均发送 `Keepalive-Ping-Interval: 50`，与各次 Connect timeout 独立；SDK 的保活事件不会进入 stdout/stderr/PTY 回调，不成为 End 或成功回执。夹在 UTF-8 codepoint 两段之间的保活事件也不改变原文本增量解码；PTY 仍按原 byte 交付。[原 SDK 回环检查](../tests/compat/test_sdk_keepalive_wire.py)验证该客户端观察，未连接 Rust 头选择组件或真实服务时钟。

[来宾 HTTP 装配](../sandbox-guest-service/src/guest_http.rs)以同一个 Session 连接原 /health、/init、CommandHttp、FileRpcHttp 与 /files。构造时逐项核对共享认证状态的对象身份，不能用相同 token/元数据的独立 Session 替代；账户、资源池、worker、VM/PID 集、MIME/时区和预算仍由可信调用方提供。只分派原路径，不预读/复制/归一化正文；各命名空间继续执行原路由、准入、鉴权、解析、效果及有限回复。装配克隆共享原命令编号序列和各资源池，原三类请求/控制容量不合并；health/init 不占命令或文件槽位，但仍受连接预算约束。

GuestHttp::serve 消费显式配置的原有界 HTTP/1 监听器和已绑定的私有 socket，不自行选地址或生产默认值。未映射失败保持原类型及其责任直到连接结束，关闭该连接并计入运输报告；Debug 不输出路径或错误内容，不补造公开状态码。退出停止接收，旧连接沿原绝对期限排空；取消运输只丢弃订阅，不证明进程/文件效果已停止，也不重执行。正式 daemon 二进制、配置入口、PID 状态制备、模板安装接线和版本绑定由上文入口及制备/安装组件提供；真实模板构建和部署仍待验收。受控回环测试不等于来宾部署、完整 SDK 双端或 KVM 验收。

[命令 token 错误响应](../sandbox-guest-service/src/command_requests/http/authorization.rs)由 Admitted::authenticate_http 保留原方法，执行同一头预算及 Session 鉴权；仅真实 Authorization(Unauthenticated) 消费为外层 API 的 401、数字 code/message JSON、UTF-8 类型、nosniff 和末尾换行。它在 Basic、方法/压缩/版本/期限解释和正文读取之前，不沿 Connect 流或 gzip 规则；未初始化及重复 token 的本地拒绝政策不变。HEAD 同样检查完整载荷限额，保留长度头后抑制正文。共享原文件 token 发送器，不复制错误文本；编码/到期失败和最后字节副本保留原请求名额、分类及期限，完成的鉴权不继续占读锁。头预算、原期限等其他错误保持未分类，不伪装为 token 拒绝；没有新增公开路由或初始化入口。

List、PID/tag Connect/SendInput/CloseStdin/SendSignal/Update 可经该组件调用原登记句柄；每个后续请求重新鉴权，缺失 PID/tag 先于输入/信号参数拒绝，未知信号不替换成终止信号。Connect 只取得原订阅，不重新执行或改原执行期限。控制成功只确认该次操作；取消输入可能已交付前缀，不重放。派发后释放授权，响应及其最后 Bytes 引用继续占原请求额度；一元正文首次轮询也检查原期限。tag 查找/重复仲裁已接通，仍有未分类的解码/操作错误；头部选择和指定头错误响应见下文，组件的 UnsupportedOperation 不定义公开状态码。调用方须把同一受信任 VM/会话的 Session 与 PidRegistry 装配在一起，并独立配置监听器、控制请求容量和输出预算；此组件不是部署入口或整机内存上界。

[Start 组件](../sandbox-guest-service/src/command_requests/start.rs)消费同一 Ready 请求：复用 Basic 预检的精确账户，默认账户在解码后查询，阻塞查询持续持有原授权/请求至实际退出；账户失败先于命令参数拒绝。原初始化快照与已选账户经共用纯组合生成 cwd、环境和数值身份，环境 USER/HOME 不选择内核身份；账户解析后只捕获一次原执行期限，HTTP/响应期限不刷新。调用方显式提供同一 VM/服务会话、未用命令编号、固定 worker/私有目录、原 PID 集/活跃表及预算，不从客户端读取这些配置。prepare 前检查首个 Start 帧按最大 PID 的编码预算并预留原始配置的 List 元数据；原票据持久 claim、装入原活跃记录后才接受放行。返回同一初始订阅，回复取消不关闭共享 stdin 或重执行；接受后的超时可能已有命令，失败不代表未执行或收尾成功。带 tag（包括空串）在准备 worker 前经过原登记表的原子预约；存活或准备中的同名 tag 返回 already_exists。只保存本次实际 AlreadyExists 观察及原有界 tag，沿原格式/期限发送 200、唯一错误 EOS，文本为 process with tag {tag} already exists，不产生 Start/End 事件、不烧掉 PID 或执行命令。该确定性拒绝是 owner 已批准的 Go 兼容差异；其余未知登记/准备错误不冒充重复。

Start 在同次登记预约中遇到条数满额或单条 List 元数据超限时，保存该次 ResourceExhausted 事实，沿已选格式返回 200 和唯一 resource_exhausted EOS，固定文本为 command registry capacity exceeded。该拒绝发生在 worker 准备、PID claim 和命令执行之前；已有记录、保留期与预算不变。原绝对期限、原始/压缩帧界及最后字节副本继续持有请求责任。只有原预约事实与同次 RegistryError::ResourceExhausted 一致才使用此映射；后续发布、准备、未知登记、超时或缺失观察不借此变成可重试容量拒绝。它是 Rust 显式有限容量的拒绝语义，不宣称固定 Go 在相同负载下也拒绝。

持久 PID 登记的单写名额另有独立容量拒绝：`register_pid` 在检查准备结果、访问 PID 状态或放行用户命令前，若未取得原单写许可，返回 `RegistrationError::Capacity`。同次 Start 保存这个事实，按已选格式返回 200 和唯一 `resource_exhausted` EOS，文本为 `command registration capacity exceeded`。原名额、期限与不排队策略不变；此前已提交的 gated worker 准备仍由原 owner 取消和回收，拒绝响应不表示 worker 已退出。已取消的登记等待者也须等真实排队/运行闭包退出才释放写入名额。存储 `Busy`、`WriteUnknown`、任务丢失或期限错误不使用此映射；不能从粗错误或事后观察推断“未执行”。这是 Rust 自有有限容量的明确拒绝，不要求固定 Go 在相同负载下拒绝，也不授权自动重放未知 Start。

[PID/tag 操作拒绝回复](../sandbox-guest-service/src/command_requests/http/operation.rs)只消费原 execute_pid 已保存的有限事实：缺失/空选择器、实际 NotFound 的 u32 PID 或原字面 tag、成功取得存活句柄后缺失输入或不支持信号。Connect 先使用原可连接记录（包括有效保留终局），控制操作只查存活记录；未知/未准备好/锁失败不伪装成 PID/tag 不存在。缺失 PID 仍先于输入/信号参数拒绝，失败不重新查表或影响原进程；超时不把先前事实升级为另一个公开错误。

原 Failure::into_operation_response 使用同一回复格式、绝对期限和请求责任：PID/tag 缺失为 not_found，一元 404；缺少选择器/输入或不支持信号为 unimplemented，一元 501；一元错误始终 identity application/json。Connect 错误为 200、原 charset/协商编码的唯一 EOS，无进程事件。文本保持固定 getProcess/handleInput/SendSignal 的类型名、无符号 PID 和枚举名称/有符号数字，按 Go JSON 转义；数值临时字符串大小固定有界。tag 缺失文本为 process with tag {tag} not found，保存原请求字节界内的 tag；空字符串有效，数字字符串也不转换成 PID。原 JSON、编码副本和传输块各计入有界工作区，编码失败/最后副本继续持有同一责任。未明确观察的 Start/工作进程、I/O 细节和缺失格式/观察仍未分类，不能由这些错误推断旧进程不存在或已清理。

管道 stdin 禁用或已关闭后的写入返回一元 identity 500 / internal、固定文本 error writing to stdin: stdin not enabled or closed，但须保存同次实际拒绝的确切事实：禁用情况由原启动交接仍持有的闭合输入标记确认，只在已启动检查通过且原独占输入锁内没有写句柄时使用；关闭情况由同一原锁内的端口缺失和同一次 write_input 的 BrokenPipe 确认。空写入同样拒绝；重复 CloseStdin 仍可成功。旧组件写入接口继续返回原粗粒度错误，HTTP 发送不重新查 PID/状态、不重放操作。保留着原写端但子进程已关闭读端的真实 EPIPE、完成/owner 丢失、忙写及超限均不能冒充该事实；它不证明进程已退出。原期限、预算、鉴权释放与最后副本容量继续适用。

同一次 SendInput 在原独占写句柄下返回正 Linux errno 时，保留原 PID、实际通道和原粗错误；HTTP 核对该事实后以 500 / internal 返回固定 Go 的两层 error writing to stdin/tty 文本，包含 of process 'PID': write |1（管道）或 /dev/ptmx（PTY）及固定 errno 描述。这两个文件名来自固定 Go os.Pipe 与锁定 PTY 包，不取来宾路径或后续查找。旧组件接口保持原错误；关闭/禁用、通道不符、取消、超时、忙写、完成竞争与没有 raw errno 的 PTY 挂断就绪错误均不冒充原生写入失败。失败可能已经写入前缀，不重放操作、不把回复当作输入回滚或进程结束证明；原期限、预算、最后字节副本及后续合法控制继续有效。

SendSignal 的原 pidfd 调用返回正 errno 时，另保留同次原生失败；HTTP 只在原粗结果仍为 Unavailable 时渲染 500 / internal。固定 Go os.Process.Signal 在格式化前将 ESRCH 转为 os: process already finished，其余正 errno 使用固定 Linux 描述，外层均为 error sending signal:。这不是后续 PID/状态查询或重新发送信号；数值身份错误、缺失登记、取消和其他无 errno 的内部故障不能借此推断进程已结束。旧 signal 接口保留粗错误分类，错误回复不证明后代停止或输出已排空。

同一原命令接受 TERM/KILL 后，在实际 pidfd 发送之前解除输出等待；执行期限到期同样解除。因此原发送失败（包括已回收主进程的 ESRCH）不撤销这项效果，未知信号、错身份、缺失登记及派发前到期则不触发。此顺序依据[固定 Go Handler](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/handler/handler.go)的 outCancel → signal 与 outCtx → cmd.Wait → tty.Close。解除等待不立即停止读取：主进程忽略 TERM 时仍继续输出，只有真实 wait 后才关闭剩余管道/终端并产生原退出状态；后代仍可存活并持有写端。此前发布的 Data 先于 End，已有读取/放行错误或订阅 Lagged 不改成成功。该路径不宣称剩余输出达到 EOF，不修改纯 CommandStream 的正常排空判据，也不保证并发竞争时与 Go 交付完全相同的字节前缀。

Update 的 PTY resize 只把原终端句柄上实际 ioctl 返回的正 errno 作为独立失败事实；HTTP 仍核对同次粗错误，再返回固定 Go 的 500 / internal 与 error resizing tty: 加 Linux errno 文本。锁定 PTY 包直接返回 syscall errno，不添加文件路径或 process PID。旧 resize 接口及参数 uint16 转换保持；无 PTY、未启动、终局、身份错误或本地挂断观察不冒充原生 ioctl 失败。终端写入挂断不代表 resize 失败，原 ioctl 成功仍返回成功；不再次调整窗口、查询 PID 或据此推断进程退出。

同一次控制操作实际返回 InvalidArgument 且原句柄不可变 PTY 能力证明通道不匹配时，另保留四项固定事实：PTY 写 stdin、管道写 PTY、PTY CloseStdin、管道 resize。前两项及 resize 返回 internal，CloseStdin 返回 unknown，均为一元 identity 500；文本沿固定 handleInput/CloseStdin/Update 与 handler 错误，仍由原有限发送器承担期限、预算和最后副本所有权。能力查询不证明命令存活，不重新取得 PID 或执行操作；输入关闭、并发写入、完成竞争、真实 I/O/PTY ioctl 失败不能仅凭 InvalidArgument 套用该分类。流式误用保持未分类，不改变旧组件 CommandError 或选择 tag 政策。

[命令 HTTP 选择](../sandbox-guest-service/src/command_requests/http.rs)消费同一 Basic 预检结果，先选择已知命令的 POST 与两个 Connect JSON 类型，复用有界 MIME 参数解析。其他原协议为未选定分类，不据此公开返回 415。一元与 Start/Connect 分别选择原 Content-Encoding/Accept-Encoding 和 Connect-Content-Encoding/Connect-Accept-Encoding 的第一值；空值/identity/gzip、逗号或 ASCII 空格分割及不解释 q 权重遵循固定协商。方法/媒体类型先于压缩，压缩错误先于版本，版本先于期限语法错误；有效期限先收紧原准入上限，失败保留已选回复格式/编码及原期限，不刷新容量或时钟。诊断只复制完整头预算后的对应首值，Debug 不暴露原值。

Selected::decode 按原选择解码 identity/gzip 请求，在 Ready 保存不可替换的原回复格式；旧 decode_identity 仍在读正文前拒绝 gzip，不将其 EncodingNotImplemented 定义为公开拒绝政策。零/负 wire 期限保留为到期并在本组件效果前拒绝；原 Go 外层上下文到期本身并不证明每个流 handler 都停止派发，有限头对照不作此承诺。失败保留请求容量，不保留已经完成的鉴权读锁。解码/操作错误全文及未分类账户故障仍未完整映射；keepalive 选定周期同原回复格式保存在 Ready，正式路由/daemon 的部署验收仍待执行。

[命令请求 gzip](../sandbox-guest-service/src/command_requests/compression.rs)与文件请求复用[有界解压器](../sandbox-guest-service/src/request_gzip.rs)：HTTP framing 完整后，在原阻塞解码责任内依次展开数据和可选 EOS，原授权、取消信号和绝对期限不替换。压缩输入总量及每个展开消息各受原 body.total_bytes 限制，解压输出块受 body.frame_bytes 限制；拼接/空成员仍校验，读压缩源和取输出块前检查取消/期限。原载荷、展开消息、解析字段及 codec 工作区可能同时驻留，不冒充单副本或整机峰值。

流式零长度标准帧跳过解压和 protobuf JSON，非空 gzip 展开为空仍是 JSON 错误；一元实际空正文也进入原 JSON 拒绝。首消息解码先于尾帧，压缩 EOS 先展开再校验额外字节与元数据；有效客户端 error 不替换执行结果。Header/Body 故障事实与独立预算分别保留，已知 gzip 回复见下文，帧错误与 protobuf JSON 回复见前述观察入口；未知压缩失败不能派发，取消或到期也不提前归还仍排队/运行的 worker 责任。固定 Go 解码对照只核对值和接受性，Linux 连接/SDK 与完整 E03 分开验收。

[命令 gzip 拒绝回复](../sandbox-guest-service/src/command_requests/http/reply.rs)由原 HTTP Failure::into_response 消费实际解压阶段与原选择格式，只接受已知 Header 截断/坏头及 Body 截断/坏后续头/校验错误。它复用文件侧 GzipRejection 的 get decompressor:/decompress: 文本，不能把展开为空、任意 DEFLATE 诊断、资源/期限或传输失败伪装成这些错误。一元回复为 400、identity application/json；Start/Connect 为 200、原 charset 和已协商 gzip 的唯一错误 EOS，code 为 invalid_argument，不产生 Start/End 或再次派发。原始及压缩帧预算、较早期限、编码失败和最后字节副本沿原有限响应责任；旧 into_header_response 委托同一发送器。其他解码错误仍须补齐，有限完整错误字节对照不是整个端点等价证明。

[正常命令 HTTP 回复](../sandbox-guest-service/src/command_requests/http/response.rs)由 Reply::into_http_response 消费原执行结果/订阅、原格式和期限；无选择的旧入口不能事后补选格式。List/控制成功使用一元 JSON、原 charset、gzip 广告及协商 Content-Encoding；Start/Connect 使用原流类型和 Connect 编码头，每个数据/终结帧分别压缩，保留 flags=0/2 到 1/3。gzip 没有小消息豁免；一元实际编码长度至多 2048 才带自动 Content-Length，流不带长度头。低层 into_body 仍只交付未格式化 identity 字节，HTTP 调用方须使用新入口。

逐帧编码按下游需求进入阻塞任务，安静流不占阻塞线程；原消息、编码后的完整帧各受显式 wire 预算，帧头计入，传输块和 codec 工作区另计。原字节、编码副本和传输块可同时驻留，不冒充单副本或整机 RAM 上界。编码任务和最后一个编码字节副本持续持有原请求及原帧的订阅/记录/输出责任；副本释放前不读取下一帧，不累计限制整条输出。取消/过期只拆除此响应，仍在运行的编码工作到实际退出才放回责任；截断、帧错误或超限不追加成功 EOS，不重执行控制操作或重新启动命令。固定 Go 有限格式对照与本地所有权检查已执行，实际 Linux 账户/登记/SDK 连接的精确 CI 证据见验收清单，后续改动独立重跑。

[Start 默认账户错误](../sandbox-guest-service/src/command_requests/http/default_account.rs)保存原 Start 查询中的有界 NotFound 或已明确无效的缺省用户名观察，消费同一 Failure 的原协商格式和期限。默认账户错误在 JSON 解码后、执行参数/首帧/登记/子进程之前；回复为 200、原 Connect 流类型、编码广告及唯一错误终结帧，使用 invalid default user 文本，不能复用显式 Basic 外层 authn 的状态、长度或压缩规则。空缺省用户名的 no user specified 表达保留为内部观察；当前 Session 的初始化空串沿既有规则忽略，不为测试放宽初始化。

错误 JSON 与头错误共用帧封装、gzip 和有限响应传输，原始及压缩后完整帧各受 wire 预算，编码/失败/最后 Bytes 副本继续持有原请求责任。未经过 HTTP 选择的低层 decode、查询资源/不可用/期限错误或缺失观察保持未分类，不重新查账号、替换格式、刷新期限或重放 Start。当前 Start 通过 Selected::decode 接收 identity/gzip；独立 gzip 编码对照不代替该入口的 Linux 连接测试。默认账户失败仍先于 tag 预约；重复 tag 和其他已观察 Start 错误沿各自发送器处理，缺失观察不作兜底分类。

[命令头错误响应](../sandbox-guest-service/src/command_requests/http/reply.rs)消费同一选择失败，映射已观察的方法、压缩、版本和期限格式错误。非 POST 在选择时保留原 HEAD 标记，回复 405、Allow: POST 和空正文；普通方法的零长度头与 HEAD 缺失自动长度头分别保留，codec/压缩/版本/期限格式不覆盖更早的方法拒绝。一元回复沿固定 501/400、identity application/json；Start/Connect 沿 200、原协商媒体类型及唯一 Connect 终结帧，gzip 终结帧使用 flags=3，identity 为 2，不伪造进程 Start/End。错误文本按固定 Go 引号及 JSON 转义直接写入有界载荷；原始载荷和压缩后完整帧各受同一上限，帧头计入 wire 预算。阻塞编码、传输及最后字节副本均保留原请求名额和较早期限，取消等待不提前释放仍在运行的编码工作；过期/超限/未分类失败保留原观察和容量，不临时扩大预算发送另一条回复。其他 codec/账户/解码/操作失败保持未分类，显式 Basic 账户有下述独立前置入口；本组件没有安装监听器或改变 tag 政策。

[显式账户错误响应](../sandbox-guest-service/src/command_requests/http/account.rs)由 Authenticated::prepare_http 保存同一请求的方法和首个类型/版本字段，再执行原 Basic 账户预检；只有受限的无效用户名或真实 NotFound 结果保存 UnknownUser，其他查询故障不伪装成账号不存在。失败之后才按原 authn ErrorWriter 解释类型与版本，不让坏 Connect 头抢先覆盖账户失败。POST 的 Connect 流类型和空/1 版本使用原规范化类型、200、identity flags=2；其余已分类请求为 401 application/json，HEAD 抑制正文但保留实际错误长度。外层不协商 gzip、不广告编码，短流错误也沿原缓冲写入保留长度头；不会套用命令 handler 的 flush/压缩规则。

该入口复用有界 MIME 解析和格式化，保留额外参数与无效 MIME 的原字符串，不把规范化等同于选定 codec；gRPC 和不能无损表示的 MIME 文本仍未分类。错误正文、规范化响应头、阻塞编码和失败各有显式界；动态类型头与正文的最后副本都持有原请求名额。源故障、容量/期限失败不发明用户名错误、不重查账号或重置期限，完成的账户查询不为错误回复继续持有鉴权锁。token 拒绝和默认账户 Start 错误沿前述各自入口；共用来宾装配可接调用方提供的有界监听器，正式 daemon/config 的实现见上文，实际部署验收仍待完成。

[异步命令响应体](../sandbox-guest-service/src/command/body.rs)将已观察启动的原订阅编码为 Start、后续 Data、实际 End 及独立 Connect 终结帧。调用方提供原请求守卫、单消息预算、正 keepalive 间隔和绝对响应期限；本组件不选择生产默认值或解析 wire keepalive 头。静默等待不占阻塞线程，不另建生产任务；只在上一帧的最后一个 Bytes 引用释放后读取下一项。编码帧保留原请求/订阅/命令记录，Data 同时保留原输出字节额度；丢弃 body 不提前归还仍由传输持有的容量。该约束要求逐帧消费，不能将整条 body 收集后才释放块；单帧 JSON、base64 临时分配及订阅队列另计，不是整机 RAM 上界。响应到期/断开只结束本订阅，不 kill、关闭共享 stdin 或重设原执行期限；滞后/未知/编码失败中断 body，不发送成功 End 或终结帧，公开 Connect 错误映射仍待路由接通。keepalive 在 Start 原帧最后所有者释放时开始周期，Data 原帧最后所有者释放时重置；保活帧自身不重置。释放时间由一次性回执携带，延迟轮询不重新起算；错过多个周期仅消费一次到期 tick，下一次仍在原周期网格，不突发补发。所有帧仍必须等待最后副本释放才读取下一项。发送完成以本组件原帧最后所有者释放为边界，HTTP 压缩/分块包装和库内部缓存到实际网络发送的时间不被当作已等价验证；固定 Go 的随机 select 竞争也不构成确定时序承诺。Linux 真实 wait 结果另保留 core_dumped；[结束编码](../sandbox-guest-service/src/command/end.rs)按固定 Go 1.26.8 Linux amd64/arm64 的状态文本编码，保留信号、非零退出及 core-dump 后缀；内核标志不证明 core 文件已保存。

独立的[文件协议编解码](../sandbox-guest-runtime/src/file_protocol.rs)覆盖 Stat/MakeDir/ListDir/Move/Remove 的一元 JSON 请求与属性/列表/空回复。缺省或 null 路径保留为空，ListDir 的零深度留给实际操作应用原默认值；Move 的两个路径分别保留。请求按固定 Connect 的 DiscardUnknown 忽略合法未知字段，包括未知字段重复；已知字段重复（即使为 null 或以 Unicode 转义拼写）仍拒绝。未知字段中的字符串也验证 UTF-8/代理项，容器以迭代扫描限制为含顶层消息的 10,000 层，不递归构造 Value 树。depth 接受 JSON 数字或数字字符串中的精确非负整数、小数及指数形式，保留负零为零；不经浮点转换，按固定 protobuf 的指数/20 位规范化及 uint32 范围检查，字符串前后空白、前导加号/零拒绝。保留固定 Go 的裸指数词法行为：分隔符前的 e/E 在 depth 中按无指数转换，e+/e- 在已知字段中拒绝、未知字段中跳过；带引号数字仍遵循原严格语法。这五种文件消息在需要时进行等长兼容转换，保持字符串、字段顺序和字节位置，额外正文副本最多为原已准入长度；正常数字借用原正文。重复字段、完整结构、Unicode 和深度检查不因转换放宽。失败可通过 decode_request_observed 取得下述受控 JSON 诊断；原 decode_request 分类入口保留。拒绝数组消息、流帧及未知方法，未开放 watcher 不伪造成功。属性遵循固定 Connect 默认 protobuf JSON：空 name/path/permissions/owner/group、零 size/mode 和 FILE_TYPE_UNSPECIFIED 省略；空 entries/metadata 省略，但非空列表中的空属性对象保留。非零 size 用 int64 十进制字符串，时间戳限制 protobuf 年份范围并保留纳秒，以 UTC 和 0/3/6/9 位小数编码；present 的 epoch 时间戳与 symlinkTarget 空值仍输出，不能按标量零值规则删除 optional 的存在性。元数据键和值按原字符串编码，空键/值保留。解码前与编码过程中限制消息字节，不先复制整份属性列表；列表驻留、真实文件属性与部分失败仍归后续 I/O 端口。编解码成功不能代表文件存在、修改已完成或输入来源已授权。

[PTY 端口](../sandbox-guest-runtime/src/pty.rs)通过原 master FD 打开对应 slave，不按可替换的 `/dev/pts` 路径重新查找。worker 的三个标准描述符均接到同一 slave，PTY 模式不使用管道的 stdin 开关；只有放行后，原单线程 worker 才建立独立 session/controlling terminal，再设置数值身份并 exec，同一主 PID 不变。stdout/stderr 合并为 `Pty` 通道，终端 line discipline 可能转换字节；需要原字节模式的用户程序自行配置 raw，服务不擅自改变默认终端模式。

初始及 resize 的行列按固定 Go 端点将 wire uint32 取低 16 位，零与缺省尺寸保留为零；这只用于终端尺寸，不适用于身份或资源预算。`write_pty` 与管道 `write_input` 互斥，错误通道明确拒绝；PTY 拒绝 CloseStdin，Ctrl+D 是普通终端输入，实际 EOF 仍由终端模式决定。独立控制句柄执行 resize，检查原完整身份和实际 ioctl 结果，不等待正在写入的输入锁；内核可向前台进程组发送 SIGWINCH，显式 kill/term 仍只使用原主进程 pidfd。Linux PTY read 的 EIO 按该端口的 EOF 处理，其他错误仍为失败；EOF 不能替代实际 wait/消费确认。写就绪若已挂断/出错立即失败，不在满缓冲的 EAGAIN 上忙转阻塞收尾。正常 EOF 加实际 wait，或上述取消输出等待加实际 wait 后，原 owner 撤销所有输入/控制副本对同一 master 的后续访问，并唤醒已等待的读写。正在执行的操作保留精确 FD 到返回，避免关闭可复用的裸 FD 数字；保留记录不继续持有可用终端。关闭与实际 ioctl/写入的竞态、内核挂断及后代状态不构成进程树停止承诺。结束记录及 TTL 沿用原登记规则。

`ProcessLimits` 的块大小、上下文字节和闸门握手期限是显式组件参数，没有生产默认值；握手期限不是命令执行期限。账户/默认上下文、真实 worker、请求鉴权、PID/tag 分派和同会话 30 秒终局保留已接入上文 CommandHttp 与正式 daemon。跨服务重启只保留永久 PID 集和会话高水位，不恢复活跃登记或终局缓存，也不接管旧进程；这是已选语义，不是待添加的恢复功能。完整资源收尾、真实正式入口重启、双端协议和模板切换仍须按验收清单实测，组件接线不能作为这些场景已通过的证据。

[sandproof-guest-service](../sandbox-guest-service/src/lib.rs) 的初始化 HTTP 路由和会话组件已与命令/文件路由共同接入上文 GuestHttp、监听器和正式 daemon；模板安装工具已有显式 Rust 路径，实际来宾替换仍待验收。`GET /health` 返回 204 及自身 `X-Sandproof-Guest-Version`，不借用 Go envd 版本，也不代表认证或模板就绪。`POST /init` 只接受原宿主实际发送的 JSON 字段 `accessToken`、`defaultUser`、`defaultWorkdir`、`envVars`；其他上游可选初始化功能明确拒绝，不静默忽略。公开网关未增加初始化入口。

[有界 HTTP/1 监听组件](../sandbox-guest-service/src/listener.rs)接受调用方已绑定的 TCP listener、路由处理函数及显式连接数、头字段数、Hyper 缓冲和期限；组件没有生产默认值，正式 daemon 从受保护配置构造它并绑定地址。连接在创建任务和解析头部前准入，超额直接关闭，无应用等待队列；已完成任务先回收，再允许新连接。每条连接的绝对期限从接受时起计算，覆盖头部、正文、处理、响应及 keep-alive，不因收到数据或后续请求刷新；头部另有较短期限。到期只关闭传输，不推断副作用已结束或自动重放。该配置经 GuestHttp 作用于命令/文件及初始化路由，不改变既有命令累计输出合同。HTTP 解析失败由固定 Hyper 处理；未映射的处理器失败关闭连接，保留其错误所有者至传输返回，不自造公开 JSON。单条连接任务异常计为失败，其他连接及后续准入继续。停机先关闭接受端并禁止现存连接的新 keep-alive 请求，当前响应沿原期限排空；外层取消会中止传输任务，已独立派发的阻塞工作仍由原组件持有责任。报告仅含准入/拒绝/完成/失败/到期计数和连接峰值，传输完成不等于文件/命令成功。内核 backlog、socket 缓冲、头对象、处理器与阻塞工作另计预算，Hyper 缓冲配置不是整机内存证明。完整部署预算、真实不可变模板和系统故障/资源矩阵仍待验收。

监听构造另在接收连接前核对解析存储的可表示性：固定 Hyper 1.11.1 每个配置头字段对应两个各四个机器字的临时记录，数量乘以合计八个机器字须不溢出且不超过 isize::MAX；原字节缓冲须处于 8192..=isize::MAX。错误沿原 InvalidLimits 返回，校验本身不分配这些数组。该关系绑定固定解析器实现，依赖升级须重新核对；可表示不代表物理内存可用，生产仍须配置适合部署的容量并实测总峰值。连接/头预算与期限仍显式提供，没有新增生产默认值。


初次初始化或新令牌必须核对本 VM 的 MMDS 哈希与身份；固定 [MMDS 客户端](../sandbox-guest-service/src/metadata.rs) 仅访问 `169.254.169.254:80`，先取得短期元数据令牌，再读取实例、模板和访问令牌 SHA-512。正文、接收缓冲、请求头数量及两次交换共用的期限有明确限制；不使用环境代理、DNS、重定向或请求提供的地址。失败、缺字段、坏哈希、身份变化均不授权；这比固定 Go envd 的无 MMDS 匿名回退更严格，属于尚未启用的 Sandproof 受保护初始化配置，真实模板启用前仍须按 E01 复核。取消/失败直接丢弃原连接，无脱离请求存活的连接驱动任务。

会话从未初始化状态开始，接受完整 token/defaults 替换才原子提交；失败不部分轮换，提交后响应丢失仍是宿主未知结果。同令牌重试沿用已绑定身份，不要求 MMDS 再次可用；服务重启须重新核验，不恢复旧授权或接管旧进程。鉴权拒绝缺失、重复、非文本、超长或过期的 `X-Access-Token`，对固定长度摘要作常量时间比较。`AuthPermit` 持有同一默认上下文快照，调用方须保留到操作准入/副作用派发完成；初始化等待这些派发结束，后续请求重新核对令牌。命令/文件处理器在同一 GuestHttp 中共享该 Session，构造时检查对象身份；正式 daemon 消费同一装配。定向组件与回环测试不代替真实 MMDS、实际重启或完整执行路径的部署验收。

默认用户初始为 root；用户/工作目录缺省、null 或空字符串保留原值。`envVars` 给出时替换用户环境，空对象清除用户项；MMDS 的 `E2B_SANDBOX_ID`、`E2B_TEMPLATE_ID` 随后加入，初始化不得覆盖。宿主原有模板/创建环境合并保持不变；初始化本身不解析账户或执行命令，也不写上游元数据文件；账户与逐命令上下文由下面的独立组件处理。令牌不加入默认环境或公开错误。为支持固定文件签名，核验后的原始令牌现在从初始化请求移动到私有会话状态，与摘要和 defaults 同次提交；它单独受 token_bytes 约束，未计入 defaults 的 state_bytes。取消/失败的候选和已替换状态释放时清零，不复制原令牌到 AuthPermit；原始正文、传输库及哈希实现的内部副本不在该清零声明内。

初始化的正文/令牌字节、保留默认值字节、环境项数、在途正文数和期限均为显式参数，没有生产默认值。正文额度由同一会话的所有路由共享，收集正文前占额；重叠状态更新不排队，超额、超时和畸形请求显式失败，取消释放原槽位。保留字节计数包括两个元数据环境项，但不等于分配器、连接、库缓冲或整机 RAM 上界；正式监听器仍须接入连接/请求头/任务及收尾预算。健康路由不占初始化正文槽位。

[账户与执行上下文](../sandbox-guest-service/src/execution.rs)从原 `AuthPermit` 解析用户名和默认值：Basic 用户名存在时选该账号，否则沿用初始化用户；按固定 Go 行为，非 Basic 或畸形 Basic 选择默认用户，显式空用户名拒绝。共用 Basic 解析器接受大小写混合的 scheme、标准 Base64 的非零尾部填充位和首个冒号；临时解码/密码缓冲释放时清零，原 HTTP HeaderMap 的副本不在该清零声明内。非 UTF-8 用户名在账户适配处拒绝；原 Go 的任意字节用户名不在支持范围。重复 Authorization 头、超长用户名/头、无效命令和预算超额明确拒绝；用户名不是数值 UID，HOME/USER 环境覆盖不改变内核身份。环境顺序为受信任 daemon PATH、账号 HOME/USER/LOGNAME → 初始化环境 → 单次 envs；不继承其余 daemon 环境。相对路径按账号 home 连接并作词法清理，`~` 只展开自身 home，已有绝对路径保留；不把词法清理当作符号链接或目录访问证明，实际 chdir/exec 仍须成功。

[命令启动包装](../sandbox-guest-runtime/src/launch_wrapper.rs)在受信任的单线程 worker 内采用固定 Go 的 /bin/sh -c 包装：先写自身 oom_score_adj=100，再 exec 可用的 ionice（best-effort/4）及 nice（从继承值调整到 0），最后以独立位置参数传递原 cmd/argv。可选工具只按捕获的 daemon PATH、原 daemon 身份和工作目录查找；请求 env PATH 只用于用户程序。采用固定 Go 的词法路径整理、有效身份可执行检查及默认相对命中拒绝规则；工具缺失则省略，实际工具或 shell 失败由原进程退出报告。未设置包装标记的低层 LaunchSpec 继续直接 exec，公开命令上下文始终携带该标记。

查找和有界包装构造在 READY 前完成；shell、工具与用户代码均等待同一原 PID 持久 claim 和放行，exec 不另建公开进程身份。原始及包装后的序列化上下文各自受同一 launch_bytes 上限约束；二次校验有一个有界编码临时副本，不将编码预算当作全部 RSS。阻塞查找仍由原准备所有者、握手期限和精确子进程收尾负责。缺失/null process 与空 cmd 采用固定 Go getter 的空命令执行语义，启动后报告 shell 的真实非零 End；List 元数据保留原 process 缺失或显式空对象。此包装不补造完整启动错误映射或正式 daemon 部署的验收。

[Start 工作目录缺失](../sandbox-guest-runtime/src/process/preparation.rs)由原阻塞准备 owner 在 daemon 身份下执行一次跟随链接的 metadata/Stat，位于本地上下文/编码预算检查之后、私有 gate、管道、PTY 及 worker 创建之前。只有 ENOENT 记录同次 MissingCwd 并以 InvalidArgument 拒绝；此时没有 child、PID claim 或用户执行。ENOTDIR、权限及其他 Stat 错误继续原准备流程，由真正 chdir/exec 决定，不冒充目录缺失或已验证可访问。worker 不重复 Stat：预检后路径消失须成为放行后的实际启动错误。成功 Stat 不授权或固定目标；raw LaunchSpec 不新增此预检。阻塞任务实际退出前继续保留原请求/记录责任，取消不能中断已进入的文件系统调用，也不提前归还容量。私有 v2 解码仍识别旧目录拒绝标记，但当前 worker 不再发送它；产物仍须按原版本/摘要核对。

HTTP 只从同一次准备失败的原观察提取目录缺失事实，保留原解析路径；组件层保留准备拒绝的 InvalidArgument，不能只凭该粗错误推断公开文本。失去 owner、未知收尾、超时或其他粗粒度错误不能凭 errno、字符串或后续路径查询推断此事实。已观察拒绝以协商的 Start EOS 返回 invalid_argument、cwd '原路径' does not exist；错误路径按原 JSON 转义，原预算/期限及最后字节副本责任保持。默认账户错误继续原 sender，其他启动失败不借本分类变成确定错误。

[原生启动错误](../sandbox-guest-service/src/command_requests/http/start/native.rs)只使用同一 worker 完整接收原放行之后，在终端/身份切换、chdir/exec 阶段观察到的正 Linux errno。私有握手升级为 HELLO=SG11、READY=SG12，旧 worker 在发送启动上下文前被拒绝；内部闸门/解码故障使用单独 SGF1，释放结果保持 Unknown，不能伪装为原生 ExecFailed 或自动重执行。该版本变化不改变公开 SDK 协议，正式制备仍需绑定服务与 worker 的相同版本/摘要。

已观察的原生失败按固定 Go 格式返回 Start EOS：管道带原 cmd/argv 的空格连接文本，PTY 另带原解析 cwd 和未经 u16 窄化的 cols/rows；后缀为 fork/exec /bin/sh 和固定 Linux errno 文本。EAGAIN、ENOMEM、ENFILE、EMFILE、ENOSPC 使用 resource_exhausted，其余正 errno 使用 invalid_argument。已登记 PID 保持烧号，原进程/登记 owner 仍等待实际失败收尾；错误回复不等于容量或清理证明。路径、命令及 errno 必须来自同次 Start，互斥事实、预算、期限和最后字节责任继续沿用原 sender。此 exec 分类不覆盖准备阶段失败；已连接的管道及选定 PTY 分类见下文，不把 worker spawn、内部超时/取消改写成确定的用户命令启动错误。

[管道准备](../sandbox-guest-runtime/src/process/preparation/pipes.rs)在 worker spawn 前依次分配 stdout、stderr 和启用时的 stdin，持有明确的父端/子端，全部异步注册成功后才移交原 worker。每条 pipe2 失败携带原通道与正 errno；异步注册、闸门目录/socket、PTY 或 worker spawn 的错误不能冒充管道失败。父端与配置中的子端均由原准备作用域持有，任一失败销毁本次部分材料；没有启动用户命令或发布 PID。准备观察只在原 Stopping/Stopped 与同一粗错误相符时可取，未知收尾、owner 丢失和外层期限不能借旧事实产生公开错误。

同次管道失败经原 Start EOS 返回 internal，文本为 error creating <stdout|stderr|stdin> pipe for command '<原 cmd/argv>': pipe2: <固定 Linux errno>。固定 Go Handler.New 对管道错误使用 CodeInternal，即使 errno 表示资源耗尽也不套用后续 StartErrorCode；不反射私有 worker/socket 路径。回复和最后字节副本仍沿原预算/期限占额，未 spawn 的记录名额可归还，原请求名额继续由回复持有。目录缺失预检早于管道创建；worker 内的 NUL 检查仍在其后。可选工具查找、包装预算及多处同时故障的完整 Go 拒绝顺序尚未对照；不能把本阶段映射称为整个 Start 等价。

[PTY 准备](../sandbox-guest-runtime/src/pty.rs)保留同一次 master 打开、解锁及初始窗口 ioctl 的正 errno，沿原准备 owner/粗错误/期限核对进入 Start EOS；必须是原 PTY 请求，仍带原 cmd/argv、解析 cwd 及未经 uint16 窄化的窗口尺寸。按固定 envd 所用 [creack/pty v1.1.24](https://github.com/creack/pty/blob/v1.1.24/pty_linux.go)，打开 master 使用 open /dev/ptmx: <errno>，解锁和初始窗口调整使用原 errno 文本；资源 errno 沿 StartErrorCode，其余为 invalid_argument。Linux master 直接 open 固定路径，避免 rustix openpt 把 ENOSPC 归一化为 EAGAIN；不另查路径或重试。仍通过原 master 的 TIOCGPTPEER 获取精确 slave，peer 打开、描述符复制/异步注册与私有 worker spawn 的错误保持未分类，不能冒充 Go 的 /dev/pts 路径打开或用户 exec。原作用域释放所有部分材料，失败不发布 PID、不执行用户命令；HTTP 回复最后副本继续占请求额度。目录缺失预检现早于 PTY 创建；完整多故障拒绝顺序及所有 PTY 初始化故障仍未验收。

Start 中的 cmd/argv、请求 cwd 和环境键/值的 NUL 由原包装 worker 在父侧工作目录 Stat 及 I/O 分配之后、READY 之前检查；词法展开或真实目录缺失仍优先。环境 NUL 优先于参数/cwd NUL，分别用 SGN1/SGN2 返回校验观察，不伪造正 errno 或已执行事实。握手保存互斥 PreparationRejection，原 owner 在停止/已停止且粗错误为 InvalidArgument 时才提供该观察；未知收尾、失去 owner、取消或期限不借旧事实改写。对应 Start EOS 使用原管道/PTY 前缀，后缀分别为 exec: environment variable contains NUL 与 fork/exec /bin/sh: invalid argument；不反射环境值。尚未 READY，因此不 claim/发布 PID，不执行用户代码，实际 wait/目录回收和最后响应字节继续保持原容量责任。raw LaunchSpec 仍在 spawn 前拒绝 NUL；初始化默认环境及空键/含等号键的既有拒绝不变，这些边界不因本观察获得完整 Go 兼容声明。

Start 的工作目录展开失败由同一授权快照、已选账户和原请求的纯组合阶段记录，先于任何 worker 准备或 PID 登记。请求 cwd 非空时覆盖默认目录，缺失/空串仍采用默认目录；不支持的 ~other 展开按固定 Go 以 invalid_argument EOS 返回 failed to expand path '' for user '原账户': cannot expand user-specific home dir。路径空串来自原展开函数的失败返回值，用户名不取环境 USER，也不重新查询账户。缺省账户错误仍优先；NUL、参数/环境校验和预算故障不借此事实改变分类。已观察 Start 失败以互斥变体保留，并核对同次组件错误后才渲染；公共旧 ContextError 接口保持不变，回复期限、容量和最后字节责任沿用原发送器。

[文件账户/路径上下文](../sandbox-guest-service/src/files.rs)从同一 `AuthPermit` 快照解析：RPC 沿用 Basic 用户规则，HTTP 文件操作仅从解码后的 `username` 查询选择账号，缺省才使用初始化用户；不把 `user` 别名或 Basic 头当作 HTTP 选择器。显式空/未知账号失败，环境 HOME/USER 不参与账号或 home 选择。Move 的两个路径共用一次账户查询，完整解析后才能交给后续派发；本组件不创建目录、重命名或打开文件。返回的 UID/GID 是创建对象的目标归属，不是文件 worker 的降权凭据，保持既有 daemon/root 文件 I/O 边界。

文件空路径先取初始化工作目录，再按账号 home 展开；已有绝对路径保留原拼写，相对路径只做原词法整理，不提前解析链接或断言权限。NUL 在路径解析阶段保留，由后续实际 I/O 产生该操作的错误，不能冒充已通过路径检查。用户名、Authorization 和输入/展开后每条路径有显式组件预算，Move 至多两条路径；不把这些参数当成正式用户上限或全内存预算。原账户池继续约束取消/超时后仍在运行的查询；共享 `/files` 路由已接入来宾 HTTP 装配，流式端口的当前边界见下文；正式 daemon/config 与安装接线已有实现，真实模板构建、安装及部署验收仍待完成。

[文件查询绑定](../sandbox-guest-runtime/src/file_query.rs)共用于 GET/POST `/files`，按固定 envd 生成的 path、username、signature、signature_expiration 顺序绑定，重复标量先于后续字段错误。缺省与显式空串分别保留，过期时间使用 Go 十进制 int64 的符号、语法及溢出顺序。遵循 URL.Query 的部分结果：包含原始分号或坏百分号转义的整对字段丢弃，其他有效字段保留；加号只解一次为空格，编码的加号保留为加号。解析结果保留原字节，文本转换显式拒绝非 UTF-8，不能有损替换；文件鉴权先消费签名字节，仅把 path/username 交给现有文本适配。

原始查询字节及全部非空 ampersand 字段分别受显式预算约束，包括未知、无效和重复字段；预算先于绑定错误。组件不读取正文、解析账户或访问文件，也不授予签名/令牌权限。对应[绑定错误响应](../sandbox-guest-service/src/file_query.rs)仅映射重复参数与实际整数错误，按原默认 ErrorHandler 返回 400、plain text、nosniff 与末尾换行；整数原字节使用共用 Go Quote，两遍计长覆盖转义后完整响应。沿用调用方提供的原守卫/绝对期限和有界块发送，完整载荷不超过 2048 字节才加 Content-Length；配置、预算和非 UTF-8 拒绝不冒充原绑定错误。下述请求准入组件在查询绑定前取得名额，已由 FileHttp 接入共享认证路由和 GuestHttp 监听器；正式 daemon 使用同一装配，SDK 测试路由的迁移不构成生产启用。

[文件鉴权](../sandbox-guest-service/src/session/file_authorization.rs)在完整头/解码值预算通过后取得当前会话快照：非空 X-Access-Token 优先，匹配时忽略签名和过期时间，错误令牌不回退签名；缺少或显式空令牌才验证签名。沿固定原冒号拼接格式，对原 path、read/write、原 username（缺省为空）、私有令牌和可选十进制到期秒做 SHA-256，再用无填充标准 base64 与 v1_ 前缀作常量时间比较；不改用展开路径、默认用户名或 URL-safe base64。签名不符先于过期；只在验签之后读取当前 Unix 秒，恰好到期仍有效。原格式的分隔符语义照旧，不宣称新的密码协议或跨元组唯一性。未初始化和重复令牌继续按原受保护配置拒绝，区别于 Go 的匿名回退/第一头规则。

返回[文件专用许可](../sandbox-guest-service/src/file_authorization.rs)，携带同一 AuthPermit/defaults 快照、固定 query、操作和原绝对期限；外部调用方不能取出通用 AuthPermit、替换查询路径/用户或把读许可用于上传；这里绑定的是 query，path 缺省的 multipart 仍按原 filename 规则选目标，正文与 metadata 不包含在原签名中。download_authorized / upload_authorized 消费该许可，文件池期限取原期限与自身期限的较早者，账户/正文/回执不会返还鉴权耗时。取消锁等待不遗留读者，许可及派发后的原持有者仍阻止令牌/defaults 轮换；已经通过签名验证的传输不因签名到期重新授时或改为重复校验。鉴权拒绝通过有界原格式 401 JSON 返回固定文本，不反射令牌、签名或路径；预算/时钟/期限/文本错误仍为独立分类。低层鉴权仍要求调用方管理请求容量；下述入口已在鉴权前取得容量，未安装生产路由，也不改变中心/宿主网关必须持有其令牌的规则。

[文件请求准入](../sandbox-guest-service/src/file_requests.rs)在已解析 HTTP 头之后、查询绑定及会话锁等待之前立即占用有限名额；池的所有克隆共用容量，不建立等待队列。完整头预算先于查询绑定，绑定仍先于鉴权；GET/HEAD 对应读许可，POST 对应写许可，其他方法显式分类拒绝。准入时建立原绝对期限，取消或超时的锁等待不遗留读者。成功时名额移动到不可克隆的文件许可，再进入原文件传输租约；取消 HTTP 等待不能提前归还仍在实际账户查询/文件工作中的名额，结果、响应正文及最后字节副本同样保留它。到期只限制等待/后续可控工作，不强制打断内核调用或回收仍被持有的字节；未知工作继续保守占额。

查询绑定/鉴权拒绝对象也保留原名额，400/401 经现有有界发送器沿用原期限交付。HEAD 保留同一 GET 状态及错误头，先检查完整转义后编码预算，再抑制所有正文帧；2048 字节以内仍按原长度设置 Content-Length。空正文的发送任务沿用原名额与期限，至 EOF、丢弃或到期收尾才归还；不能因 HEAD 跳过预算，也不依赖外层路由器移除已生成的数据帧。请求池饱和由 FileHttp 返回上述固定 429；不在已满池启动拒绝任务，由监听器的原有限连接预算交付。其余尚未分类的方法、时钟及内部预算失败仍关闭连接，遵循上述效果未知规则。这里不接收或解析套接字、不限制已经分配的 HTTP 头/URI/正文帧，也不替代账户池和文件池各自的预算。参数仍为显式组件配置，无生产默认值；正式路由和连接/头读取/任务预算已按各自组件接通，停止收尾的可用容量及整机峰值仍须独立验收。

[文件 HTTP 编排入口](../sandbox-guest-service/src/file_http.rs)已把 `/files` 的 GET/HEAD/POST 连接到同一请求准入、查询/签名/令牌、账户和上传/下载组件。入口接受可信 HTTP framing 层尚未消费的 Body，以其精确 size hint 取得已知长度；不重新解析 Content-Length，不把未知长度改为零，也不预读/整包缓冲正文。GET/HEAD 丢弃未使用的请求正文。MIME 原查询路径与 Content-Disposition 由原许可/解析路径派生，客户端不能指定回复头或 Range boundary；MIME 目录、daemon 工作目录、本地时区及各预算仍来自显式可信配置。

文件 HTTP 装配先用各原组件校验器检查可信配置：`FileHttp::new` 拒绝无效工作目录/上下文、上传头/编码/gzip/MIME/批次及上传/下载响应预算；`FileRpcHttp::new` 拒绝无效上下文和一元回复预算。二者返回 `Result`，调用方须处理构造失败后才能加入 GuestHttp；SDK 与组件夹具已迁移。校验不查询账户、触碰请求正文、访问路径或启动 worker，MIME 配置包含原 read-buffered decoder 的固定 4096 字节预读空间计算。合法的小额度及原本允许的零字节配额继续作为逐请求限制；绝对工作目录是否存在仍由请求阶段观察，不要求启动时存在。已有资源池/MIME 快照仍由各自构造器校验，本地时区由调用方提供；这不是正式 daemon 配置加载或总进程内存证明。

[未知文件账号错误](../sandbox-guest-service/src/upload_response/account.rs)把已观测的不存在账户（包括原有空串/NUL/换行/冒号快速拒绝）连接到固定 401 JSON：`error looking up user '<name>': user: unknown user <name>`。只反射原已限长用户名，不公开源错误文本；用户名预算先于诊断副本分配，账户数据库不可用、坏记录、配置、超额和超时不套用该响应。上传仍先做编码/gzip 首头检查，再查账户，后续 metadata/正文模式/文件打开不执行；下载先查账户，后续 stat/编码协商不执行。缺省用户名来自初始化，显式空串不会回退到默认值。上传保留原传输名额，下载保留原授权和名额，响应及最后字节副本沿用原绝对期限；HEAD 抑制正文但仍检查编码预算。此错误的 Go HTTP 小响应自动 Content-Length（2048 字节缓冲界限）与头/正文有可移植对照。旧粗分类上传/上下文入口仍返回 Unauthenticated；HTTP 上传和下载请求入口返回该 401。其他路径/账户故障的完整公开映射仍待补齐；未映射失败由 GuestHttp 沿原责任关闭连接，不冒充不存在账户。

[路径展开拒绝](../sandbox-guest-service/src/upload_response/path.rs)把实际词法展开遇到 `~other` 的失败连接到原 400。GET/HEAD 外层保留原查询 path（默认工作目录触发时仍为空串），内层按固定 Go 赋值顺序报告空路径及原账户用户名；raw/multipart 上传使用 `error resolving path` 包装，不添加未发生的 I/O 诊断。路径预算先于诊断分配，其他配置/预算错误不套用此响应。账户先于展开；上传的编码首头、metadata、模式及实际 MIME 部分读取顺序保持不变。查询 path 存在时继续覆盖 multipart 文件名，包括空串；无查询时逐文件展开，后续非法路径不会回滚先前完成文件，也不处理更晚的 part。原请求/传输容量及期限继续沿用有界发送器，HEAD 仍检查完整错误编码预算。低层批次新增明确 PathExpansion 分类；旧 upload_request/上下文入口保持 InvalidArgument 粗分类。只覆盖指定用户 home 语法拒绝，不代表所有路径/文件系统故障已映射。

支持的固定拒绝和真实完成结果沿用原有界响应；其他准备/账户/传输/交付失败保持分类，失败对象保留原请求名额与期限，后台任务还可能独立保留同一名额。入口没有通用 HTTP 错误兜底、生产监听器或部署默认值，调用方须实现有界的最终失败策略。固定 SDK 回环夹具只保留测试目录前置条件、计数和监听，将实际文件处理交给该入口；未映射错误使测试直接失败，不能以夹具自造 JSON 算作兼容。

流式下载在实际多范围计划需要时才于原阻塞 worker 获取 30 字节 OS 随机数，转为 Go 格式的 60 位小写十六进制 boundary；条件提前结束、完整/单范围或范围拒绝不调用随机源。熵失败显式分类，没有常量回退；系统随机源阻塞/失败仍受原工作所有权与后续期限检查约束，不宣称能打断不可返回的系统调用。底层显式 boundary 接口保留供受控对照，纯计划 finish 不自行获取熵；正式编排使用按需生成路径。固定 getrandom 版本沿用 workspace 已锁定版本，OS 熵质量仍为外部前提。

[一元文件端口](../sandbox-guest-runtime/src/filesystem/mod.rs)执行已解析绝对路径的 Stat、MakeDir、ListDir、Move、Remove。属性保留固定 Go 的 lstat 大小/归属/权限字符串与链接目标类型/权限数值；断链保留原路径目标和未知类型，epoch 零时间不生成时间戳。纯本地 UID/GID 显示查询失败退回数值，不参与授权。`user.e2b.*` xattr 跟随原路径，忽略非 UTF-8 键/值，普通读取错误按原 best-effort 行为放弃元数据；显式预算耗尽必须报 ResourceExhausted。RPC 无法表示的文件名/目标字符串报 Internal，不有损替换。

目录创建沿固定词法父路径逐级检查，新建或观察到创建竞争后设置目标归属，不修改原有目录权限。Move 先建立目的父目录，再 rename 并读取属性；失败可能已留下父目录或已完成重命名。ListDir 按固定 Go 的最多 255 次链接解析、零深度默认 1、词法深度优先顺序工作，不遍历子链接，返回路径保留请求别名；边界深度目录的读取失败仍可使调用失败。Remove 使用父目录句柄和不跟随最终链接的逐层打开/删除，删除链接本身；不把并发路径替换下的局部效果称作目录约束、快照或事务。缺失删除成功，其他失败/预算耗尽可留下部分删除；不得重放以消除丢失回复的不确定性。

[一元 HTTP 编排](../sandbox-guest-service/src/file_rpc_http.rs)将五种固定路径接到同一准入、令牌快照、Basic 前置查询、解码、真实文件操作和有界回复。handle 执行整条组件链；prepare 返回已确定的拒绝响应或不可替换字段/授权/设置的 Ready，供受信任调用方在副作用前追加限制，Ready::execute 消费后只执行一次。路由之外不派发操作；未知选择、未映射请求/I/O 错误和回复准备失败保留原容量与较早期限，未准入失败没有伪造的请求所有权。克隆入口共享原池，Ready 的固定大小封装分配也归同一请求容量。该模块没有监听器、默认预算或通用 HTTP 错误兜底。

[一元访问令牌拒绝](../sandbox-guest-service/src/file_rpc_response/token.rs)把上述准入后实际 Session::authorize_headers 的 Unauthenticated 结果连接到固定外层 API JSON：HTTP 401、数字 code: 401 和 unauthorized access, please provide a valid access token or method signing if supported，末尾换行，Content-Type 为 application/json; charset=utf-8，X-Content-Type-Options 为 nosniff；没有 Connect 的 gzip 声明。该分支先于显式 Basic、文件准入、协议头和正文，不把外层错误改成 Connect 字符串 code。HEAD 仍校验完整载荷预算并保留其 Content-Length，然后抑制正文；原请求名额与期限保留到实际响应/字节副本释放，编码失败也保留。不存在账户/文件工作时不预占文件槽位。沿用既有严格令牌策略：缺失、空、非文本/非法字节、超 token_bytes、错误、重复或初始化前请求继续拒绝；不新增签名例外，不改哈希/受保护初始化和授权快照。这里使用已有粗分类的统一公开消息，未伪造原 Go handover 初始化状态；原 Go 首字段/未初始化放行分支与本实现的重复头/初始化前拒绝差异仍须保留，不能据已初始化的 HTTP 对照宣称全鉴权等价。完整头预算、等待过期、不可用等错误没有此 401 映射。

该编排选择 POST、identity/gzip 请求，以及已限长 UTF-8 Content-Type 的两种原 JSON codec：application/json 和带 charset=utf-8 的形式。复用原 Go MIME 参数规则（含引用、重复参数及 RFC 2231），成功回复保留规范化 charset；已映射 JSON 错误仍是原 application/json、identity 正文。类型及编码只取第一字段，但全部字段先受完整头预算约束。成功响应已接通固定 Connect 的 gzip 协商：Accept-Encoding 第一值仅按逗号或 ASCII 空格分隔、精确匹配 gzip，不处理 q 权重、大小写、TAB 或 Unicode 空白；后续重复字段不参与。固定 handler 未设置压缩大小阈值，空成功对象也压缩。Content-Encoding 第一值只接受缺省/空值、identity 或精确 gzip；gzip 请求的成功响应直接沿用 gzip，即使 Accept-Encoding 为空、identity、br 或 gzip;q=0。其他请求编码在下述 decode 阶段返回固定 501 / unimplemented，不将未知编码当 identity 正文执行。媒体类型可先分类，协议拒绝在显式 Basic 前置查询之后才交回；其他媒体类型、原始非 UTF-8 类型字段及完整失败映射仍待接通。

[HTTP 方法拒绝](../sandbox-guest-service/src/file_rpc_response/method.rs)只在这五条已选路由的显式 Basic 前置工作完成后，对精确 POST 以外的方法返回空 405 和 Allow: POST；方法区分大小写，不将小写 post 当 POST。该分支先于媒体类型、压缩、版本、Connect 超时及正文读取，不查询缺省账户、不派发文件；有效显式账户先查一次，已知显式账户拒绝保持优先。空回复不带 Content-Type/Accept-Encoding/Content-Encoding，普通方法带 Content-Length: 0，HEAD 依固定 Go HTTP 的空写入规则省略该字段。复用原请求/文件名额及较早期限，空正文仍通过同一有界发送器保留到 EOF、丢弃或到期；前置工作结束后的授权锁不因回复保留而延长。响应配置或过期失败继续占原容量，不重新准入；未选择的路由、POST 媒体类型及其他协议失败不套用 405。正式监听器的 HTTP 头生成/HEAD 抑制仍须独立组合验收。

[一元请求准入](../sandbox-guest-service/src/file_rpc_requests.rs)在完整 HTTP 头已解析后立即占用共享有限名额，无等待队列。完整头预算先于受保护令牌快照；鉴权锁等待沿用准入时的绝对期限，取消不遗留读者。authenticate 与 decode 分成两个阶段，供外层协议及账户中间件衔接。固定 envd 的显式 Basic 账户查询在 Connect 解码之前，缺省账户在方法执行时查询；Linux [Basic 前置查询](../sandbox-guest-service/src/file_io/rpc/preflight.rs)已连接这两个阶段：prepare_rpc 在正文前预留文件槽位，显式用户先查账户，缺省/畸形 Basic 留到方法执行；PreparedRpc→ReadyRpc 保留同一个账户、设置、授权、原请求/文件槽位与较早期限，后续不刷新显式账户或再次准入。账户查询取消/超时、正文与解码失败沿用原责任，实际查询结束前仍持有授权。账户来源仍提前解析并验证 UID/GID/groups/home，不能据此声称与 Go user.Lookup 的所有失败顺序等价。已知缺失账户的固定 RPC 拒绝和上述 JSON、identity/gzip 请求及 gzip 成功响应选择已连接；完整协议选择仍待接通，固定 SDK 包含默认及显式账户。

decode 接受可信 framing 层尚未读取、已选择 POST/JSON 的 Body，先核对第一 Content-Encoding，只允许缺省/空、identity 或 gzip；使用精确 size hint 而不重读 Content-Length。实际长度、总量、帧数/帧长、trailer 数量/字节及合法结束全部校验；合法 JSON 或完整 gzip 尾部之后没有 HTTP EOF 仍是未完成。收集缓冲扩容不越过正文预算，原头、一个源帧、收集正文和解码字段可能重叠驻留，须分别计入请求峰值。只有完整输入才进入阻塞解码队列；未启动/已到期任务不解码，取消等待后仍在队列或执行的 worker 持有原授权与名额直至真实退出。成功的 Decoded 经 into_rpc 消费转入原文件编排，不改换已解码字段、授权或准入；失败对象保留名额，已结束的鉴权/读取不继续占读锁。

[一元请求 gzip](../sandbox-guest-service/src/file_rpc_requests/compression.rs)在完整原始正文收集后、同一阻塞 worker 中解压再解析 JSON。压缩字节与展开字节分别受原 body.total_bytes 限制；解压输出块不超过 body.frame_bytes，header/member 上界从已限长输入推导，不额外收紧合法成员。拼接成员及空成员均校验，实际零字节正文按固定 Connect 跳过 gzip 初始化后进入原 JSON 解码。收集载荷、展开结果、一个输出块和固定 codec 工作区可能同时驻留；展开完成后替换并释放压缩载荷，再生成请求字段。原授权/容量/期限贯穿该过程；取消信号关闭后，排队 worker 实际退出前不归还责任，读取压缩源及输出块前均检查取消/期限，避免空成员或长头绕过检查。新增 Error::Compression 保留 Header/Body 阶段及受控 gzip 分类；输入/展开预算保持 BodyLimit，HTTP 帧/长度错误保持原分类，不伪造固定 Go 的公开诊断。未知/坏压缩流不能返回已解码请求或执行文件操作。[已知 gzip 拒绝](../sandbox-guest-service/src/file_rpc_response/rejection/compression.rs)仅将实际 Header 阶段的截断/无效头和 Body 阶段的截断/校验/后续无效头映射为固定 400 / invalid_argument：分别保留 get decompressor: 或 decompress: 包装，错误正文始终为 identity、application/json。GzipRejection 只能从这些受控观察构造；零字节正文不伪造首头 EOF。未知 DEFLATE 细节、HTTP/预算/期限错误仍保留原分类。拒绝响应、编码失败和最后字节副本继承原请求/文件槽位及较早期限；已结束解码不继续持有授权，失败不派发或重放文件操作。

[文件 JSON 诊断](../sandbox-guest-runtime/src/file_protocol/diagnosis.rs)只在有界请求解码失败后按固定 protobuf 的 token/字段顺序观察原始正文，保留空载荷、EOF、语法/Unicode/转义、重复已知字段、字段类型/数值及深度错误。行列以原始字节位置与 Unicode 码点计算，不使用兼容转换后的字面值；已知字段重复先于其值解析，未知值也验证完整结构。诊断只保留原输入范围内的必要片段，Debug 隐去原值；迭代栈和临时字段名另计工作区，不构造 Value 树。如果诊断解析没有找到对应失败，继续返回未映射分类，不补造错误。[JSON 拒绝编码](../sandbox-guest-service/src/file_rpc_response/rejection/json.rs)沿同一较早期限和原请求/文件名额生成 identity 400 / invalid_argument，保留方法类型、行列、原词法与 Go 引号/JSON 转义。固定 protobuf 的 proto: 前缀会按 Go 二进制摘要选择普通空格或 NBSP；Rust 输出普通空格，对照只在这个固定前缀归一化构建差异，不改动用户内容。输入/HTTP/解压预算及传输错误不套此诊断；完整 framing 和解压先于 JSON，显式 Basic 仍优先，缺省账户与文件副作用尚未开始。诊断失败、回复超限、原期限到达或最后 Bytes 副本均保留原责任；不刷新期限或重放操作。

Connect-Timeout-Ms 在 decode 阶段按固定 v1.18.1 的第一字段规则读取，并与原准入期限取较早者，不返还鉴权耗时。缺省/空值不增加远端期限；最多十字节（含可选正负号），只接受十进制数字，0 或负数已到期。它不同于 SDK 参数零（SDK 省略该头），也不同于命令执行期限；重复头的后续值忽略，但仍计入完整头预算。已选定 POST 一元 JSON、identity/gzip 后，Connect-Protocol-Version 同样只取第一值，缺省/空值允许，其余必须精确为 `1`。有效超时先收紧期限；未知 Content-Encoding 优先于版本错误，版本错误优先于超时格式错误，均在读取正文之前拒绝，显式 Basic 查询仍先于它们，缺省账户尚未查询。

[未知请求压缩拒绝](../sandbox-guest-service/src/file_rpc_requests/selection.rs)仅保存完整头预算检查后的第一字段，按固定 Connect 返回 501 / unimplemented 和 unknown compression %q: supported encodings are gzip。字段不修剪、不改大小写、不解析参数或合并重复值；Go 引号及 JSON 转义保留原字节，Debug 不泄露字段。单个诊断副本受原完整头字节预算约束，编码后载荷另受 wire_bytes 约束；编码失败、原期限到达及最后字节副本仍保留原双槽位，不派发文件。原 SelectionError::RequestCompression 移为 decode 的 Error::UnsupportedCompression，调用方须迁移穷尽匹配；媒体类型选择仍不生成公开错误。

版本和超时长度/语法拒绝通过 Failure::into_response 返回固定 400、`invalid_argument` JSON 和原 Connect 响应头。诊断只取已计入完整头预算的对应字段，Debug 不输出原值；Go `%q` 与 JSON 转义直接组合到有界输出，不先分配无限长错误字符串。响应/失败/字节副本保留原槽位与期限，过期失败不获得新期限。实际到期、帧/正文预算、传输及未取得对应 JSON 观察的解码失败仍只分类，不套用上述头错误。调用方仍负责方法、媒体类型及压缩选择；本组件不代表完整 Connect/gRPC 协议协商，套接字/请求头读取由下述有界监听器承担，共用文件路由已连接本组件；正式 daemon/config 的实现见上文；完整失败策略及部署验收仍待完成。

[一元请求编排](../sandbox-guest-service/src/file_io/rpc.rs)接收已鉴权、已解码并限长的请求与调用方原名额/绝对期限，在账户查询之前预留一次文件池槽位。账户查询、路径解析和实际 I/O 共用较早的请求/池期限；Move 两个路径来自同次账户快照。取消/超时后尚未返回的账户查询继续持有原授权、请求名额和文件池槽位；阻塞文件任务实际开始前再查期限，已排队但过期的任务不开始副作用。已派发系统调用仍须实际返回，结果及分类错误保留原请求责任到调用方丢弃，实际 I/O 结束后不继续阻止初始化。低层入口不解析套接字、正文或 HTTP 头期限；错误对象可显式消费为已映射的 RPC 响应；SDK 测试路由通过上述 FileRpcHttp 的 prepare/execute 使用同一链路，保留临时路径限制；原 execute_rpc 保留给已解码的低层组件调用，共用来宾装配已有有界监听器入口；正式 daemon/config 的实现见上文；完整错误映射及部署验收仍待完成。

[一元账户拒绝](../sandbox-guest-service/src/file_rpc_response/rejection.rs)只接收同一次查询观察到的缺失账户：显式 Basic 返回 `invalid username: '<name>'`，方法内默认账户返回 `invalid default user: '<name>'`，均为 401 和 `unauthenticated` JSON，无末尾换行。前者沿原 authn ErrorWriter，不宣告 Accept-Encoding；后者沿原 Connect handler，保留 gzip 请求解码声明。用户名仍受原输入预算约束，完整 Go JSON 转义另受 wire_bytes 约束；原始账户来源错误、密码和令牌不进入回执。无效文本、重复头、预算、不可用来源及其他 I/O 分类不伪造该 401。RpcFailure::into_response 消费观察与原容量/期限，正文副本及编码失败继续持有请求/文件槽位，已结束的账户查询不继续持有授权；已过期的失败不获得新期限。该映射限于调用方已选择的一元 JSON，不代表 gRPC、流协议或其他中间件失败相容；旧 execute_rpc 粗分类入口不补造诊断。

[一元路径展开拒绝](../sandbox-guest-service/src/file_rpc_response/rejection.rs)保留同次账户解析后的 PathExpansion 观察，沿固定五种文件方法返回 400 / invalid_argument：failed to expand path '' for user '<name>': cannot expand user-specific home dir。原 ExpandAndResolve 将 expand 的空结果放入错误，响应不回填请求路径或默认工作目录；与上传/下载不同，不添加端点外层包装。显式 Basic 复用前置账户，默认账户先于展开，Move 两个路径都解析成功才派发，任一展开失败不创建父目录或移动文件。内部 RpcContextError 保留账户/路径/预算来源，公开粗分类 API 不变，预算或配置错误不伪造展开诊断。编码、响应字节副本及编码失败仍保留原请求/文件槽位与较早期限；操作结束后保留错误不钉住会话授权。

[一元文件失败观察](../sandbox-guest-runtime/src/filesystem/failure.rs)在 Stat、MakeDir、Move、ListDir 和 Remove 的原操作点保留阶段、Linux errno 及实际路径；Move 同时保留源/目的路径，父目录失败保留实际失败的子路径。Move 先复现 Go os.Rename 的目录检查：目标 lstat 为目录时先查源，源错误优先；源/目标字符串完全相同或不同 inode 返回原 EEXIST，不能直接 rename 覆盖空目录。不同字符串但同 inode 的别名继续原系统调用。每个路径仍受 path_bytes 限制，失败最多保留两个路径，归原请求/文件容量；不得通过重查文件或重放操作生成错误。FileFailure 同时保留既有 FileError，未知阶段、预算及账户显示失败不补造系统错误。MakeDir 已有目录/文件分别沿固定 already_exists/invalid_argument，entry lstat 或 rename 的 ENOENT 沿 not_found，其余已映射阶段沿 internal；权限、磁盘满等阶段只在实际观察到对应 errno 时渲染。

ListDir 的失败区分 EvalSymlinks 的 lstat/readlink、非目录中间项/循环诊断，解析后的目录 stat/类型，以及 WalkDir 的根 lstat、open/readdirent/fstatat 和条目 lstat。解析阶段保留 Go 未清理的中间路径与最终清理顺序；255 次链接上界不变，预算继续限制中间路径、链接目标和待处理字节。固定 followSymlink 先判不存在，再在完整错误文本中搜索 too many links，包含路径本身；循环诊断按 Go %q 引用原请求路径。遍历错误额外保留已解析根路径并沿 internal，条目内部 Connect 错误的 code 前缀也保留。第二路径使用有类型的 FaultContext（rename 目的路径或遍历根）；角色不匹配拒绝编码，总保留仍最多两个 path_bytes 路径。

目录检查之后按原 WalkDir 再 lstat 根；已替换成链接或非目录时不遍历，lstat 失败明确返回。读取未知类型条目的 fstatat 若观察到消失则跳过；遍历其他失败丢弃已收集结果，不返回部分成功。符号链接和目录替换仍遵循固定原操作顺序，不宣称目录快照或宿主路径隔离。

Remove 保留原 RemoveAll 的字面末尾点拒绝、父路径 open、unlinkat、openfdat 及 readdirnames/readdirent 观察；普通文件父路径允许先打开，再由 unlinkat 报 ENOTDIR。错误外层路径按原 parent + / + child 拼接，保留中间重复斜杠并仅按原 splitPath 处理首尾斜杠；嵌套 readdirent 名称单独使用 RemoveReadName 上下文，不随外层加前缀。继续尝试兄弟项并保留首次递归错误；最终 rmdir 成功或不存在覆盖旧错误，读取目录返回不存在则不再 rmdir，其他读取错误覆盖该层旧错误。活动删除帧各保留至多一个双路径错误，路径载荷受 2 × visited × path_bytes 限制；拼接前检查长度，另有至多一个 path_bytes 的临时新缓冲，所需诊断超限沿 ResourceExhausted，不截断或重放已发生删除。返回失败仍最多两个路径并占原容量。现有批次重新读取固定 inode 的行为保留，不改为重新打开可变路径；这是与 Go 路径重开在竞争下的差异，不声称已完成全竞争等价。底层 Dir 适配失败没有已核对的 Go 阶段时保留粗分类。

[一元文件错误响应](../sandbox-guest-service/src/file_rpc_response/io.rs)按固定 envd 的阶段文本及 Go Linux errno 拼接 Connect JSON，复用有界 Go JSON 转义和需求驱动发送；不输出任意库错误。RpcFailure 可消费实际观察生成响应，FileRpcHttp 自动接通已映射错误，成功/失败均沿原较早期限及请求/文件槽位；错误编码失败不抹去 Move 已创建的父目录，最后响应字节副本仍占额。缺 errno/rename 目的路径保留 UnclassifiedFault。Remove 的底层适配器失败、属性编码与其余协议失败映射仍未完成，正式监听器尚未安装。

[一元成功响应](../sandbox-guest-service/src/file_rpc_response.rs)通过 FileReply::into_response 沿用实际较早期限及原请求/文件槽位，将已有有界属性序列化为 identity JSON。显式 wire_bytes 与 chunk_bytes 都是正数，编码分配增长不越过线长预算；属性对象、完整编码载荷与单个发送块可能同时保留，配置须容纳其总和，套接字缓冲另计。需求驱动正文保持背压，所有 Bytes 副本释放前不生成下一块；取消、到期或正文丢弃不提前归还仍被字节副本持有的容量，到期也不伪造正常 EOF。编码失败对象保留原结果责任和期限，不能据此回滚或重放已经完成的 I/O。直接 into_response 仍选 identity；共享 HTTP 入口另调用同一 sender 的 gzip 成功路径。压缩前 JSON 与压缩后载荷各自不得超过 wire_bytes，压缩准备峰值另增加最多 wire_bytes 的压缩结果、一个编码输出块和固定 codec 工作区；记录预算、源 JSON 与传输库缓冲分别计入。压缩在原 OwnedBody worker 中逐块检查取消/原期限，编码或压缩超限保留原结果与槽位，不重试已完成的文件操作。响应头保留原 gzip 请求解码声明；gzip 成功添加 Content-Encoding，Content-Length 按最终压缩载荷是否不超过 2048 字节生成，identity 沿原小响应规则。错误发送器始终使用 identity。DEFLATE 字节不承诺与 Go 压缩库相同；请求压缩已连接上述解码器，其余错误映射仍待接通，现有网关仍强制 identity。共享纯 JSON 编解码模块不再限于 Linux 编译，但操作系统端口仍只在 Linux 启用。

[文件工作池](../sandbox-guest-service/src/file_io.rs)在提交阻塞工作前占额；调用者交入同一原授权与上下文，原许可持有至实际 I/O 结束，包括请求取消、等待超时和失败。已返回的属性/列表继续占据原槽位，直到结果丢弃。等待期限不打断系统调用，不回滚已执行操作；文件仍使用 daemon 凭据，UID/GID 只控制创建目录的归属。路径、遍历工作数、结果条数/字符串、xattr 和账户源有独立组件上限，超额不返回截断成功。遍历暂存路径受 `visited × path_bytes` 约束，目录 FD 数受遍历数约束；库/内核分配、全线程池、序列化副本、网络在途字节及请求入口另有义务。参数无生产默认值，E01 正式预算、完整服务停止/重启、磁盘满和流式部分传输仍待验收。

[流式文件端口](../sandbox-guest-runtime/src/filesystem/transfer.rs)已实现单文件正文的阻塞读写组件，已有 Linux 组件及固定 SDK 测试路由检查。上传先校验已知长度和元数据，再沿固定 envd 的父目录、已有文件 chown、truncate 和必要 fchown 顺序打开；跟随来宾链接，使用 daemon 凭据。按实际短写量推进原 `Transfer`；中断、超额、提前 EOF 或写入错误可留下已创建目录、归属变化和文件前缀，不重试、不回滚，不产生完整成功。完整输入后才通过原 FD 替换 `user.e2b.*`：清除未指定键，保留其他命名空间，元数据键/值遵守固定 printable ASCII 与 4096 字节合同；不支持 xattr 时沿用原忽略行为。回执元数据仍经原路径读取，路径并发替换不构成快照或 inode 身份保证；完成不表示 fsync 耐久提交。

[上传详细 I/O 错误](../sandbox-guest-runtime/src/filesystem/transfer/upload.rs)保留原 open/write/finish 算法，新增 detailed 入口返回预算/输入拒绝或[结构化故障](../sandbox-guest-runtime/src/file_upload/fault.rs)。故障记录实际阶段、失败操作的路径、可选 Linux errno 和 xattr 原始名字节；父目录错误保留父路径，未知错误不编造 errno 或保存任意诊断字符串。路径拷贝受 path_bytes 约束，属性名受原 xattr 暂存或 metadata 键长约束；库分配仍另计。runtime 原入口仍可显式降回粗分类；service worker 已改用 detailed 入口，经 FileStreamError::UploadFault 传递原观察，见下述错误回执。

固定 processFile 的状态区分阶段：目标是目录为 400，open/write 的 ENOSPC 为 507，metadata 的 ENOSPC/EDQUOT 为 507，其余记录的 I/O 故障为 500；父目录创建 ENOSPC 和文件 open/write 的 EDQUOT 不升为 507。预算拒绝独立于这些内核错误。metadata 仍忽略不支持 xattr 和删除时已不存在的属性；短写后失败保留前缀并拒绝重放，零写单独记录。固定 Go 原函数受控故障状态对照已有本地运行；真实 Linux 路径/FD 故障检查的精确版本、入口及结果见[验收清单](testing-plan.md)，不代表磁盘满或完整 HTTP 端点验收。

identity 下载持有原 FD 与打开后 seek 得到的初始长度，按块读取；后续增长不附加，提前 EOF 报不完整，文件并发修改不保证内容快照。[流式工作池](../sandbox-guest-service/src/file_transfer.rs)准入后才提交阻塞工作，授权保留至实际工作结束；等待超时或调用取消不提前归还原工作槽位。每个传输最多拥有一个正文块，上传需确认实际写入并释放该块后才接收下一块，下载需已交付块实际丢弃后才继续读。句柄、在途块和成功结果仍保留原槽位；取消中的读写使原句柄不可复用，工作者消失不能冒充正常 EOF。绝对期限覆盖打开、正文与收尾，过期的已就绪回复也不能返回成功；期限不强制中断内核阻塞调用，授权及容量可继续占用到它实际返回。

[顺序批量上传组件](../sandbox-guest-service/src/file_transfer/batch.rs)为整个请求保留同一授权、一次账户/defaults 快照、一个池槽位及原绝对期限；每个文件共享原预留，不因文件数量耗尽工作槽位或重置期限。完整文件名保留路径，存在的查询 `path`（包括空串）覆盖各文件名；按既有词法规则解析后，以结果路径原字符串判重，不声称识别硬链接/符号链接指向同一 inode。重复目标在再次打开前拒绝，先前成功文件保留。正在处理的文件独占借用批次，取消、丢弃、写入或结果预算失败后整批不可继续/成功；完整输入才允许相应 part/request finish，合法空批次返回空结果。调用方仍负责从原 HTTP 正文验证这些结束事实。

批次另有文件数、文件正文总量和累计结果路径/元数据字节预算；结果保留至批次回执释放，单个待追加结果仍受原单文件预算约束。未知字段、MIME 头、边界与传输帧不计入文件正文预算，必须由后续解码入口另行约束。该组件及账号快照重构已有 Linux 批量回归，仍只接收已解码文件名/正文。该池及批次的并发、块大小、总量及文件预算均须显式配置，没有生产默认值。调用者输入、序列化副本及内核/库分配另行计费，不能用组件的一块内存约束替代 E01 全服务预算。下述 FileHttp 已将原始字节/multipart、identity/gzip 上传下载及 range/conditional 选择接入 GuestHttp 和正式 daemon。各组合的精确 Linux/SDK 证据只在验收清单维护，旧版本证据不能代替当前候选；完整头部/错误映射、磁盘满与故障文件系统、服务重启和模板切换仍须补齐或独立验收。

[增量 multipart 解码器](../sandbox-guest-runtime/src/multipart/mod.rs)已有可移植组件实现和固定 Go 1.26.8 MIME reader 对照，现由下述上传连接交付给上述批次。按消费事件后再输入的顺序处理，不累计完整文件；边界跨块、近似边界正文、CRLF/LF、前导/尾随内容、折叠和重复头遵循固定 Go 行为。文件名保留完整路径，缺少参数与显式空串分开；支持 RFC 2231 编码/续段和 quoted-printable。无法表示为 UTF-8 的参数明确拒绝，不有损替换。quoted-printable 错误可同时交出已解码前缀；上游失败通过 abort 交付剩余可解码前缀，不能调用成功 finish。

解码预算显式覆盖输入块、边界、每个 part 的全部原始 MIME 头/字段数、前导/分隔符行、全部 part 数以及整个输入字节（含未知字段、framing 和尾随内容），没有生产默认值。解析缓冲容量由配置预先确定且不增长，数据事件至多一个输入块；quoted-printable 另留固定 4096 字节物理行和至多输入块加一行的解码结果。调用者必须及时释放事件/头部/结果副本，HTTP 帧、请求准入和实际写入仍由后续组合另行占额。显式 PartEnd 仅说明原文件正文已结束，之后的边界行仍可能无效；只有显式 End 才允许 multipart 请求完成，实际 HTTP EOF/传输错误还须分别处理。为维持完整输入合同，MIME 头中截断一律失败；这是比 Go 某些 io.EOF 成功路径更严格的已记录差异。组件预算、UTF-8 拒绝和该差异不等于固定 Go 全协议兼容。

[multipart 上传连接](../sandbox-guest-service/src/file_transfer/batch/multipart.rs)消费一个新批次和 identity 编码的 HTTP Body，保持原授权、账号快照、容量与绝对期限。接受固定 Go MultipartReader 所用的 multipart/form-data 或 multipart/mixed；仅 name=file 的字段打开文件，查询 path 存在时覆盖文件名，缺少文件名在无查询覆盖时拒绝。未知字段通过下述 Discard 消费原始或 QP reader，不打开文件；仍消耗 MIME part、头、总量和期限预算。文件字段的 quoted-printable 前缀按实际文件块大小顺序写入，错误不清除先前效果。

HTTP 数据帧先检查单帧/整请求字节及帧数（包括空帧），再切入固定解码块；声明 Content-Length 超额在当前文件打开前拒绝，观测长度不符也不能成功。尾随内容仍计入总量，HTTP trailers 另有字段/字节预算，重复 trailers 或其后的数据拒绝。必须同时取得 MIME End、实际 HTTP EOF 和声明长度一致才允许批次回执；仅看到结束标记仍持有原批次，随后断流、超额或原期限到达使整批失败。取消持有中的 future 不使已经派发的 I/O 提前归还授权/容量。该连接不新增监听器、不解析原请求认证/metadata 头、不处理 gzip，也不把已接受帧的长度上限当作 HTTP 库之前分配的内存证明；传输库、响应序列化/发送仍另行计费。实现和真实文件/SDK 组合入口已有原提交 Linux 组件证据，后续候选仍须重跑，完整基础和系统验收分别报告。

[gzip 编解码组件](../sandbox-guest-runtime/src/gzip/mod.rs)提供阻塞 `BufRead` 到有界正文块的独立连接，现由下述上传及下载适配连接 HTTP/文件。解码构造先检查首个头部，调用者须在成功之后才打开或截断目标；逐段核对 DEFLATE 结束、CRC32 与模 2³² 长度，再检查下一段或真实源 EOF。空输入不能初始化，首头完全未读到字节的实际 EOF 记为 EmptyHeader，部分头的 EOF 仍为 Truncated，首读探测保留原 read_exact 的 Interrupted 重试；尾随非 gzip、截断、校验失败和源错误均不能成功；错误前已交出字节不回滚，错误后不可复用。头部只以固定栈缓冲检查并丢弃，不按额外字段长度分配；名称/注释的 512 字节含 NUL 上限、保留 flag 行为和多段语义遵循固定 Go reader。显式预算另限单次输入/输出块、全部编码/展开字节、每段头部字节及段数，无生产默认值；精确总量上限仍核对真实 EOF，最多一个私有探测字节不向调用者交付。

编码单段 gzip，固定压缩级别、零时间戳及无名称/注释，按源真实 EOF 结束；源错误和预算超限不产生完成回执。不同 DEFLATE 实现的压缩字节不要求等同，解码结果须一致。只由 `Ok(None)` 表示完整成功，drop 仅为取消。调用者持有的源缓冲/未释放结果、固定压缩库工作区及 HTTP 分配须另计入服务预算；授权/容量仍须保留至实际阻塞工作结束，源读取须检查原绝对期限。固定 `flate2`/`zlib-rs`/`crc32fast` 的版本及摘要在 Cargo 锁内，库实现不在已证明范围；HTTP 内容编码选择已由下述 FileHttp 连接，完整内容编码故障矩阵及生产启用仍待验收。

[HTTP gzip 输入](../sandbox-guest-service/src/upload_body/mod.rs)与[批次连接](../sandbox-guest-service/src/file_transfer/batch/gzip.rs)支持 gzip raw/multipart 上传组件。每个原已准入批次至多增加一个阻塞解压任务，与当前文件 worker 共用原授权/容量和绝对期限，没有第二次准入或重起期限。首个头部检查完成后才允许文件打开；压缩的 Content-Length 只核对压缩 HTTP 字节，不传作展开后的文件长度。HTTP 帧/空帧/尾部的原预算检查已抽为 identity 与 gzip 共用入口，解压后的 MIME/file/result 预算仍独立计算。

压缩输入最多保留一个已接受帧；每次消费请求才解下一块，前一块的全部 `Bytes` 副本释放前不预读。块持有原责任守卫，释放数据之后才确认消费；取消唤醒待处理 HTTP 读取和通道等待，已经进入的同步源轮询或系统调用仍持有守卫直到实际退出。预检失败与正文中途失败分开返回，错误不被 Body 包装成 EOF。raw 只有全部 gzip 段、校验、声明长度及真实 HTTP EOF 完成后才应用 metadata；multipart 已完成文件的 metadata 保留，之后 gzip/HTTP 失败仍使整批失败。缺少查询 path 的 raw 拒绝，显式空串仍按原路径规则处理。

上述底层连接消费已授权、已解析账号/metadata 的批次；下述请求组件已连接内容编码、账户与 metadata 的拒绝顺序，完整鉴权/签名经共用 FileHttp 和来宾 HTTP 装配连接，正式 daemon/config 的实现见上文，未完成部署验收，不声明固定 Go 端点全等价。可移植传输所有权测试已有本地运行；实际 Linux 文件及扩展 SDK 回读组合结果以[验收清单](testing-plan.md)的精确提交回执为准。库分配、调用方持有的源帧、MIME 缓冲及文件写入副本仍另计费；同一请求的两个阻塞任务不表示整个服务任务预算已经冻结。

[上传请求组件](../sandbox-guest-service/src/file_transfer/upload.rs)接受原 AuthPermit、已解码的可选 username/path、HTTP HeaderMap 与带原始声明长度的 Body。完整头字段/字节预算包含重复和忽略字段，在复制前检查；随后一次准入，在同一原绝对期限内依次执行第一 Content-Encoding 选择、gzip 首头预检、账户查询、metadata 验证、Content-Type 选择和原上传批次。初始化已保证默认用户名非空；显式空用户名在 gzip 预检后拒绝。阻塞账户查询另占自身工作槽位，并持有原上传授权/容量直到实际退出；取消或等待超时不能提前归还，后续批次不二次准入、不重置期限。

[上传头决策](../sandbox-guest-runtime/src/file_upload.rs)保留固定 Go ParseMediaType 的返回类型：普通畸形可选参数可保留 raw/multipart 类型，冲突的重复参数使类型无效。metadata 取规范化同名头的首值，忽略空后缀，复用真实写入的可打印 ASCII、键长和总量验证；原始头预算与保存后的 metadata 预算分开计算。raw 需要查询 path，multipart 继续用原边界解析器及完整文件名规则；非 UTF-8 multipart 参数仍明确拒绝。identity raw 也使用共用 HTTP 帧/长度/EOF 校验，失败保留已写前缀且不完成 metadata。固定 Go 有限头部对照已本地运行；实际 Linux 四种正文组合和账户阻塞取消的精确版本、入口及结果见[验收清单](testing-plan.md)。组件不承担查询解码、请求签名或完整上传错误 JSON；成功回执的序列化/发送接下述组件，SDK 夹具的通用拒绝响应不代表正式错误合同。

[上传成功回执](../sandbox-guest-service/src/upload_response.rs)消费已完成的原 BatchReply，在原槽位与绝对期限内序列化并按需发送。保留固定 Go 的数组顺序、metadata/name/path/type 字段顺序、metadata 键排序、空 metadata 省略、空批次 `[]` 及无尾随换行；name 来自原解析路径的 Linux basename，不重新访问文件。复用下载错误的 Go JSON 转义，以同一编码器先计算精确线长、检查独立 wire_bytes 后分配。原结果路径/metadata、完整编码载荷及一个输出块分别计费，不能把 chunk_bytes 宣称为全部驻留内存。

上传回包前在原绝对期限内等待同一批次的实际文件/解压持有者收尾；等待取消或到期不释放仍在运行的工作、不回滚或重放前缀。序列化仍在原守卫内执行，完成后的有限内存载荷直接按需分块，不保留等待下一次读取的回包工作器。HTTP 已知长度收完最后一块后即使不再轮询 EOF，也不额外占额；最后字节副本仍占原名额，前一块未释放前不交付下一块。此修正不改变名额数量、各项预算或超时，不增加正式监听器和新的部署入口。

固定 HTTP/1.1 成功写入的 JSON 数组由 Go 自动嗅探为 `text/plain; charset=utf-8`；本组件显式保留该头，载荷不超过 2048 字节时带 Content-Length，更大时由 HTTP/1.1 传输分块。未新增错误响应所用的 nosniff。输出块及全部 Bytes 副本释放前不继续发送下一块；取消/过期不能伪造 EOF，原工作槽位保留到实际序列化/销毁和最后字节副本释放。文件 I/O 完成后的原初始化可继续，回执不重新获取授权；序列化预算或发送失败不撤销已完成文件及 metadata，也不自动重放。可移植所有权与固定 Go 真实回环 HTTP 成功头/正文对照已运行；Linux 原文件池连接及 SDK 回读组合的精确版本、入口及结果见[验收清单](testing-plan.md)，文件 I/O 错误响应接下述组件，其余未冻结的上传拒绝仍须复核；正式监听器已接入上文 daemon，组件检查不代替端点验收。

[上传 I/O 错误回执](../sandbox-guest-service/src/upload_response/errors.rs)将原阶段/路径/errno/属性名按固定 processFile、permissions.EnsureDirs 与 pkg/xattr 0.4.12 错误包装格式生成 JSON。code/message 顺序、Go JSON 转义、末尾换行、application/json; charset=utf-8 和 nosniff 保持原样；HTTP/1.1 完整载荷不超过 2048 字节才带自动 Content-Length。write ENOSPC 的诊断使用原请求声明长度，包括 multipart framing 或 gzip 压缩长度，不使用已写/展开字节数；未声明或零长度不增加 attempted 文本。缺少必要 errno 或属性名返回不可分类错误，不编造公开诊断。

upload_request_response 复用原首头预检与一次准入，将成功数组和实际文件故障交给同一有界发送器；故障在原 worker/batch 中移动，不新增 I/O 或重放。路径/属性的原预算、完整编码线长及输出块预算分别计费；生成错误载荷前先计算精确线长。原槽位/绝对期限覆盖处理与发送，直到最后 Bytes 副本释放；仍在运行的 I/O 自持原授权，实际完成后初始化可继续。编码或发送失败保留所有已发生的文件效果。每个响应至多新增一个阻塞发送任务，可与取消中的解压/文件析构重叠，但始终持有同一原槽位；全服务任务和内存按下表分层核算。任务总数须覆盖下表的实际排队、执行及析构周期，不能把线程池宽度当任务名额。FileStreamError、UploadBodyError、UploadRequestError 及包含它的 IdentityDownloadError 因拥有详细故障不再 Copy；调用方须借用或显式 clone，上传文件故障匹配 UploadFault，预算拒绝仍匹配 Operation 等原分类。SDK 夹具所有 POST 已连接这一入口；身份/查询/解码/传输拒绝的完整公开错误仍待连接，未匹配错误仍显式返回，不把夹具通用拒绝当正式合同。可移植原 Go 对照已运行，Linux 文件/SDK 错误组合的精确版本、入口及结果见[验收清单](testing-plan.md)。

**全服务资源核算范围：**配置中的字节数分别约束载荷、展开或编码结果；容器容量、任务/通道状态、库工作区与分配器驻留另计。以下表格索引现有责任，不新增产品限额，也不宣称各项可以简单相加得到 RSS 上界。工程验收按下述实际部署边界及工作负载核对，是否通过由精确提交的证据决定。

| 类别 | 当前约束及持有周期 | 汇总时必须计入 |
|---|---|---|
| HTTP 连接 | `transport.connections`；原连接任务结束及 JoinSet 回收前占额 | 头/URI、Hyper 缓冲、任务/正文状态、拒绝响应与关闭丢弃；满连接池拒绝没有新增任务 |
| 命令准备、运行、登记 | `commands.owners.records` 与 `commands.registry.records` 是不同池；准备 owner、运行 driver、登记/保留分别派生任务 | 准备到 driver 的交接重叠、后台登记保留、被取消但尚未退出的准备阻塞任务；不能只数活跃 PID |
| 账户与持久 PID | 账户池限制排队/运行查询；原 PID registrar 的独立许可限制持久 claim | 查询结果及上下文、原 PID 图像/校验副本、阻塞队列与实际文件同步；取消 await 不提前减计 |
| 请求收集与 RPC 解码 | 普通/控制命令和文件 RPC 请求池分别限额；原槽位跟随完整 wire、展开载荷及解码工作 | 压缩输入与展开输出重叠、JSON/字符串/容器分配、请求帧和已返回记录；同一字节预算不是所有副本总和 |
| 文件操作、传输与编解码 | 操作池/传输池限制真实文件工作，gzip/multipart/回复继续持有原请求或传输 owner | 嵌套解压、逐 part 析构、文件 worker、有限回复编码及已发送字节副本之间的重叠；队列与阻塞运行分别计数 |
| 输出订阅与终局保留 | 每记录订阅数、排队块数、含在途字节限额；登记保留原记录名额 | `Bytes` 克隆共享载荷但各有句柄成本，队列/通知/元数据结构及最后引用；编码元数据限额不是结构内存总量 |
| 启动与常驻状态 | 单次启动顺序加载配置、worker 指纹、MIME/时区、MMDS 和原 PID 状态 | 配置解码、快照及原文件图像的峰值重叠；运行线程栈、主线程栈、库/分配器和常驻代码页 |
| worker、用户进程与宿主 | 原 worker/命令身份及 VM 生命周期各自归责 | daemon 内存、worker 放行前后及后代、来宾内核/缓存、宿主监督分别记录，不能用一个宿主 cgroup 或 VM 配额替代服务内部统计 |

完整任务观测必须在提交任务前开始计数，并在未轮询取消、排队取消、阻塞实际返回及析构之后结束；异步和阻塞任务分别记录，合计峰值须由同一观察器统计，不能相加两个不同时刻的峰值。`/proc` 线程数、阶段 RSS 样本和 Tokio 单独的异步任务数均不足以覆盖此范围。数值预算与满额工作负载必须配对验收；缺少这些证据时 E01 的总预算项及 E05 保持未完成。

内存验收使用实际部署的包含关系：daemon 的堆、库工作区、取消后持有对象、线程栈及分配器驻留，与 worker/用户进程、来宾内核和缓存一起消耗原来宾内存；承载该来宾的原 VMM cgroup 另包含宿主侧计费开销。内存总量的工程判据作用于这一完整边界，同时保留内部池、任务及 daemon 观察，不能只读配置限额便报告通过。示例验收配置如下；这些数值不是新生产默认值，其他配置须按自身原值重新声明和验收。

| 范围 | 示例原预算 | 验收观察及判据 |
|---|---|---|
| 整个来宾 | 模板内存 512 MiB | 核对实际来宾配置和 MemTotal；规定压力期间无来宾 OOM，同一 daemon 身份保持，原请求结果及后续合法业务完成 |
| 原 VM 的宿主 VMM cgroup | memory.max 为 768 MiB | 绑定原资源 ID、进程创建证据及 cgroup 身份；销毁前读取内核 memory.peak，不超过原限额，OOM 计数为零 |
| 服务自有任务 | 下文容量示例合计 1,200 | 同一观察器的同时峰值及各类峰值满足源码核算；观察精确，正常退出 live 为零，另核对实际进程/资源清理 |
| daemon 内部观察 | 各原组件条数、字节、期限预算 | 核对容量拒绝、最后所有者及恢复；RSS、线程、FD 的有限样本单独报告，不另据此宣称连续峰值或单进程 RSS 硬上限 |

上述整来宾与 VMM 范围覆盖其中的库、分配器和 worker 成本，不把它们从内存结果中扣除，也不把任务上界换算为 RSS。VM 配额本身不能保证分配成功或任意用户程序下的服务可用性；OOM、daemon 更换、未完成请求或清理未知均不能通过规定工作负载。中心、宿主服务及测试编排所在监督 cgroup 属于另一范围，不能用其额度或峰值替代来宾结果。原公共网关接受的请求和直接访问来宾监听器的组件压力也须分别记录；只有后者通过，不能推出公共网关与整 VM 已通过。

[Start 参数计数](../sandbox-guest-runtime/src/protocol/argument_count.rs)在原 JSON schema 上验证完整字符串数组，仅保留计数；正式服务传入已有执行上下文的 `arguments` 限额。超额时不构造完整 `Vec<String>`，也不提供截断后的可执行命令；原 JSON、gzip、完整 Connect 尾帧错误仍先行，随后沿原默认账户及执行期限检查顺序拒绝，不进入登记或 spawn。合法请求保持原字段和额度，参数数目上限未变。该优化不限制其他字段的总分配，也不是整服务 RAM 上界；无执行上下文的低层解码入口仍由调用者承担对应分配预算。

[命令上下文合成](../sandbox-guest-service/src/execution.rs)借用合并后实际生效的环境项，先检查原变量名、条数及总字节限额，再复制到最终 LaunchSpec；内建值、初始化默认值、单次请求的覆盖顺序不变。被覆盖的项不计入最终预算，原账户选择、目录展开、非法变量名先于环境预算拒绝的顺序保持。此步骤避免超额环境的第二份完整复制，不能约束此前 JSON 解码所持有的环境表，也不构成整服务内存上界。

[Start 紧凑验证](../sandbox-guest-runtime/src/protocol/start_budget.rs)共用原 Start/Process schema，预检只保留参数数、环境项数、目录和非法变量名观察，不保存参数或环境字符串。未超出原额度时仍由原拥有数据的类型完整解码并严格检查重复键；需要延后为执行预算拒绝时，必须先在原始正文上通过[有序 JSON 校验](../sandbox-guest-runtime/src/file_protocol/diagnosis/command.rs)，含精确重复键检查，才返回不可执行标记。不可执行候选独立拥有所需上下文，在有序校验前释放兼容数字规范化副本，避免该副本与键表同时驻留。实际 JSON 错误直接携原观察返回，不再次构造诊断键表；环境计数在确认无重复后才作为合并后条数的下界。完整 JSON、gzip 和 Connect 尾帧错误仍先行，随后保留原账户、执行期限、参数数量、目录展开及非法变量名的拒绝顺序，不会执行环境前缀。

有序环境校验借用未转义键、内联短转义键，较长转义键共用本次校验拥有的分块字符串存储，超单块的完整键独立保存。键按固定分配粒度分块排序，以每块一个借用游标归并；几何增长的完整块前缀提前检测确定重复，分块大小不是公开限额，不以哈希相等替代键相等。只记录第一个非重复错误前已读到的键，按原 token 起点选择最早重复，并用原 tokenizer 恢复该 token 的完整范围；不能用排序位置、最后一次重复或后来的词法错误替代原错误全文。预检字符串、键集合、转义存储、正文副本及分配器驻留仍另计，此优化不是整服务 RAM 上界；低层无上下文额度的入口保持原拥有数据的行为。

[服务自有任务观察](../sandbox-guest-service/src/task_accounting.rs)已接入本 crate 的全部显式任务提交点，以进程为范围累计，不按请求或 runtime 重置。固定四类异步任务是连接、命令准备、驱动与登记；十三类阻塞任务覆盖流式/有限回复、命令/文件解码、文件操作/上传/下载、账户查询、状态打开、daemon 制备/加载及 PID/命令准备。提交前持有计数守卫，future/闭包及其捕获对象实际析构后才扣除；排队取消、等待者丢失及运行时退出超时不提前扣除。返回值和最后字节副本仍沿原许可承担资源责任，任务结束不表示这些对象或未知进程已经释放。

同一互斥锁维护 live、各类 peak 与同时存活的 total peak，固定数组不保存任务 ID、请求内容或历史队列；算术异常或锁毒化将 `exact` 永久置为 false，不回绕或重置为合格观察。每个异步任务额外持有一个固定形状守卫及其 future 的单次 Box 分配，阻塞闭包持有同类守卫；观察器自身的常驻状态及这些分配也属于内存核算。计数不增加任务、线程、轮询服务或 HTTP 端点，不改变原准入和期限。

正式 `initialize/serve` 在运行时退出等待之后向 stdout 输出一条 `task accounting: ` 加 JSON 的报告（`schema_version=1`、`scope=process_service_owned_tasks`）；正常退出和已建立 runtime 后的业务失败均输出，`check` 和 runtime 建立前的拒绝不输出。退出超时后的存活任务保留非零值，强杀/进程崩溃可能没有报告。库调用者可读取同一 `snapshot()`；同进程多服务/多 runtime 会合并计数。此范围不包含根 `block_on`、依赖库内部任务/队列、已返回对象及调度器保留存储、线程、worker/用户进程或 RSS；零任务不能充当内存、子进程或 VM 清理回执。该观察接线尚未核销整服务数值预算或 E05 峰值验收。

单个正式 CLI 装配的服务自有任务上界可由原容量推导。令 `C` 为连接数，`O/R` 为命令 owner/登记记录数，`D/F/A` 为传输/文件操作/账户池容量，`Qo/Qc/Qf/Qrpc` 分别为普通命令、控制命令、文件 HTTP、文件 RPC 请求容量；`T = 1 + runtime.worker_threads + runtime.blocking_threads` 包含主线程及两个 runtime 合计的原线程额度。以下是当前源码的保守核算，不是新增准入额度，也不是形式化证明：

| 观察类别 | 原容量及最终析构重叠的上界 | 所有权依据 |
|---|---|---|
| 异步连接 | `C` | Listener 在提交前检查 JoinSet 长度，已完成但未回收的项仍占位 |
| 异步命令准备、驱动 | 各 `O + T` | 原 owner 记录贯穿最后一次 await；准备成功/失败结果在父任务消费或丢弃前保留记录 |
| 异步登记 | `R + T` | 原登记记录贯穿终局保留，删除后同步返回 |
| 阻塞正文流 | `D + T` | 正式下载和 HTTP gzip 上传共享原传输许可；multipart 解析不另派生正文流任务 |
| 阻塞有限编码 | `Qo + Qc + Qf + Qrpc + T` | 每个正式调用保留请求 owner；命令逐帧编码等待前一帧消费，不并行派发下一帧 |
| 阻塞命令解码 | `Qo + Qc + T` | 原鉴权请求进入闭包，并随解码结果保留 |
| 阻塞文件解码 | `min(Qrpc, F) + T` | 正式文件 RPC 在收集正文前取得原文件操作许可 |
| 阻塞文件操作 | `F + T` | 操作与成功/失败结果保留原许可 |
| 阻塞文件上传 | `D + T` | 逐 part 的实际 I/O 保留原传输许可；前一闭包最终析构可与下一 part 重叠 |
| 阻塞低层文件下载 | `0` | 此类别仅供低层下载方法；正式协商下载使用上列正文流类别 |
| 阻塞账户查询 | `A + T` | 排队和实际查询均保留同一账户池许可 |
| 阻塞持久 PID 登记 | `1 + T` | 原 registrar 单写许可在提交前取得 |
| 阻塞命令准备 | `O + T` | 原记录进入闭包，再随成功/失败结果交接 |
| 阻塞状态打开、daemon 加载、初始化 | 各 `1` | 每个正式 CLI 进程至多提交一次；初始化与 serve 互斥，仍保守相加 |

每个可回收类别额外计 `T`，用于最后许可移交或释放后、计数守卫析构前的同步收尾。上述路径在该处没有后续 await 或嵌套任务轮询；每条线程至多执行一个该类别的同步收尾。锁定 Tokio 1.49.0 在 future 返回 Ready 时同步析构它，取消/异常析构也不挂起。不能把这段重叠删除后直接用池容量限制计数峰值；也不能把各类别分别取到上界说成真实同时峰值。

因此异步合计上界为 `C + 2O + R + 3T`，阻塞合计为 `2D + 2(Qo + Qc) + Qf + Qrpc + min(Qrpc, F) + F + A + O + 4 + 9T`。例如 `C=32、O=R=256、D=F=A=4、Qo=Qf=Qrpc=8、Qc=2`，异步线程 2、总阻塞线程 4 时，`T=7`，得到异步 821、阻塞 379、合计 1,200。此例用于核对该显式配置，不设生产默认值；验收仍须绑定实际配置与提交，并比较同一观察器的同时峰值。

增加任务提交点、在最终许可释放后增加 await/嵌套轮询、替换 Source/Owner 回调、使用低层下载方法或同进程嵌入额外服务/runtime，均须重新核算。该表不覆盖已返回值、调度器保留分配、依赖内部工作、线程栈或 worker/用户进程；其数值不能用于判断 RSS、整 VM 内存或 E05 全部通过。

[上传头与模式拒绝](../sandbox-guest-service/src/upload_response/rejection.rs)复用同一 JSON 错误发送器，对不支持的 Content-Encoding、Content-Type、raw 缺失 path 和 HTTP metadata 校验失败返回固定 400 文本。仅在原完整头预算/一次准入通过后保留实际首字段字节；后续重复字段不替换首值，原始不透明字节按 Go JSON 规则转义。编码/账户/metadata/模式的已有处理顺序不变；其余预算、配置及未映射账户/正文错误仍显式返回，不能套用这些四类错误。旧 upload_request 与 metadata 入口保留粗分类；内部详细失败供 upload_request_response 发送，不要求旧调用方迁移。

HTTP metadata 的详细观察复用 runtime 的键长→键字节→值字节检查，记录规范化键与首个无效字节/原字节偏移，不保存整个无效值。所有条目先校验，再比较包含 user.e2b. 前缀的完整总大小；单条错误优先于总量超限，成功后才复制值。Go map 在多个无效条目时的首错误顺序不固定，本组件选择实际遇到的条目；不保证跨实现同一首键，对照使用单个无效条目或唯一总量错误。HTTP HeaderName 已限定 ASCII token，所以 %q 键引用只需外侧双引号。拒绝响应的原容量保留至最后字节副本释放，初始化可在实际前置工作结束后继续；不读取尚未进入正文阶段的 identity 输入或打开文件。可移植原方法/错误分支与真实 Go HTTP 对照已有本地运行，Linux 请求连接与合成头请求经固定 SDK 错误解析的精确版本、入口及结果见[验收清单](testing-plan.md)；不代表完整 PostFiles、正式监听器或 E03 验收。

[gzip 首头拒绝](../sandbox-guest-service/src/upload_response/gzip_header.rs)仅在 GzipBody::open 的准备失败处连接公开响应：实际空输入、截断首头、无效魔数/压缩方法/名称长度/头 CRC 分别保留固定 Go 的 EOF、unexpected EOF、gzip: invalid header，再加原 getDecompressedBody/PostFiles 包装，返回原格式 400。读取仍受原 HTTP 声明长度、帧/压缩/首头预算及绝对期限约束；长度不符、源错误、预算和期限不能伪装成空输入。后续 gzip 段、DEFLATE、trailer 校验和及 multipart 正文错误不使用此首头映射。

拒绝发生在账户查询、metadata 和文件打开之前，实际解码工作自持原授权至退出，响应保留原槽位直到最后字节副本释放。源/header/响应失败不重试、不改文件。runtime gzip::Error 与 service GzipError 新增 EmptyHeader，原来匹配空输入 Truncated 的调用方须显式处理 EmptyHeader；Rejection 新增 GzipHeader 分支。固定 Go 首头准备与 HTTP 错误对照已有本地运行，Linux 请求/授权与合成 gzip 输入经固定 SDK 错误解析的精确版本、入口及结果见[验收清单](testing-plan.md)；不代表完整压缩上传故障或端点验收。

[multipart 路径拒绝](../sandbox-guest-service/src/file_transfer/batch.rs)在原文件数量/总量/期限检查与路径展开后检测重复，打开目标之前返回固定 400。错误观察移走已有结果中的路径，不重读文件、不复制 metadata，保留原完成顺序并排除重复目标；其余路径超过 1 个时才按原 resolvePath 加入错误消息，恰好 1 个仍省略。已有字符串受 retained_bytes 约束，临时源/目标向量的描述符由 files 约束；序列化使用可重复迭代器先计算转义后线长，不预先分配 joined 消息。响应仍占原槽位、使用原绝对期限；编码/交付失败不撤销已完成文件。

仅 name=file、没有查询 path 且缺少 filename 的 part 返回原 CustomPart 的缺失文件名 400；未知字段仍忽略，显式查询 path（包括空串）仍覆盖 filename。FileStreamError 新增 DuplicatePath，UploadBodyError 新增 MissingFilename，Rejection 新增对应两种分支；旧 upload_request 也返回这两个细分类，调用方须更新穷尽匹配，不再将它们全部视为 InvalidArgument。其他解析/传输/预算错误保持明确分类。固定原 resolvePath/CustomPart 与 HTTP 输出对照已有本地运行；Linux 文件效果、槽位/期限与原 SDK 批次/合成缺失文件名解析组合的精确版本、入口及结果见[验收清单](testing-plan.md)，不能记作完整 multipart 或端点验收。

[multipart 准备拒绝](../sandbox-guest-runtime/src/multipart/headers.rs)另保留固定 Request.MultipartReader 的非接受类型/坏参数、缺少 boundary 与首次 NextPart 的显式空 boundary 三种分类；前两种使用原 `error parsing multipart form` 包装，空 boundary 使用 `error reading form`，均经原发送器返回 500。空 boundary 在 Go reader 建立后、首个 part 前失败，但不读取正文；本组件在同一零正文读取阶段返回。完整请求的编码/首头、账户、metadata、类型选择及显式 HTTP/MIME 预算优先级不变，重复 Content-Type 仍选首值；合法 boundary 才进入原解码器。

旧 runtime boundary() 继续返回粗 Malformed，新增 boundary_detailed() 区分 BoundaryRejection 与 Decode(Error)，非 UTF-8 解码参数和资源拒绝不伪造为 Go 500。service UploadBodyError/Rejection 新增 MultipartSetup，旧 upload_request 的准备错误也返回该细分类，调用方须更新穷尽匹配。原请求槽位、绝对期限、最后字节副本和初始化规则沿用；解析准备不打开文件。固定 Go 原标准库方法与真实 HTTP 输出已本地对照，Linux 请求连接及合成坏 Content-Type 经固定 SDK 解析为 SandboxException 的组合的精确版本、入口及结果见[验收清单](testing-plan.md)，正文 MIME/传输错误不在此次公开映射内。

[raw gzip 正文错误](../sandbox-guest-service/src/upload_response/gzip_read.rs)仅在已通过首头准备且已进入 raw gzip 文件复制的失败路径映射：截断、trailer CRC/尺寸校验及后续成员无效头分别生成 `error writing file: unexpected EOF`、`error writing file: gzip: invalid checksum` 和 `error writing file: gzip: invalid header`，状态 500。阶段由请求原内容编码和 raw 模式共同确定；首头、multipart 及 identity 输入不套用该包装。缺少精确损坏位置的 DEFLATE 错误、源/长度/预算/期限仍显式返回原错误，不编造诊断。

已交出的解压前缀继续留在文件中，错误前不执行 metadata 完成，所以原 metadata 保留；文件关闭与原实际阻塞任务按原责任退出，响应仍持有原槽位/期限至最后字节副本释放。响应失败不回滚或重放。Rejection 新增 RawGzipBody(GzipReadError)，穷尽匹配须补该分支；旧 upload_request 保留原 UploadBodyError::Gzip 分类。固定原 getDecompressedBody/processFile 使用实际 Go gzip reader 与内存复制目标的前缀/HTTP 对照已本地运行，Linux 文件/metadata/SDK 组合的精确版本、入口及结果见[验收清单](testing-plan.md)；不代表真实磁盘故障、全部 gzip 错误或完整上传端点验收。

[multipart framing 错误](../sandbox-guest-runtime/src/multipart/framing.rs)通过新增 next_event_detailed() 保留正文截断、NextPart 行读取 EOF 及无效边界行。旧 next_event() 仍返回原粗 Error 且保持 Copy 接口；诊断只在行预算检查后复制实际行，额外观察最多 line_bytes。service UploadBodyError/Rejection 新增 MultipartRead(FramingError)，调用方须补穷尽匹配；旧 upload_request 将其还原为 Decode(Truncated/Malformed)，直接批次入口返回新细分类。quoted-printable abort 的具体诊断与源/本地失败顺序见下项。

[公开 framing 响应](../sandbox-guest-service/src/upload_response/multipart_read.rs)按原读取阶段返回 500：文件正文截断用 `error writing file: unexpected EOF`，前导/后续 part 行读取 EOF 用 `error reading form: multipart: NextPart: EOF`；被忽略字段排空中的原始正文 EOF 按 Go Close 忽略原 Read 错误后的 NextPart EOF 包装。无效边界行按是否消费分隔换行保留两种原诊断，Go %q 再经 JSON 转义；固定 Go 1.26.8 的 IsPrint 表与非法 UTF-8 规则在两遍计长/输出中使用，不提前拼接转义消息。PartEnd 已完成文件及其 metadata，之后边界失败不回滚；当前正文截断保留前缀与旧 metadata。原响应槽位/期限/最后副本责任沿用。

有效 MIME 头中截断、HTTP 源/预算和 MIME End 后的传输/校验故障仍保持显式分类，不能仅凭粗 Malformed/Truncated 伪造 Go 500。固定原 handleMultipartUpload/handlePart/processFile 与内存文件观察、真实 HTTP 输出对照已本地运行；Linux 文件/metadata/SDK 组合的精确版本、入口及结果见[验收清单](testing-plan.md)，组件与模板未启用。

[MIME 头错误](../sandbox-guest-runtime/src/multipart/header_error.rs)按固定 Go textproto 的顺序保留首行缩进、物理行缺少冒号、逻辑行字段名/值非法三类诊断；首行缩进的源行超过原 80 字节诊断限额时返回原 `multipart: message too large`。其他诊断行分别使用原物理行或去掉行尾/折叠缩进后的逻辑行。合法 token 字段名在值验证前按 Go 规范化大小写；含空格的字段名不规范化。公开响应加原 `error reading form` 包装并返回 500，沿用固定 Go Quote/JSON 两遍预算和原发送责任。

原始 header_bytes 先检查；增量检查合法/未完成前缀不分配，失败最多保留该预算内的一条诊断。字段数仍有独立限额，完成块仅在验证后构造 Part。缺少冒号或首行缩进已有完整物理行时立即拒绝；非法字段/值等到逻辑行结束、下一个非折叠字节或实际源结束才确定诊断。旧 fail_input 完结已有物理/逻辑头的验证并立即 poison；文件连接改用下述 fail_source 排出缓冲字节，保留实际原因与阶段，不合成 EOF。HTTP 输入另标记实际 frame 读取失败，声明长度/帧/预算/期限检查不能冒充该事实；gzip 的读取错误参与头验证，本地预算错误不参与。新增 ReadError::Headers(HeaderError)、UploadBodyError/Rejection::MultipartHeaders，穷尽匹配须更新。旧 next_event / upload_request 将新诊断降为 Malformed；由于提前识别，不再总是等到头终止空行，部分此前得到 TruncatedHeaders 的坏头现在报告 Malformed。合法但不完整的头仍为严格 TruncatedHeaders 差异，不支持 UTF-8 参数及本地预算保持独立分类，不套用 Go 错误。

头失败不产生当前 Part、不打开其文件，前一个已完成文件/metadata 保留。原 Go 方法/HTTP 对照已有本地运行；Linux 真实文件、提前拒绝后的输入轮询、授权/槽位/期限与固定 SDK 解析组合的精确版本、入口及结果见[验收清单](testing-plan.md)。该组件已由共用文件入口连接，组件结果不代表完整上传端点验收。

[QP 详细诊断](../sandbox-guest-runtime/src/multipart/quoted_printable.rs)新增 feed_detailed / finish_detailed / abort_detailed，返回已解码字节和可选 QuotedPrintableReadError，区分组件预算/误用与实际编码诊断。短转义、非法十六进制/裸字节、软换行尾部及满行失败由解码事实产生；软换行诊断仅保留原行内去掉前导 SP/TAB 的后缀，最多 4096 字节，不复制文件。原行缓冲与至多输入块加一行的输出限制不变；响应复用两遍 Go Quote/JSON 预算，按原 processFile 阶段加 error writing file 包装并返回 500。

UploadBodyError / Rejection 新增 QuotedPrintable，穷尽匹配须更新。文件连接先写已解码前缀，再报告诊断，实际写入失败优先；当前文件不 finish、不更新 metadata，之前完成文件保留。实际源失败或 MIME 正文截断可通过 abort 触发已有坏 QP 行诊断；本地长度/预算/期限不作为 Go 读取失败，保留自身分类。已完成的坏行不再轮询正文。旧 QP feed/finish/abort 与 upload_request 仍使用粗 Error，编码诊断降为 Malformed；恰好满 4096 字节后才报告源失败时现在按 buffer full 分类，旧粗入口由 Truncated 变为 Malformed。

[按源读取保留边界](../sandbox-guest-runtime/src/multipart/read_buffer.rs)通过 new_read_buffered / source_read_capacity / feed_read 表示固定 Go MIME 的 4096 字节读窗口；它复用原解析缓冲并增加固定 4096 字节预读额度，不缓存完整文件。每个输入片段和输出事件仍不超过 chunk_bytes，一次实际读取可以跨多个片段，最后片段 complete 后才允许推进解析；提前解析、超过请求读取量/输入总额或失败后复用均拒绝。物理头行、折叠缩进和满行末尾 CR 的消费位置单独记录，不拿尚未形成完整 Part 的原始头长度冒充 Go 缓冲游标。原头字节/字段数、分隔行、part 数、总输入与 HTTP 帧预算继续执行；预读字节同样计入总输入。

Data 后的 data_read_end 保留同次原始 part 读取是否已携带 EOF/失败，终态只随最后一个数据片段交付。QP feed_reader 在物理行满 4096 字节且同次读取未带 EOF/失败时立即报告 buffer full，不再轮询下一次源读取；同次 EOF 或错误按原 ReadSlice 顺序参与解码。service 已连接这些入口；此前正文起始偏移 4095/4096 处的满行差异已改为固定 Go 的一致回归。来源读取大小与内部事件分块分别对照，不能用扩大内部块大小掩盖时机差异。旧 Decoder::new 和 QP feed/finish 仍保留原事件式 API；需要原读取边界时须成组迁移到新入口，旧 upload_request 的粗错误形状不变，但沿用新文件连接的实际满行失败时机。

FramingError 新增 ReadBufferFull，穷尽匹配须更新；原 NextPart 的 4096 字节 ReadSlice 满行失败映射为 error reading form: multipart: NextPart: bufio: buffer full 的 500，粗分类为 Malformed，独立于调用者的行/输入预算。实际源失败中的歧义边界尾部按下述来源终态处理。固定原方法对照以相同的源读取事实为前提，不证明真实 HTTP/gzip 两端底层分块节奏相同；E03 完整端点对照仍待执行。Linux 实际文件/metadata/所有权/SDK 回读的精确版本、入口及结果见[验收清单](testing-plan.md)，模块与模板未启用。

[multipart 内 gzip 读取失败](../sandbox-guest-service/src/file_transfer/batch/multipart.rs)保留原内容编码和实际 Body 读取失败，截断、校验及后续成员坏头按 MIME 所处阶段生成固定 500：NextPart 使用 error reading form: multipart: NextPart 包装，头读取使用 error reading form，文件复制使用 error writing file。忽略字段的 Close 丢弃读取错误后，粘滞 gzip 错误按 NextPart 报告。已有坏 MIME 头或 QP 诊断按原顺序优先；写入失败又先于编码诊断。identity 输入即使携带同型错误也不能套用 gzip 包装；未知 DEFLATE 细节、传输/长度/预算/期限保持独立分类。

Decoder::fail_source 只接受等待输入且无未提交片段、EOF 或此前源失败的状态；调用方保存原因，并继续消费已缓冲事件，最终取得 ReadError::Source(SourceStage)。Open/EOF/失败互斥；之后不能再 feed，也不把失败改成 EOF。失败可确认缓冲中的完整边界前缀，从而先交付 PartEnd/完成 metadata，再在下一 part 报错；不匹配的近似边界全部释放到当前文件，只有耗尽可读字节才携带失败终态。MIME End 后的严格 gzip/HTTP 排空仍沿用原显式错误，不伪造原 Go 已不再读取的 500。

ReadError 新增 Source，UploadBodyError/Rejection 新增 MultipartGzip，穷尽匹配须迁移。详细 parser 调用方须保留并关联来源原因；单独把 Source 转为 UploadBodyError 会报告 Poisoned，不能构造虚假的 EOF 原因。旧 next_event 将 Source 降为 Truncated，旧 fail_input 保留立即 poison 接口；旧 upload_request 将新 gzip 拒绝降回 Body(Gzip)，直接批次入口则返回新增详细变体。相同读取事实的固定 Go 对照已有本地运行，Linux 文件/metadata/所有权及 SDK 组合的精确版本、入口及结果见[验收清单](testing-plan.md)。

[忽略字段的读取收尾](../sandbox-guest-runtime/src/multipart/discard.rs)按固定 Part.Close 消费原 reader。QP 编码错误在 Close 中被忽略，但仅丢弃同次原始读取已预读的剩余字节，不额外排空整个字段；下一 part 从该真实位置读取，可能报告原 unexpected line / expecting a new Part / buffer full，也可能继续处理后续文件。解析器保留同次 part 读取的剩余字节及终态，QP 预读量受 4096 字节物理行剩余空间约束；内部 Data 分片大小不改变原始读取位置，预读字节不重复计费，也不能绕过原总量/头/part/期限预算。

Discard 只用于 new_read_buffered 解码器，接收已有 Part 后推进；NeedInput 才能继续 feed，Complete 仅表示忽略 reader 的 Close 停止，不表示原始 part 成功结束。无效顺序、复用、预算和源失败仍使解码器不可复用；忽略字段的实际正文 EOF/来源错误按下一 part 阶段报告。service 已连接，原文件字段处理接口和错误变体不变。identity 固定读大小及 gzip 实际解压读取序列的原方法对照本地通过；块上限不等于真实读取大小，此证据不证明真实 HTTP/gzip 两端分块节奏一致。Linux 实际文件/metadata/取消/SDK 组合的精确版本、入口及结果见[验收清单](testing-plan.md)。

[gzip 下载连接](../sandbox-guest-service/src/file_transfer/gzip_download.rs)在原文件池单次准入后，把授权、容量和原绝对期限交给同一个打开/编码阻塞任务。[实际 EOF 文件源](../sandbox-guest-runtime/src/filesystem/transfer.rs)共用原路径/stat/open 错误检查，跟随来宾链接并保留原 FD，但不 seek、不以 stat 大小截断或预检总量。这对应固定 Go gzip 路径的 `io.Copy`：读取前发生的增长可以进入响应，缩短成为实际 EOF，替换路径不切换到新文件；不承诺并发内容快照。identity 仍保留初始 seek 长度行为。

[阻塞编码连接](../sandbox-guest-service/src/upload_body/encode.rs)与上传共用按需消费、Bytes 最后副本释放和取消通道。打开成功不预读正文；每个请求只有一个编码 worker、一个显式块大小的源缓冲和一个交付块，压缩库工作区及 HTTP 分配另计。原始/压缩字节预算独立，缓冲可预读至一个源块，超出累计消费预算不能成功。每次源填充前后及缓冲消费时均检查原期限/取消；已进入的 open/read/destructor 不能被超时强制终止，其原守卫保留至真正返回。句柄、worker 与已交出块分别保留原容量，Bytes 副本还保留原授权；没有 Content-Length 或重新准入。

只有实际 EOF、编码尾部及预算检查全部完成才返回成功。源错误、超额、取消或过期传播为正文错误，不补成功尾部；这比固定 Go 下载在 `io.Copy` 失败后仍 defer `gzip.Close` 更严格，须在 E01 全端点对照保留差异。SDK 测试路由经下述单 worker 下载连接按固定头部规则选择 gzip/identity，gzip 响应无压缩长度；该测试路由已按原查询扩展名使用受控 MIME 表，未知类型回退 application/octet-stream，并在成功 open 后格式化解析路径的 Content-Disposition；gzip 不嗅探正文。编码、range/conditional 与 stat/open 顺序已通过共用 FileHttp 接入[正式 daemon 装配](../sandbox-guest-service/src/daemon/assembly.rs)。Linux 实际 FD/授权和固定 SDK `gzip=True` 组合由[兼容检查](../scripts/check-compat.sh)执行，精确提交和结果见[验收清单](testing-plan.md)；完整错误差异、真实故障和模板部署仍须分别验收。

[文件内容编码选择](../sandbox-guest-runtime/src/file_encoding/mod.rs)和[HTTP 头连接](../sandbox-guest-service/src/file_encoding.rs)已实现固定 Go 的 Content-Encoding / Accept-Encoding 局部规则，并由共用 FileHttp 接入正式 daemon；局部选择规则不代表完整端点等价。只取每个字段的第一值（即使它为空），不合并重复值；保留非 UTF-8 字节，按 Go Unicode 空白及大小写识别编码名。Content-Encoding 缺失/精确空值为 identity，否则去掉分号参数后只接受 identity/gzip，不把逗号编码链拆开或按 q=0 拒绝 gzip。

Accept-Encoding 默认 q=1，重复 q 参数取最后一个可解析值，非法参数保留此前值；沿固定 `strconv.ParseFloat` 接受十六进制/下划线、NaN/Inf、负值及大于 1 的值，溢出参数作为无效值忽略。只跳过精确零；identity 显式拒绝、wildcard 与重复项仍各按固定算法处理。长列表同权重选择会受 Go 不稳定排序影响，已移植固定 Go 1.26.8 排序及十六进制舍入辅助，并用原函数显式对照，不能擅自改成稳定排序或新的严格 RFC q 校验器。

下载先选可接受编码，随后仅当第一值非空的 Range / If-Modified-Since / If-None-Match / If-Range 存在时强制 identity；仅空白或畸形条件值也进入此分支。If-Match / If-Unmodified-Since 不参与这个预选。若 identity 被拒绝则返回 NotAcceptable；HTTP 连接保留 Vary 的阶段区别：初次编码选择失败前还未设置 Vary，之后的条件回退失败保留 Vary。原端点相应错误为 406，上传不支持编码为 400；预算错误的正式映射另须冻结。

参数显式限制首字段原始字节和逗号项数，先计数后分配固定容量的项数组；q 临时规范化至多一个原字段大小，排序只保留有界递归，不保留整个 HTTP 请求。所有重复字段/其他请求头、传输库先行分配、全请求授权/期限仍由调用者约束。上传编码/首 gzip 头先于账号/metadata 的顺序已接入共用 FileHttp，正式 daemon/config 的实现见上文，实际部署验收仍待完成。下载在 stat/目录拒绝之后、open 之前选编码，已由下述单 worker 组件连接实际文件与响应；独立选择函数本身不执行这些 I/O，也不把局部选择一致当作 E01/E03 全端点验收。

[下载条件/范围决策](../sandbox-guest-runtime/src/file_download/mod.rs)及[分阶段响应计划](../sandbox-guest-service/src/file_download.rs)另实现固定 Go 1.26.8 `http.ServeContent` 的局部 identity 行为。`prepare` 的调用前提是原 stat/编码选择/open 已成功；它按 If-Match → If-Unmodified-Since → If-None-Match → If-Modified-Since 顺序决定 304/412，非空 If-Match/If-None-Match 各自抑制对应日期检查。标签保留弱/强比较、畸形值、逗号及通配符的原语义。只有返回 Continue 才允许调用者嗅探/回绕和探测长度；随后 `finish` 才解析 Range。计划不执行文件 I/O，也不证明调用方已保持该顺序。

HTTP 日期接受固定 Go 的三种布局、小数秒、大小写和旧两位年份规则。Last-Modified 使用 UTC，精确 year-1 零值和 Unix epoch 零纳秒不设置该头；带纳秒的 epoch 仍设置。旧格式的命名时区依赖显式可信 `LocalZone` 快照，未知名字沿 Go 保留 nominal UTC 秒值，不能直接当作固定数字偏移；正式 daemon 在[原有界启动任务](../sandbox-guest-service/src/daemon/start.rs)读取显式配置的时区文件，并将不可变快照交给文件组件，不得默认以 UTC 冒充部署环境。日期转换限现有 `time` 库的 -9999..9999 年，超出范围明确组件错误；该限制须列入 E01 差异。

[本地时区快照](../sandbox-guest-runtime/src/file_download/local_zone.rs)接受调用方提供的可信 TZif v1/v2/v3 字节，固定 `tz-rs 0.7.3`（仅 alloc 功能）解析后实现原 `LocalZone`。配置显式限制输入字节、选中块的 transition 数与时区类型数；先核对块长度和计数再调用解析器，字符串、footer 与闰秒记录同时受原输入字节上限约束。快照保留解析结果，查询不读文件/环境、不刷新数据，不允许请求选择时区来源。历史首时区、同名缩写的候选顺序/回退、最后 transition 与 POSIX 延伸规则按固定 Go 查询语义连接；Go 忽略闰秒记录的行为保留，不采用库的闰秒修正查询。未知缩写仍沿原日期解析保留 nominal UTC 秒值。

该入口仅支持固定解析器接受的 TZif 数据；非法/超额材料拒绝装配，不悄悄切为 UTC。解析器对缩写、transition 顺序、闰秒记录和 footer 一致性的检查比 Go 严格，v4、任意 POSIX TZ 字符串、系统 TZ/ZONEINFO 搜索与默认 `/etc/localtime` 选择未实现；这些属于正式 daemon 接通前的来源/兼容复核项，不宣称接受任意 Go 可加载材料。实际数据读取另由下述显式加载器限额，字节入口不限制调用方之前的分配，也不证明总进程 RSS。

[显式时区文件读取](../sandbox-guest-runtime/src/file_download/local_zone/file.rs)在 Unix 提供 `Snapshot::load_file`：调用方给出可信绝对路径、路径字节额度与原快照预算，配置/路径/NUL 错误在打开前拒绝。以只读、CLOEXEC、NONBLOCK 标志打开，按该描述符确认普通文件并读取；FIFO 不等待写端，其他非普通来源不读取。允许 `/etc/localtime` 形式的可信符号链接，来源/祖先及不可变模板身份仍由调用方保证，不把该路径当成权限或目录围栏。

原文件大小已超额时拒绝；实际读取仍限制输入字节，用固定 4096 字节 scratch，并在恰好满额时额外观察一个字节以确认 EOF，探测字节不进入输入向量。短读继续、Interrupted 重试；增长超额、I/O 错误、截断/非法 TZif 不发布快照，也不搜索其他来源或回退 UTC。成功快照与文件后续变化分离；同名路径被替换仍读取已打开描述符，不承诺并发原地改写的一致快照。读取须由可信启动装配在有限阻塞工作中调用，不能中断系统调用；解析期输入与结果重叠、分配器及依赖内存另计。正式 daemon 的环境选择、来源摘要核验和初始化连接仍待完成。

Range 保留区间顺序、重叠、重复、后缀零长度、空列表、空文件的无交集例外和超过文件大小的区间总量回退。If-Range 只在 GET/HEAD 的非空 Range 下检查，失败忽略 Range；单段 206 在发送任何头之前仍要求成功 seek（HEAD 也一样）。多段使用调用者提供的 Go 形状、60 字节小写十六进制随机边界，逐段计划 MIME 头/文件区间及结尾，线长包含全部 MIME 字节；边界必须由可信熵产生，不接收用户字段。正文执行者必须在 seek/read 失败或短读时立即结束错误，不能继续生成后续段或成功结尾；该执行连接见下项，Linux 组合的精确版本、入口及结果见[验收清单](testing-plan.md)。

响应计划保留 200/206/304/412/416 头的差异，以及 416 对 Cache-Control、Content-Encoding、ETag、Last-Modified 的默认清除，保留 Vary/Disposition。这里只实现 `httpservecontentkeepheaders=0` 的固定默认行为；不声称支持 Go 环境开关。错误正文计划仍包含 HEAD 时原 writer 尝试写入的字节，传输层的 HEAD 正文抑制尚由 HTTP 连接承担。显式预算覆盖选中请求字段总字节、扫描项数、响应头及含 MIME 的线长（HEAD 也检查所声明长度）；超额或 int64 长度溢出明确拒绝，不复现 Go 整数回绕。全头解析分配、响应库自动头、原授权/期限/容量、MIME 查表/嗅探、Content-Disposition 及 seek 错误映射仍需正式连接；这些局部预算拒绝尚未冻结为端点状态码。

[identity 范围执行](../sandbox-guest-service/src/file_download/stream.rs)与 gzip 复用[受所有权约束的阻塞正文任务](../sandbox-guest-service/src/owned_body.rs)。每个请求一个 worker，准备、同一 FD 的 seek/read 和销毁都在其中完成；304/412 不探测长度、不读正文。长度探测和回绕、单段范围初始 seek 在返回响应头之前完成，多段每一段在发完该段 MIME 头后 seek。只在消费者请求时生成一个输出块，最后一个 Bytes 副本释放前不继续读；保留一个有界 MIME 头、范围列表和一个输出块，不缓存整文件。原期限及取消在每次系统调用前后检查，取消不能中断已派发调用，原授权/容量保留到实际调用与 FD 销毁结束；保留的下载句柄和在途字节也持有原守卫。

该执行器把增长限制在计划长度内，提前 EOF、读取或后续 seek 失败成为正文错误，不补后续 MIME 段/结尾。HEAD 在执行必需的单段初始 seek 后抑制全部正文，含 416 错误正文；保留声明线长和所选文件字节的预算检查。原单独 identity 入口在响应开始前仍返回长度 seek / range seek 组件错误；下述协商入口负责已知的 Go 500/416 错误响应。共用 FileHttp 已连接该执行器；正式 daemon/config 的实现见上文，完整故障及部署验收仍待完成。

[Linux 文件池连接](../sandbox-guest-service/src/file_transfer/identity_download.rs)复用单次准入、原 AuthPermit、绝对期限与解析路径；保留原 pre-open stat 的 mtime，不在打开后重新 stat 替换其时间。路径替换后仍读原 FD，这不是一致快照。池总量限制所选文件字节，MIME 线长另有限额，完整文件过大时合格小范围仍可执行。当前入口接受预先已知类型或原查询路径与不可变 MIME 表，以及可信边界/时区参数。成功 open 后格式化解析路径的 Content-Disposition，再执行条件判断；304/412 不查表或嗅探。继续响应时，已有 Content-Type（含显式空值）跳过查表/嗅探，否则先查原查询路径最后扩展名，未知/空类型才在原 worker 读取至多 512 字节并回绕，再探测长度。读取错误按固定 Go 使用已有嗅探前缀，回绕失败保留 SniffSeek 错误；后续正文读取错误仍不能成功结束。嗅探每次 read/seek 前后检查原期限/取消，且始终持有原授权/容量，调用方不得提前在守卫外嗅探。固定 SDK 测试路由已使用该连接，并有合成 range/conditional/HEAD 请求；可移植故障/所有权测试已有本地运行，Linux 文件/HTTP 扩展的精确版本、入口及结果见[验收清单](testing-plan.md)，模板未启用。

[下载 MIME 组件](../sandbox-guest-runtime/src/file_mime/mod.rs)对齐固定 Go 1.26.8 的扩展名查表、DetectContentType 和 inline filename 格式。查表先精确大小写再 Unicode 小写；内建表之后按固定 Linux 路径顺序取首个成功打开的 globs2（空文件也停止），没有 globs2 才顺序应用全部可打开的 mime.types。globs2 不覆盖已有精确扩展名，mime.types 后项覆盖；文本默认 charset、无效条目和原 Go 格式化边界由显式原函数对照检查。加载结果不可变，不随请求重读或自动刷新；生产须在有准入的阻塞启动任务中加载实际来宾文件，并把来源/指纹绑定模板验收，不能用开发宿主或仅内建表代替。[正式启动入口](../sandbox-guest-service/src/daemon/start.rs)已在原启动期限与阻塞任务中调用固定路径加载器；来源与实际模板的绑定仍须按验收清单核对，启动接线不代替部署证据。

配置显式限制全部源字节、原始行字节、扩展名/值、两张表的合计条目与键值字节，内建条目也计费。原始行限额至多 65535 字节（含换行），比 Go Scanner 缓冲边界保守；超额、非 UTF-8 数据库/解码参数或打开后的读取失败拒绝加载，不发布部分表。路径和格式化头长度也在分配前检查。filename 取 Linux basename，保留点、反斜线及原始字节，非 ASCII/控制字节按 RFC 2231 编码，不做有损 UTF-8 转换。嗅探无堆分配，只看前 512 字节并保持原签名顺序；这些有限对照与严格预算差异不表示全协议等价。下载 stat→编码选择→open 顺序与通用嗅探/长度 seek 错误已由下述组件连接；初始 range seek 的已知 Linux errno 文本也已由下述协商组件连接；真实本地时区快照已由正式启动和装配入口传入；各组件的显式预算不代表全服务实际峰值已经验收。

[协商下载](../sandbox-guest-service/src/file_download/stream/negotiated.rs)在同一个原已准入 worker 中执行 stat/目录拒绝→编码选择→open→Disposition→identity/gzip 准备与正文；[Linux 文件池](../sandbox-guest-service/src/file_transfer/download.rs)只取得一次 AuthPermit/容量/绝对期限。stat 返回的原 mtime 与延迟打开的同一路径分别保留，选择失败不 open，open 后不 restat；路径在两阶段间被替换时仍按固定 Go 打开新对象而保留旧 stat 信息，不宣称 inode 固定或一致快照。stat/open 的阻塞取消仍持有原守卫到调用与源销毁结束。

[下载请求连接](../sandbox-guest-service/src/file_transfer/download.rs)的 download_request 在账户查询之前取得文件池槽位和绝对期限，原 AuthPermit 快照、槽位及期限经账户查询、路径解析移交上述同一下载 worker。账户池自己的期限只能缩短原请求等待；取消或超时不停止已派发查询，其阻塞任务继续持有原授权和文件池容量，直到真实退出。账户解析失败不 stat/open，原查询缺省用户及空路径工作目录规则沿用；MIME Detect 的原路径取本次查询，缺省/空串不改用展开后的默认目录扩展名。初始化在这些持有者及最后响应 Bytes 副本释放前等待。

新入口接受已认证、已解码的查询，返回明确的 Admission/Context/Download 分类；未知账号 401 已连接，其他账户/预算错误的完整 HTTP 映射仍待补齐，共用 FileHttp 与来宾 HTTP 装配已连接本入口；签名许可见前述共用入口。旧 download_negotiated 继续接受调用方已解析的上下文，只为下载部分准入，调用方须自行保留此前账户查询的授权/预算。固定 SDK 测试路由已迁移到新入口；Linux 账户阻塞/期限/真实文件/SDK 组合的精确版本、入口及结果见[验收清单](testing-plan.md)。

编码解析失败与四类条件字段强制 identity 失败保留不同的 Vary 阶段；If-Match/If-Unmodified-Since 本身不强制回退。identity 复用原条件/嗅探/范围执行，gzip 复用原有界编码器而不再准入或重新计时。准备期 SniffSeek/LengthSeek 变为固定 `500 seeker can't seek`，清除原实体缓存头、保留 Vary/Disposition 并抑制 HEAD 正文；原单独 identity 入口仍返回组件错误。初始单段 range seek 的已知 Linux errno 变为 `416 seek <解析路径>: <errno 文本>`，不带成功范围计划尚未应设置的 Content-Range/Accept-Ranges/Content-Length；默认清除实体缓存头，保留此前已有头。未知 I/O 错误仍返回组件失败；多段正文开始后的 seek/read 失败仍为正文错误，不能改写已经发送的状态。gzip HEAD 仍消费/压缩至实际 EOF，在同一 worker 丢弃输出后返回空正文，避免 HTTP 不轮询 HEAD body 时完全省略读取；本组件延后交出 HEAD 响应头，编码/源失败仍显式失败，这一发送时机及原 gzip 失败差异须保留在端点验收中，不能称已与 Go 故障路径等价。

协商连接的 identity 响应计划、原文件字节、压缩字节/线长、MIME 表及路径预算分别生效；成功选择后的响应头及一份 identity 准备错误所需头副本受显式头预算约束。正式 daemon 已装配原认证/签名、文件与上传入口、本地时区和有界监听器；各组件的容量仍不能替代请求解析前分配、自动 HTTP 头及全服务峰值验收，未冻结的账户/预算错误映射须继续复核。可移植顺序/取消/seek 错误、固定 Go 有限对照及 Linux 实际文件/SDK 组合的精确结果见[验收清单](testing-plan.md)；现役模板保持不变。

[下载错误响应](../sandbox-guest-service/src/file_download/stream/errors.rs)在原 worker 内构造有界正文并通过同一 OwnedBody 交付，响应和在途 Bytes 副本继续持有授权/容量/绝对期限。stat 的 ENOENT 映射 404，已确认目录映射 400，其他已知 stat errno（含 ENOTDIR）及 open errno 映射 500；编码不可接受映射 406，保留编码解析失败前无新增 Vary、条件回退和 open 失败有 Vary 的阶段区别。上述 JSON 使用固定 envd 的 code/message 顺序、UTF-8 Content-Type、nosniff 和末尾换行，沿 Go 默认转义控制字节、HTML 字符、U+2028/U+2029 及非法 UTF-8；HEAD 仍核对预算后抑制正文。stat/编码/open 失败不提前生成 Disposition。

Linux 文件端口只携带已知操作的结构化 errno；文本来自固定 Go 1.26.8 Linux amd64 表及未知编号的 `errno N`，不用开发宿主 locale/strerror 或任意 I/O 异常字符串。文件路径取原已解析、限额路径，不从异常文本提取；Rust 在 syscall 前拒绝的 NUL 路径按 Go 的 EINVAL 处理。错误格式化先用同一编码器计算精确线长并检查原 wire_bytes，随后才分配正文；执行阶段至多另有一份受同预算限制的错误段副本和一个输出块，不能将 wire_bytes 称为整个进程的内存上界。路径、响应头、原期限和组件预算仍分别生效，超额/未知错误的正式端点映射尚待冻结。可移植对照使用固定 Linux errno 表的受控错误，不代表 Linux 内核故障已实测。

[本地账户端口](../sandbox-guest-runtime/src/accounts.rs)读取固定 `/etc/passwd`、`/etc/group`，对应固定 envd 的无 CGO 构建，不新增 NSS/网络查询或数字用户名回退。普通文件按打开的 inode 核对，符号链接至普通文件保留；非阻塞打开后拒绝 FIFO/设备等类型。未知账号和选中记录的坏 UID/GID 拒绝，`u32::MAX` 不得成为“保留原身份”。组文件不可读时按固定端点只保留已解析的主组，不继承 daemon 附加组；成功组查询保留固定实现的重复主组项，超过 Go 组扫描行界限则丢弃附加结果。文件字节和组数量另有显式预算，超额拒绝而非截断。非 UTF-8 home 无法进入当前 JSON 执行上下文，明确失败；不是完整 NSS/POSIX 账号数据库的兼容声明。

账户查询池在提交阻塞工作前占额；请求取消或回复期限耗尽后，实际查询仍占原槽位直至返回/异常退出，不无限新建阻塞工作。查询只读，不在背景任务执行命令；调用者仍须持有原授权许可到真正派发，并先保留进程和公开选择器容量。上下文字节、环境项、参数数、用户名/头部长度与查询并发/期限没有生产默认值。这些组件未安装到模板，也未补齐公开 PID/tag 归属、完整请求期限、进程优先级/全部 envd 行为或 KVM 验收。

[命令管理组件](../sandbox-guest-service/src/command.rs)的 `CommandOwners::prepare_command` 先预留记录，再建立独立的[准备管理任务](../sandbox-guest-service/src/command/preparation.rs)。`PendingCommand::prepared` 只返回仍被闸门阻挡的完整内部身份；调用者完成所需登记后，以同一身份 `commit`，原额度和授权许可随原 worker 移交执行任务。该确认接口不自行登记公开 PID/tag，也不冻结其复用政策。底层 `reserve` / `start_registered` 保留；直接使用它们的调用方仍须负责准备取消后的实际收尾。初始输出订阅先于执行任务启动登记，避免多线程下快命令抢先产生输出。授权持有到实际放行结束，不贯穿整段用户执行；后续公开请求仍须重新鉴权，内部句柄不是新的公开凭据。

准备及等待登记共用一个绝对期限，并受原执行期限约束；零或不可表示的准备/收尾/重试时间拒绝。确认接受前丢弃 ticket、取消 commit 或期限耗尽会中止原 worker；接受后回复丢失保持执行结果未知，不取消或重做用户命令。准备失败/中止只有确认未 spawn 或原 child 实际 wait 成功才归还记录额度；wait 失败或观察超时报告 `CleanupUnknown`，同一管理任务以有限频率继续收尾，保留原 child/句柄及额度，不创建替代 worker。任务意外丢失时，已可能 spawn 的额度在该池内保守隔离；首次轮询前确定未 spawn 才能归还。不得重建池抹去未知责任。组件的 `Stopped` 只表示未创建或主 child 的实际退出，私有目录释放不构成故障文件系统清理保证；目录回收失败、阻塞系统调用、服务重启及整机预算仍需单独验收，最终停止责任归原 VM 生命周期。

`prepare_command_admitted` 另外接收可信准入方的原请求守卫与绝对期限，在新任务/worker 前拒绝已到期请求；准备和登记接受期限取原请求、准备上限与执行期限的最早值。守卫分别随准备管理任务和原票据持有：取消/失败后一直到真实准备收尾，排队/执行中的持久 PID 任务一直到闭包实际退出，不能因原 child 已退出而提前归还该请求额度。接受后守卫随原 worker 移交执行任务，实际放行观察或未放行中止结束后才释放；后台执行、wait、输出及未知进程责任仍归原独立命令记录，响应传输须由调用方另留同一守卫副本。原请求到期不替换已接受命令的执行期限；该低层接口不授予授权或选择 tag 规则；上层公开 Start 连接原鉴权和登记预约后调用它。

执行期限按原起点保存为绝对时刻，准备耗时和重连不重置。[共用 Connect 期限解析](../sandbox-guest-service/src/connect_timeout.rs)选择首个 connect-timeout-ms 字段，后续重复值不参与；空值视为未设置，正负号计入十字节界，畸形十进制或超界拒绝。固定 Start 的执行上下文仅对正数设置期限，未设置/空值/零/负数均不设置执行期限。它与外层 HTTP 上下文不同：wire 零/负数使请求立即到期，HTTP 准入仍须在命令效果前拒绝；SDK API 的零通常省略该头，不能把这三层语义混用。到期前未放行则中止原 worker；放行中/后到期解除输出等待，并只通过保留的 pidfd 尝试 KILL，记录信号成功/失败；真实 wait 后按上述规则关闭剩余输出，不能把信号回执代作退出。信号与输入/输出压力独立；断线、等待者取消和丢弃全部客户端句柄不取消命令任务，也不隐式关闭 stdin。执行期限不代替 HTTP 流期限，主进程终止不证明后代或 VM 停止。明确 exec 失败和放行诊断未知保持原错误；未知情况下可丢弃排空原管道并等待原进程，不能重执行或生成完整成功。真实 wait 持续失败时保留责任并有界频率重试，不凭错误释放容量。

订阅仅接收登记后的输出和结束结果，无完整历史重放。每订阅有独立条数/字节预算，慢订阅在已排队前缀后得到明确 `Lagged`，不会阻塞其他订阅、管道排空或期限；后续协议映射仍须 E01/E03 复核。输出块被消费方取走后，字节、订阅和记录额度仍保留到块实际释放，不能通过反复重连积累游离缓冲。Data 排在终局之前；已截断的订阅不能因后来 wait 成功而改成正常 End。记录额度覆盖管理任务、保留句柄/订阅/在途块，只有任务完成且这些引用全部释放才归还；终局登记的 TTL 及公开请求/编码/传输额度仍待接入，不把该计数当整机 RAM 上界，也不新增累计输出上限。

唯一管道/终端输入由管理记录持有，两种通道共用上述 `input_chunk_bytes` 内部写块预算，重叠写入/关闭明确拒绝且不排队；失败或取消可能已写前缀，不自动重放。终局到达时关闭空闲输入，正在写入的调用观察终局后中断并关闭，控制信号不等待输入锁。管理任务异常消失（包括首次轮询前被运行时丢弃）报告 `owner_lost`，该池原槽位永久保守占用；不把它当完成回执或任意重建池来清除未决责任。进程仍可能存活，最终停止责任继续归原 VM 生命周期。相应组件、正式入口与实机结果分别见验收清单，不将工程结果推广为证明验收。

