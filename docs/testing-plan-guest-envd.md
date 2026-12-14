# Rust 来宾守护进程（envd）验收（#311）

[文档目录](README.md) · [Stage1 验收清单](testing-plan.md) · [Rust 来宾合同](module-contracts-guest-envd.md)

> 本页为实验性 Rust envd（`sandbox-guest-*`）的独立验收范围，不进入 v0.3 控制面最小验证内核或当前默认 Go 门禁。

### 正式来宾服务的隔离重启组件

[Start 参数分配回归](../crates/guest/runtime/tests/protocol_argument_budget.rs)检查完整字段、参数边界、超额后的非法元素/重复字段/尾帧错误，以及独立 Linux 子进程中的五百万空参数。子进程将地址空间硬限设置为其原有映射加 64 MiB，输入仍低于原 16 MiB 正文限额；该限制是回归测试条件，不是产品内存预算。父测试实际调用并回收标为 ignored 的子入口。[服务组合](../crates/guest/service/src/command_requests/tests/start/argument_budget.rs)同时检查 identity/gzip、显式/默认账户的原拒绝顺序、不进入登记/准备，以及失败的最后所有者退出前请求额度不归还。以上不替代正式 daemon 压力、全服务内存峰值或 KVM 验收。

[环境合成回归](../crates/guest/service/src/execution/tests.rs)核对覆盖后的精确条数/UTF-8 字节边界，以及账户、目录和非法变量名的原拒绝顺序。[独立 Linux 内存回归](../crates/guest/runtime/tests/context_environment_budget.rs)预热原账户工作线程，在已构造超额环境之后限制额外地址空间，要求原公开上下文合成返回 ResourceExhausted 而不复制完整环境；父测试实际执行并回收 ignored 子入口。此测试不启动用户进程、不经过正文解码，地址空间限制不是请求额度或产品预算；正式 daemon 的环境解码及并发压力仍须独立验收。

[环境解码回归](../crates/guest/runtime/tests/protocol_environment_budget.rs)检查原合法请求等价、数量边界、分块边界前后及跨块转义键与未转义键的精确重复拒绝、超额后的非法字段/尾帧及参数拒绝优先；独立 Linux 子进程在原映射加 32 MiB 的地址空间条件下解码低于 16 MiB 正文的 120 万个唯一环境键。另用单 glibc arena、原映射加 64 MiB 的独立子进程对照需要兼容数字规范化的同规模输入，约束副本与键表的同时驻留；修复前该用例因分配失败退出。父测试实际执行并回收两种 ignored 子入口；这些是回归条件，不是产品预算。压缩组合另将重复键早于畸形值/尾部、字典顺序与输入顺序不同、多处重复及长转义键的原错误观察逐项对照，验证临时排序不能重排公开首个错误。完整 Start JSON 样例集另将紧凑路径与原路径逐项对照；固定 Go 全文入口还对全部案例启用零参数/环境额度，核对所有原失败及合法消息的不可执行标记分支；转义键内联/字节块边界、UTF-8 偏移、增长、换块及超单块完整键均覆盖，分块粒度不能成为新的公开输入限制。固定 Go 错误对照另追加多处重复、重复早于坏值/词法错误和跨块 token 位置样例；原有样例的编码/charset 组合保持，新增样例跑完整交叉组合。[服务组合](../crates/guest/service/src/command_requests/tests/start/environment_budget.rs)同时核对 identity/gzip、显式/默认账户、原 cwd/执行时限/非法变量名顺序、额度匹配、无登记/准备及失败最后所有者退出前不归还请求容量。这些检查不代替正式 daemon 的混合满额压力、错误诊断分配或全服务 E05 验收。

[键表示回归](../crates/guest/runtime/src/file_protocol/request_json/key_arena.rs)覆盖空/NUL/Unicode、UTF-16 surrogate pair、15/16 字节内联边界及跨表示的精确相等/排序，并限制键结构不得因优化而增大。内联阈值只是存储选择，不拒绝长键；长键仍按原规则解码。[原压缩观察回归](../crates/guest/service/src/command_requests/compression/tests.rs)比较超额环境伴随转义重复键、gzip 损坏和坏尾帧时的完整原错误观察；命令 JSON 的固定 Go 全文对照仍沿原入口显式执行。

[服务任务计数回归](../crates/guest/service/src/task_accounting/tests.rs)用明确屏障检查未轮询取消、排队阻塞取消、实际返回与 panic、等待者丢失、runtime 退出超时、不同时间峰值、多 runtime 共同计数，以及算术/毒化异常不可恢复成精确观察。返回值另有存活责任，不能因任务归零视为内存释放。[真实监听器组合](../crates/guest/service/tests/task_accounting.rs)在独立进程用原 Listener 和有限响应编码器检查排队期间的异步/阻塞同时计数、连接满额不新增任务及实际退出归零；[正式 CLI 拒绝](../crates/guest/service/tests/daemon.rs)同时核对退出报告、原阶段诊断及 PID 状态不变。它们纳入完整 Linux 基础检查，不执行 KVM 或满额业务压力；整服务预算、依赖库开销、命令/文件组合峰值和 E05 仍须独立实测，不能把这些计数回归记作全服务资源验收。

正式装配的任务压力验收按[模块合同](module-contracts.md)的原容量和同步析构重叠计算各类别及合计上界，保存精确源码、配置与二进制摘要。使用退出报告的同一 `total.peak`，逐类核对 `peak`，并要求 `exact=true`；不能相加不同时间的分项峰值。正常收尾另要求 live 归零及独立进程/文件清理；强杀、未知或仍存活任务保留原失败，不补造退出报告。工作负载应同时覆盖保留记录满额、普通/控制请求、文件 RPC/慢传输和取消后的排队工作，保持原期限与配额。环境解码还须覆盖压缩、数字规范化和接近正文限额才发现的重复键，原完整错误与后续合法请求均应保留。有限压力通过只支持已执行的组合，任务上界不代替整服务内存声明；daemon RSS 样本、worker/用户进程及整 VM 的观察范围分别报告。

公共网关的混合内存验收同时核对[模块合同](module-contracts.md)声明的整来宾和原 VMM 预算。使用同一候选的不可变模板、固定配置及原 SDK，先确认实际运行身份；按原登记容量同时保留大元数据终局和活跃命令，再叠加慢上传、慢下载与接近公开正文上限的未完成请求。填充并发、参数/标签大小、保留期限、文件长度和控制请求入口在运行前固定，不因失败降低压力或重放未知 Start。普通传输满额时要求原明确拒绝，仍有原控制容量时核对 CloseStdin 等实际控制请求及期限；Update 不属于公共网关预留控制入口。

该场景须核对部分上传的实际前缀、完整下载摘要、同一 daemon 身份、来宾及原 VMM OOM 计数、销毁前的内核 memory.peak，以及压力释放后的合法业务。daemon RSS 采样注明间隔与次数，不当作连续峰值；任务峰值来自独立的原计数器，不能从采样线程数推导。直接来宾入口的压缩/多请求诊断保留其独立环境和预算，不折算为公共网关等价负载。失败时先保存原错误及可取得的现场观察，随后按原身份销毁并独立核对进程、UID 范围、网络、磁盘、暂存目录及 cgroup；清理成功不能改写失败，后一轮通过也不能证明前一轮未知错误的根因。各项通过只支持已执行的工作负载，E01/E05 整体仍须对照完整验收清单复核。

[单写登记容量回归](../crates/guest/runtime/tests/preparation/registration_capacity_http.rs)用一个阻塞线程和明确屏障保留已取消但尚未执行完的 PID 登记工作，再通过原 CommandHttp 发起另一个 Start：检查明确 EOS 拒绝、无用户命令效果、原 registry/worker 收尾、最后响应字节占额，以及真实登记工作退出后的单次合法执行。拒绝编码另覆盖 identity/gzip 的精确预算、原期限和存储 Busy/WriteUnknown 不可误映射。[共享样例](../tests/compat/guest-service-contract.json)同时由真实 Rust 编排回归及固定同步/异步 SDK 错误解析检查读取；后者使用合成回环响应，不代替 SDK 经真实 VM 的组合。该分支修复不能仅因一次实机未复现就被认定为此前所有 502 的根因；同提交实机与原失败证据须分别保留。

[正式 daemon 重启检查](../tests/system/guest_daemon_restart.py)在新的 Linux x86_64 PID、网络和挂载命名空间中执行实际 `initialize/serve` 二进制与 worker，固定 MMDS 地址由隔离的受控服务提供；不改生产地址、监听器或处理器。固定 SDK 的同步/异步原 RPC 客户端分别保持一个真实命令，强杀原 daemon 后核对原 pidfd 仍存活且订阅没有伪造 End；重开原持久文件后，未初始化及错误令牌拒绝，重新初始化后旧 PID/tag 的 Connect、输入、关闭输入、信号和 resize 全部明确拒绝。新命令可复用 tag 正常结束而不接管旧进程；原进程只由测试的原 FIFO 释放并按 pidfd 等待。错误 VM 身份启动拒绝且原文件内容/inode 保持。测试进程本身必须为隔离空间的 root/PID 1，网络只含 lo，普通直接执行及 `-O` 均拒绝。失败收尾仅操作本轮捕获的 pidfd，PID 命名空间退出是未知后代的额外收尾边界。

原强杀场景要求没有退出报告；恢复后完成的新命令再经 SIGTERM 正常收尾，分别保存 initialize、serve 退出及错 VM 启动拒绝的精确任务报告。读取器拒绝缺失、超长、重复字段、未知类别、非整数、不一致峰值、仍存活或 `exact=false` 的观察；核对实际命令各类任务曾被计数。这只验证上述有限调用集的观察与任务退出，实际进程仍由原 pidfd 独立确认，不能用计数归零代替它。

这是正式入口的特权组件检查，**不代替真实 Firecracker MMDS、模板启动、中心/宿主网关、VM 寿命/销毁或 E04/E07 整体验收**。先构建同提交的 `sandproof-guest-service` 和 `sandproof-guest-worker`；在批准的隔离 Linux 测试机，使用 `tests/compat` 锁定 SDK 解释器运行下列入口，超时监督必须在命名空间外。配置样例只提供显式测试预算；脚本仅在自己的私有目录改路径、owner 及实际 worker 指纹，禁止把测试值作为生产默认值。输出包含实际二进制、脚本及配置摘要，结果必须与源码提交一同封存。

```sh
sudo timeout --signal=KILL 150 unshare --mount --net --pid --fork --kill-child --mount-proc \
  "$PWD/tests/compat/.venv/bin/python" "$PWD/tests/system/guest_daemon_restart.py" \
  --service "$PWD/target/debug/sandproof-guest-service" \
  --worker "$PWD/target/debug/sandproof-guest-worker" \
  --configuration "$PWD/sandbox-guest-service/src/daemon/tests/configuration.json"
```

### Rust envd 的组合验收（#311）

[原监督链的来宾阶段](../tests/system/envd_acceptance.py)复用同一中心/宿主、Redis、私有构建和不可变发布入口，不更改现役默认模板。固定支持清单和故障清单由[同一策略](../tools/envd_acceptance.py)维护；CI 接线和受控安装要求见[CI 环境](ci.md)。所有结果仍须在关联 PR 绑定实际提交、清单/配置/镜像摘要、原退出与精确残留；新增入口存在不等于已经实跑或 #311 可以关单。

复用原 Go/Rust 同步/异步对照和资源观察、单次大输入与内部块、PTY、命令/RPC/文件期限及文件权限场景，不删目录大小、原字节或错误断言。[故障片段](../tests/system/sdk_guest_faults.py)只在自己新建的 VM 注入：不消费 Start PID 即断开并核对一次性效果；真实 pidfd 绑定的 daemon 强制退出/原 init、原用户进程存活、旧 PID 拒绝、原持久位和会话递增；独立小 tmpfs 写满与部分文件；不读第一订阅时其他请求和生产者仍推进；跨原登记容量的有限回收与原 30 秒保留；连接/续期，以及 PID 文件丢失后无法服务但宿主仍到期清理。写满挂载仅在来宾内，不能改宿主全局磁盘或网络。重启测试由原受保护入口新建实例，通过停止原宿主后的收件审计核对全局到本地身份，仅将该实例原生 guest secret 对应的 init 负载写入同一来宾私有目录；保留模板默认用户、工作目录和创建环境覆盖，不重放启动命令。SDK 公共网关令牌不能代替原生凭据；不传中心/宿主或 CI 管理凭据。原 init 仅由来宾原生故障夹具调用，不新增公开初始化旁路。原探针期限包含准备阶段，失败仍输出有限场景、读结果错误类型及原实例清理记录，并保留首个失败和清理失败。

生命周期片段另通过原 SDK 在新的 Rust VM 执行 S03：使用镜像内 dpkg 离线安装受控的最小 Python 依赖，分别以 root/ubuntu 导入实际安装位置，并写入/回读包含非文本字节的 `/etc` 测试文件。随后才创建同模板的新 VM，核对包、模块及系统文件均未泄漏；原 daemon 身份保持。宿主入口按原模板缓存描述读取实际共享 rootfs，在整个调用集前后比较完整摘要与原 inode 身份，并检查对应宿主系统路径不存在。它不访问外部软件仓库、不安装宿主包、不减少原场景，也不把来宾文件 user 当作 DAC 边界；失败保留原结果，由原 VM/服务收尾处理，未知安装不重放。

各组均检查原 SQLite 终局和进程/网络/磁盘精确残留，服务名额及 cgroup 也须实际收尾。容量显式拒绝可在确认无效果并等待原保留期后发起新尝试，未知 Start/写入不重放。资源采样记录实际 RSS/峰值/线程及固定 PID 文件长度，并核对原 VM 和控制服务预算；有限观察不推出无限历史或整进程内存证明。强制 PID 数字回绕、任意故障交错和外部内核正确性不因该组变成已验证；原单元/故障点证据仍单独保留。

服务存储清单在扫描期间遇到已打开但被替换后解除链接的文件，必须记为未知，并等待原期限内的稳定观察；不能误记为永久硬链接违规，也不能把未知当作零占用或通过。硬链接、错误权限/归属及预算超额仍拒绝并保留失败。外层收尾失败也保存原场景、资源清理与有限采样诊断；诊断只含原根索引、固定错误分类、计数及已观察峰值，不含路径或内容，不能替代成功的最终存储清单。首个场景失败、资源/服务收尾失败和报告写入失败保持各自责任，不重置采样历史或回写旧运行成功。

工程交付按 #311 的每一验收项核对原始证据，而不是把一个组或绿色检查扩展成整单通过：

- E02 的组件证据来自完整 Linux 基础与固定 SDK 检查；确认相关用例实际执行，父测试调用的隔离 helper 与单独未运行的 ignored 用例分别记录。
- E03 保存固定同步/异步 SDK 的 Go/Rust 四端原调用、响应/事件/错误和最终比较；动态 PID 等只按预先冻结规则处理。`sdk_files` 在同一 SDK 模式比较，已批准 tag 等差异另列，不省略支持项或改写原字节。
- E04/E06/E07 将真实 Start 回执丢失、旧 PID/会话、daemon 重启、寿命/销毁和其他实例观察与原资源审计关联；组件的拒绝复用用例与真实 VM 故障各有范围，不用空 List 或停止信号代替原进程/VM 消失。
- E08 的受控安装先在同一候选完成监督器的原 DK、Rust 阶段和原题集链路，并按[CI 安装规则](ci.md)验证真实失败、取消及精确恢复。普通 CI、`--local-only` 安装预演和原 App 正式回写分别记录；预演不能冒充正式检查，也不能降低原题集或分支门槛。
- E09 核对 release/profile、安装载荷、实际启动与新不可变模板的同一身份，保留错版本/摘要和初始化失败的拒绝证据；旧模板保留/退休及默认别名政策只在[模块合同](module-contracts.md)维护。
- E10 在原权威文档同步能力、迁移与未证明边界，交付记录绑定源码/模板/宿主/依赖及成功、失败、退出和精确清理。结果进入 main 后才可按全部适用项关工程单；不能把 #101 的待证义务改写为外部正确性假设。

来宾监听器的[合并正文回归](../crates/guest/service/src/listener/tests/read_budget.rs)使用真实固定 HTTP 解析器和保持连接的确定性输入，不依赖 TCP 时序；核对原 16 KiB 读取边界及原上传帧检查。原版本可能交付 24 KiB 帧并触发断流/上游 502；必须保留失败断言，修复不能增大正文/块/期限。另核对等待和 I/O 错误不能变成成功 EOF。组件通过后仍须用同提交来宾产物在真实沙箱执行原 SDK 文件矩阵，不能用带诊断日志的一轮未复现代替原失败归因。

#311 的[固定 SDK 输入回归](../tests/system/sdk_guest_input_limits.py)读取实际安装的版本 3 配置及摘要，保持原内部写块数值，覆盖同步/异步、root/ubuntu：恰好写块、写块加一和 65,792 字节均以单次 SDK 调用成功，再保留多次调用传输同一二进制的检查，最终核对全部长度/摘要和原 PID/服务身份。它不替换或修改既有 `sdk_command_input.py`。原 HTTP 正文超限的写前拒绝、后续合法调用、一次性效果及容量归还继续由[真实 worker HTTP 回归](../crates/guest/runtime/tests/preparation/input_limit_http.rs)验收；不能把取消/超时算成精确预算拒绝。

[gzip 网关回归](../crates/shared/data-transport/src/tests/gzip.rs)覆盖压缩与展开双预算、零字节、精确边界/超限、坏头/CRC/截断、实际 HTTP 转发、最后字节副本背压及取消后真实工作退出再归还容量；原固定 SDK 的 `gzip=True` 进入实际网关组合检查。完整 KVM 仍运行原 `sdk_guest_compare.py`，要求新不可变 Rust 模板和固定 Go 模板分别通过同一调用集，保留失败与精确销毁/残留结果。组件、SDK 组合与实机结果分别记录，未执行不得标为通过。

对应组件回归检查[原工作门的有界健康采样](../crates/host/service/tests/driver.rs)、[无上传 EOF 的来宾断流](../crates/shared/data-transport/src/tunnel.rs)和[真实 worker 输入拒绝后的继续读写](../crates/guest/runtime/tests/preparation/input_limit_http.rs)。定点诊断先保留 503 与节点健康期限、原中心/宿主无载荷故障分类，不因单轮未复现就宣布旧故障已解决；不得延长有效期、增加测试容量或移除原检查。上述入口仍须按精确候选分别记录组件、SDK 和 KVM 实跑证据。

私有构建数据路由也输出原节点新鲜度拒绝的固定 `CenterNodeFreshness` 分类，仍返回 Busy；仅有通用 `CenterDataAuthorization` 不能直接断言是健康过期。实际 Redis 回归核对过期拒绝不修改权威状态、其他租户拒绝和原观察恢复后的同一路由，不自动重传失败上传或创建替代 VM。

公开卸载拒绝沿原 `center_wait` 的每进程 64 条预算记录固定类别：原内部传输错误、观察未就绪/过期、完整重放未命中及最终返回错误。每次同步卸载调用用 `u` 加单调序号关联原 Redis/服务错误，不记录用户、会话、凭据或请求正文。诊断不新增网络请求、不重试、不修改拒绝条件；没有分支记录不能据此认定根因。

原中心状态观察另保留有限的 `center_observation` 诊断：区分状态请求未取得回复、原回复被拒绝、取得合格回复时旧健康期限已经过去。只记录本轮节点序号、原调用前后及宿主观察时间、旧期限和原时间策略，不输出节点字符串、路径、凭据、错误正文或模板数据。每个中心进程至多尝试写入 64 条，每条少于 512 字节，最后一条标明 `remaining=0`；写入失败也消耗名额且不重试。记录来自原调用及既有时间值，不新增状态请求、不改变准入、期限或权威提交；取得合格回复不等于后续提交成功。缺日志也可能是限额已用尽，不能当作健康或请求成功证据。

中心健康/生命周期后台轮次按“本轮开始时刻 + 原扫描间隔”等待，原调用耗时计入间隔；慢轮次结束后不再额外等待整段间隔。仍只有原 Background 许可和一个实际阻塞工作，错过的轮次不积压、不重放，下一次短轮次恢复原间隔；关闭请求等待实际在途工作退出且优先于已到期的下一轮。[可推进时钟回归](../crates/center/server/src/runtime.rs)用屏障控制 1 秒/6 秒实际阻塞任务在原 2 秒间隔下的调度，并检查许可保持、无追赶队列和关闭收尾。健康窗口、状态请求期限、节点接受/过期判据及 Material 后台调度保持原值；本修正减少额外调度空档，不保证长于健康窗口的状态调用可用，也不代替实机成功与清理证据。

使用隔离 Linux x86_64 主机，KVM API 12、cgroup v2、固定工具及镜像摘要；通用配置见[示例](../tests/system/host.example.json)，真实地址、SSH 名称和凭据在仓库外提供。使用 root 私有目录、独占 UID/网络范围、空且已委派的 cgroup 父组；不能修改共享祖先或全局网络来让测试通过。确需全局变更须先获批准并恢复原值。

先运行[宿主预检](../tools/check_kvm_host.py)，它只验证环境，不能代替产品测试。系统脚本参数以各自 `--help` 为准，不复制某台机器的绝对路径。新建私有 Git 检出与构建使用 `umask 077`；受保护可执行文件及祖先不能被组或其他用户写入。环境拒绝须修正执行环境，不能降低身份检查。

所有带断言的执行入口必须在 `-O`、`-OO` 或 `PYTHONOPTIMIZE` 下于资源创建前拒绝；[统一守卫](../tests/system/_assertions_required.py)也要绑定源码摘要。C02 的只读安全导出可例外，但不得借导出模式恢复或清理资源。

#311 的候选来宾可沿[原同步/异步 SDK 数据入口](../tests/system/sdk_data_contract.py)显式传入 `--template`；Rust 身份核对还须同时提供 `--guest-release`、`--guest-manifest-sha256`、`--guest-configuration`、`--guest-configuration-sha256`，对应已审核的原 release 目录、独立 manifest pin、实际安装配置及其独立 pin。缺项或材料失配在创建 VM 前拒绝；选定模板须已由原受保护流程发布，脚本不创建模板或改别名。两个 SDK 模式仍经原中心/宿主网关创建、连接与销毁自己的实例，原 root/非 root 调用集和撤销后令牌检查不变。该选项用于获准的隔离实机验收，不纳入普通 CI 的 VM 执行。

[运行身份观察](../tools/guest_probe.py)在调用集前后通过原已鉴权命令执行只读 Python 观察：核对 `/opt/sandproof` 中服务、worker、配置、manifest 的有限长度/摘要及同一 inode，持有 `/proc/PID` 目录 FD 核对实际 `exe`、原 `serve --config` argv、start_ticks，以及该进程持有的 `0.0.0.0:49983` 监听 socket。文件正确但实际运行 Go/其他程序、监听者缺失/不唯一、参数/可执行 inode/进程或 socket 变化均不能通过；不靠服务自报版本或安装文件存在推断正在运行。观察程序不创建服务/PID 状态、不安装或发送信号，使用固定 `/usr/bin/python3 -I`，要求候选测试模板在该路径具备 Python 3、root 观察 `/proc` 的能力及原命令预算；每次 20 秒，程序材料最多 24 KiB、回复最多 4 KiB、进程及候选 FD 扫描分别最多 4096，文件按原产物上限以 64 KiB 块读取。这些是验收观察边界，不是生产资源默认值或任意调度保证。

该观察已接入上述组合入口；实际 VM 结果须绑定该次原报告及精确候选。[私有文件/proc 夹具](../tools/tests/test_guest_probe.py)核对摘要/权限/链接、路径替换、读取到的异常字节及读取前后可观察的元数据变化、错可执行文件、同字节不同 inode、错监听与重复进程、观察中身份变化及有限解析；[固定 SDK 编排检查](../tests/compat/test_guest_observation.py)使用受控 SDK 操作验证双模式候选选择、调用前后观察、无重放、拒绝后的原实例销毁及旧默认报告不变，不执行真实 create 或 KVM。原 C02 不传这些新选项，也不会导入或执行该可选观察程序；默认 base 调用及严格报告接受范围保持不变，可选 Rust 报告不能代替其精确资源审计或发布回执。来宾 root、内核和可信安装仍是工程观察前提。散列与前后 stat 检查不是原子快照，不能保证发现时间戳粒度内发生在已读区间的全部同大小改写；夹具用明确不同的 mtime 建立读取后元数据变化，不以快速写入必定改变时间戳为前提。同字节回滚、恶意来宾伪造回复、完整 SDK 双端对照、真实 MMDS/服务重启及 E06/E07/E09 仍须分别验收。

原数据入口的后台重连和 kill/wait 现共用 KnownCommand 收尾：原 Start 返回后立即登记，错误 Connect 回复只关闭订阅，失败信号仅发给原已知且未观察到终局的 PID；已尝试 kill 后不重发。重连 wait 的完整 stdout/stderr/exit_code/error 和一次性标记均须匹配；公开 wait 已给出终局后，即使这些验证失败也不补 kill。所有取得的订阅各关闭一次，保留原异常和关闭异常。原命令、Start/Connect 的 30 秒期限、异步 ready 的 15 秒界、VM 数量与寿命和报告字段保持，显式 kill/失败收尾使用 15 秒请求期限；未知进程结果仍依赖原 VM 销毁及独立资源审计，不以断开订阅证明进程退出。[数据收尾回归](../tests/compat/test_data_probe_cleanup.py)使用固定同步/异步 SDK 的原 Commands/句柄消费预定 RPC 事件，覆盖正常收尾、未知 Start/Connect/释放命令/kill、错误 PID、缺 End、结束后输出/标记失败及关闭异常，不执行 envd 或 VM。该修复改变 C02 数据探针源码及收尾请求，原批准摘要和旧实机回执不能覆盖修改后的候选，须沿原监督器重新审核和实测；报告接受范围与发布门槛不放宽。

同一工具的 `resource_command(expected, daemon)` / `resource_receipt(result, expected, daemon)` 可在已获原身份回执之后只读采样；Rust 的 expected 沿四项产物 pin，Go 为 `{'fixed_go': pinned_file}`，daemon 必须是此前原回执的 PID/start_ticks/socket_inode。调用方仍使用原 SDK 的 root 命令和 20 秒期限，新增 API 不自动插入原 C02 或双端调用集。采样前后重新验证完整安装/实际进程身份；持有原 proc 目录 FD，检查原身份、argv、exe 和监听未变，拒绝重启后新进程或同号替代。记录 `smaps_rollup` 的 RSS、status 中单列的 VmHWM、线程数、FD 条目数及读取耗时；proc 文件各一次最多 16 KiB 加 EOF 核对，FD 扫描与线程材料各至多 4096，shell 引号展开后的命令另外限制 32 KiB，原 24 KiB 程序和 4 KiB 回复界保持。缺字段、重复字段、错误单位、溢出、链接、超界及身份改变均拒绝，不降级到 VmRSS/statm。

这些读数不是同一时刻的原子资源快照。[Linux proc 文档](https://www.kernel.org/doc/html/v6.12/filesystems/proc.html)说明 RSS 快速统计有精度限制，smaps 类观察扫描实际页表；[Linux man-pages](https://www.man7.org/linux/man-pages/man5/proc_pid_status.5.html)另将 VmHWM 标为不精确。因此报告将其命名为 `reported_peak_rss_bytes`，不能据它证明精确内存峰值；线程/FD 只有当前采样，没有全时段峰值，亦不包含 worker、用户进程、内核缓冲或整 VM。采样本身经来宾命令执行，会增加工作；压力判据仍须单独配置并记录影响，不把观察器上限当产品预算。私有夹具回归核对原目标、异常 proc 材料、采样中身份替换、严格回执和优化模式拒绝；独立 Linux procfs 用例读取当前测试进程的真实 status/smaps_rollup，由完整 Linux 基础检查执行。实际候选 VM 的有限采样在组合报告中保留；它仍不是完整压力矩阵，不能单独据此勾选 E05。

#496 的身份观察编排已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38791264714) 通过：源 386e3ebb6584f941f19d747937474e071b67e0d7、checkout 5f864540c204b03ac8ea3cf379267f336b3c68e4；固定 SDK 89 项、封存 Redis 与四项 CI 全部成功。该回执不表示真实 VM 中的身份观察已经执行。

[同输入双端数据探针](../tests/system/sdk_guest_compare.py)在同一固定 SDK 2.51.0 的同步/异步模式下，各创建固定 Go 与 Rust 候选两台独立 VM。必须显式传入 `--go-template` 和上述完整 Rust 候选参数；同一实例 API/网关、用户、临时路径、未知账户名、输入字节及超时计划只生成一次，复用[原命令/文件样例](../tests/compat/sdk_data_samples.py)。两端分别核对调用前后的实际 daemon 身份；Go 限定[固定 base 输入](../tests/system/base-inputs.json)的二进制摘要/长度、`/usr/local/bin/envd -verbose`、root/0755、原 exe inode/start_ticks/监听 socket，源码须匹配原 runtime 锁。它不接受其他安装路径、不同摘要的同版本文件或 generic Go 模板作为这个基线，Rust 继续使用四项原产物 pin。

本入口的预定比较规则：逐项比较实际 SDK 调用参数、返回值、错误的准确类型/文本及非零退出字段；stdout/stderr 分别保持回调内顺序，原分块仍记录，比较时只拼接各自通道；文件流比较完整字节，同时记录块长度。ListDir 保持原词法深度优先顺序，不排序、不丢目录属性，并拒绝重复路径；文件和目录的实际 mtime 在读取前统一设置为 1700000000 秒并校验，返回的时间、大小、模式、归属及 metadata 均保留。JSON 比较区分布尔与整数。路径、错误和时间字段保持原样；后台命令、PTY 与 List 的 PID 采用下述按原 Start 验证的显式字段规则；仅 PTY 测试程序的 FIFO 身份结果按后述严格规则处理，其他前台结果不做 PID 替换。daemon 运行身份放在独立证据中，不作为跨 VM 相等字段。此规则与样例在首次获准实跑前供技术复核，不据本地替身成绩冻结完整 E03。

该片段覆盖 root/ubuntu 的前台命令、cwd/环境、非零退出、缺失 cwd/账户错误，以及目录创建/重复创建、原批次上传、gzip 覆盖、普通/流式二进制和零字节下载、属性/递归列表、移动/删除及缺失文件错误；最后检查合法命令仍可执行。前台案例命令执行及文件请求各 15 秒、身份观察命令执行 20 秒、原 SDK 请求默认 30 秒、每台 VM 300 秒；命令回调与下载各限制本测试输入的 128 KiB 观察材料，不改变产品输出上限。创建结果未知只记录该原尝试，不重试或补造实例身份；失败报告保留已经取得的两端结果、尚未完成的调用和已知 VM 的销毁确认，全部已知实例各尝试一次收尾并保留原错误与所有收尾错误。SDK 销毁确认不代替宿主物理资源审计，未知创建也不能因已知 VM 销毁而消失。

[双端探针回归](../tests/compat/test_guest_compare.py)核对输入/输出/错误/类型/列表顺序变化不能通过、分块差异不改变内容、超限与截断不能成为完整结果、部分证据与未知创建不重试、前后身份变化拒绝和所有已知 VM 收尾。原固定同步/异步 SDK 另通过既有合成回环服务实际执行记录器的回调、非零退出、文件流及错误解析；其余编排使用受控 SDK 操作，不启动产品 VM。该前台/文件片段与下述 List 等扩展共用双端入口，实际 Go/Rust VM 结果按上述组合验收记录；这些组件回归不能代替完整故障/资源矩阵、正式服务重启或完整 E03/E06。C02 固定监督调用集与发布门槛保持原样。

#503 的前台/文件双端探针编排已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38807809473) 通过：源 4eeba251b499ce2c643fc0cc31a81aea75e779d2、checkout bdf96feec3f0f443bcb74bfa209d25bd93554cda；固定 SDK 121 项、封存 Redis 与四项 CI 成功。它不包含以下后续后台扩展，也不表示已执行产品 VM 对照。

[后台双端片段](../tests/system/sdk_background_compare.py)复用同一个入口、实例和输入计划，分别对 root/ubuntu 运行空输入 EOF/正常退出、文本和全部 byte 输入/断线原 PID 重连/退出 17，以及输入等待中的 SIGKILL。案例目录由原用户创建，原命令独占写入一次性标记并通过 FIFO 发出 ready，再放行控制请求；不靠 sleep 猜测命令是否已执行。同步模式在原 handle.wait 消费回调，异步模式在原 run/connect 注册回调；逐通道比较实际回调和完整终局，原 CommandExitException 的类型、文本、字段均保留。关闭 stdin 仅执行一次，保留终局 Connect 必须仍是原 PID 且不重放输出；随后读取一次性标记。Start/活跃 Connect 的流期限为 60 秒，保留终局 Connect 为 20 秒，控制/文件请求 15 秒，VM 仍为 300 秒。该片段不调用 List，也不把 End 解释为 List 已同步删除；固定 Go 的 End 发送先于 OnExit 移除/保留操作。

后台 PID 的预定比较规则限定为每个案例唯一原 Start 返回的正整数 PID：执行时先验证每个 Connect 返回值，控制请求只使用已知原值；原报告保存 Start/Connect、句柄、订阅和控制参数中的全部数字。比较副本只将该案例顶层 PID、Start/Connect 的 result.pid、Connect/SendStdin/CloseStdin/Kill 的第一个参数、句柄操作的 handle_pid、订阅的 pid 替换为同一个逻辑引用，且每项必须先与该端原 Start PID 严格相等。布尔 PID、错误引用、缺失终局、重复 Start 或未完成调用均拒绝；stdout/stderr、错误文本、命令字符串、文件内容、其他数字和元数据不按 PID 搜索或替换。各订阅的回调只合并同一通道分块。此规则仍须随入口在真实执行前技术复核，不能据局部回归冻结完整 E03。

后台失败保留部分调用与订阅；未知 Start 不补造 PID，不重试 Start。错误 Connect PID 只用于关闭返回的订阅，失败信号只发向原已知 PID；Kill 或 disconnect 的未知回执不重复发送。所有已知句柄逐个收尾，保留原失败及全部收尾错误，外层仍销毁已知 VM。[后台回归](../tests/compat/test_background_compare.py)使用原固定同步/异步 Commands/CommandHandle 和受控 RPC 事件核对上述步骤、输入字节、错误 PID、输出损坏、缺 End、历史重放及未知结果；setup/FIFO 读者在该夹具中受控返回。另在真实私有子进程运行同一完整命令程序，实查 FIFO 屏障、空/二进制 stdin、真实退出和 kill 后 wait；不读取宿主 shell profile、不切换身份、不执行 envd。共享[记录器](../tests/system/sdk_observations.py)继续接受原前台/文件回归。该扩展已接入真实 Go/Rust 双端入口，实机结果须绑定原报告；上述组件回归不能代替进程树、完整 E04 或 KVM 验收。

[多订阅双端片段](../tests/system/sdk_subscriber_compare.py)在同一入口、实例和输入计划上，为 root/ubuntu 分别建立原 Start 与两个同 PID Connect，共四个命令案例；候选配置须容纳每命令至少三个同时存在的订阅。三个 Start 事件均返回后，通过原 FIFO 确认程序已执行，再分别断开原 Start 或一个 Connect，送入既有文本/二进制并关闭 stdin；余下两条订阅须各自获得完整 stdout/stderr 和退出 0/17 的同一终局。输出很短并在 stdin EOF 后产生，等待者顺序消费；本场景不声称测试慢消费者压力或没有订阅时的输出竞争。随后原 PID 的 late Connect 只返回终局，一次性标记仍须为 once。固定 Go 的 [Connect](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/connect.go)在发送 Start 前分别 Fork Data/End，原 [multiplex](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/handler/multiplex.go)独立取消订阅；这仅是场景依据，尚无真实服务执行回执。

多订阅报告保留原数字 PID、每次调用、各订阅回调、断开对象和部分失败。比较副本沿用上述显式 PID 引用/同通道分块规则，每案要求一个原 Start、三个 Connect 和四个具名订阅，不归一化输出/异常/输入中的数字。共用原 KnownCommand 在实际 End 到达后即标记结束，后续验证失败不补 kill；未知 Start 不认领，错 PID 的返回订阅只关闭，未知信号/关闭均不重试，原异常和全部收尾失败共同保留。[订阅回归](../tests/compat/test_subscriber_compare.py)使用固定同步/异步 SDK 及受控 RPC，覆盖两种断开位置、共享输出/终局、缺 End、历史重放、错误 PID、相反终局类别、未知 Start、第二次 Connect 失败/取消及多重收尾失败；已有私有程序回归继续执行同一 FIFO/stdin 程序。实际 Go/Rust 的广播与订阅回收、真实四 VM 对照、完整 E03/E04/E05 和 KVM 尚待执行，C02 固定监督调用集未改。

双端编排在每种 SDK 模式内，先完成一侧的全部调用、资源采样和最后身份/环境观察，再确认销毁该实例，随后创建另一侧；后续比较使用保留的原完整记录。已完成的实例不等待另一侧执行而继续消耗原 300 秒寿命，不增大寿命、探针期限或 VM 数量。提前销毁只尝试一次，回执拒绝/未知时保留原身份与 `early_destroy_acknowledged=false`、停止后续创建且整轮失败；已销毁的身份仍参与重复 ID 检查。其余已知实例仍按原路径收尾，比较和收尾的双重错误共同保留，SDK 确认不替代宿主物理审计。[编排回归](../tests/compat/test_guest_compare.py)用显式寿命时钟核对各侧 180 秒工作仍在原 300 秒内完成及销毁，不依赖随机等待；组件通过不表示整轮 KVM 已通过。

双端入口的可选 `--observe-resources` 将[有限资源采样](../tests/system/sdk_resource_observations.py)接到同一四 VM 计划，默认关闭。每台 VM 固定 14 次：调用集之前、root/ubuntu 各两种多订阅场景的 subscribed/detached/terminal 三阶段，以及命令与文件调用集之后；共 56 次观察命令，不增加 VM 或后台采样循环。subscribed 位于三条原 Start 事件及 FIFO ready 之后，detached 位于唯一选定订阅断开之后且尚未送输入，terminal 位于原终局、late Connect 和 once 标记核对之后。每阶段仅调用一次原 SDK root 命令，执行/请求期限均 20 秒，stdout 回调按 4 KiB 拒绝超额、stderr 拒绝非空，还须实际 End 和严格资源回执，不能用完整 JSON 替代 SDK 完成。观察命令摘要、阶段、部分失败、宿主请求等待耗时及原回执放在各 VM 的独立 resources 证据中；原命令/文件比较不丢字段，资源读数不跨 VM 判等，`budget_verdict` 固定为 `not_evaluated`。

阶段乱序、重复、并发或前次失败后继续均在额外 RPC 前拒绝；缺任何阶段不能完成采样。失败/取消不重试，保留未完成阶段及原错误类型，继续原已知命令/订阅与 VM 收尾；已经观察实际 End 后的采样失败不补发 kill，未知 Start 不认领。宿主等待耗时不证明被取消的同步底层调用已经退出。候选需另留观察命令的请求/进程/元数据容量，采样仍消耗原 60 秒多订阅期限和 300 秒实例寿命，不自动增大产品预算或刷新原期限。固定同步/异步 SDK 回环检查核对 14 次准确调用、超额/stderr/错身份/缺 End、失败无重试；受控 RPC 检查三个采样点的真实订阅状态及终局前后收尾，四 VM 编排夹具核对同一身份、默认调用集不变和采样/销毁双重失败保留。该选项的真实 Go/Rust VM 采样按上述组合报告记录；这些有限采样不测试大输出、慢消费者或完整峰值/压力矩阵，也不改变 E05 的通过判据。 多订阅案例同时保留三个普通订阅，并用第四个普通请求读取 FIFO 或采样；后续 List 案例保留三个 Start 和一个 Connect，再发起第五个普通 List 请求。因此完整调用集每 VM 至少需要五个普通名额加原控制保留。共同 registry 夹具默认仍为总数 4、控制保留 1；操作者可在新建测试部署前显式选择 `runtime_transfers_per_vm=6`，全局 8、构建池 4、控制保留 1 及其他物理/期限预算不变。选项仅接受包含控制保留且不超过原全局 8 的整数，不在 429 后自动扩容或改写原配置。默认小容量的拒绝结果与新配置的对照必须分别记录，不能将后者记作原容量通过。

后台双端探针与独立 [PTY 探针](../tests/system/sdk_pty.py)均将“原 SDK 已返回真实终局”与“终局符合案例预期”分开判断：收到 CommandResult 或 CommandExitException 后即记录已结束，再核对成功/非零类别、退出码、error 与输出。实际终局不符合预期仍失败并保留实际结果/诊断，只关闭原订阅，不再补发 kill；缺 End、流截断或等待失败仍属于结果未知，按原已知 PID 进行一次收尾。对应[后台回归](../tests/compat/test_background_compare.py)与[PTY 回归](../tests/compat/test_pty_probe.py)以原固定同步/异步 SDK 注入相反退出类别和错误字段，旧代码分别复现 4/8 个失败分支，修正后全部通过；另检查缺 End 时原收尾仍执行。这是探针失败处理修正，不改变生产进程终止语义、End 所代表的主进程范围或物理资源审计要求。

#504 的后台双端编排已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38825340099) 通过：源 a216e3b6c8b0f2d214641325151b53a5f6688cf9、checkout 752d92c3057036fa4eb3b9f8ab1a0824e467d0b4；新增 8 项后台回归、固定 SDK 129 项、封存 Redis 与四项 CI 成功。它不包含以下后续 PTY 扩展，也不表示产品 VM 双端验收通过。

[PTY 双端片段](../tests/system/sdk_pty_compare.py)复用同一输入计划和固定 SDK 的原 Pty/CommandHandle，对 root/ubuntu 分别检查直接退出、断线原 PID 重连后退出 17，以及输入等待中的 SIGKILL。通过 root 的原命令查询所选账户 UID；使用同一私有目录、上传程序、短 bootstrap、环境值和全部 byte 载荷，检查实际 PID/UID/cwd/环境/三个 tty 描述符、初始尺寸和 resize；重连案例保留 65536 偏移的 uint16 尺寸窄化检查。结束后原 PID Connect 只返回同一终局，不得重放数据，一次性标记必须仍只有一次执行。每次 SDK 调用、结果/错误与原始 PTY 字节分块均保存，含失败前的部分观察。

双端工作目录统一位于 `/var/tmp`：两个固定测试模板的 `/tmp` 分别可能是内存文件系统与 ext4，目录的真实大小不能直接混比。最小镜像缺失 `/var/tmp` 时，初始化只创建这个测试父目录；不覆盖、替换或改权限修复已有目录。每台新 VM 读取实际 mountinfo 与 statvfs，要求工作父目录确实位于 ext4，并记录挂载点、块/片段大小、名称上限及目录权限；两端和同步/异步模式均须一致。初始化只在本轮 VM 中设置共同主机名 `sandproof-paired`，不修改模板、envd 或系统资源限制；全部案例后再次只读核对同一环境，变化即失败，不修复或重放初始化。目录大小、mtime、完整 PTY 前缀及其主机名仍保留并逐字段比较，不能改写返回值来消除差异。原不同环境的失败证据与统一环境后的验收分别记录。

共用来宾程序新增可选 report_ready：写好一次性标记并进入 raw 模式后，先向 PTY 写固定的 NUL 分隔 ready 标记，再写 FIFO 中的完整身份 JSON；旧独立 PTY 探针不启用此选项，原行为保持。同步 SDK 通过公开迭代接口消费到该字节标记，后续 wait 继续原事件流；异步 SDK 使用原 on_data 回调并等待标记，最长 20 秒。同步读取受原 60 秒流期限限制。只有已观察标记才启动 FIFO 读者，FIFO 身份完整匹配后才断线、调整窗口或发送载荷；不用 sleep 猜测启动时序。所有启动提示与命令回显原字节都保留并精确比较；不忽略未知前缀，不为模板登录配置、hostname 或任意输出差异设置宽松替换。

双端 PTY 在原 Start 后先读取固定来宾 Bash 的提示符终止字节（root 为 `# `，ubuntu 为 `$ `），再发送原 bootstrap；仅收到 PID 不等于 shell 已读取输入。提示符和程序 ready 共用原 20 秒观察期限，原 60 秒 PTY 期限、VM 寿命、参数和输入字节不变。两端所有启动输出、回显和分块仍进入原记录与逐字比较，不删除重复前缀来消除差异。实际私有 PTY 回归用启动前已发生的行规程回显控制交错，核对早写回显两次、等待提示符后一次；固定 SDK 回归核对分块提示符、未就绪不得发送、早期 EOF、期限拒绝及原 PID 收尾。这些组件证据不替代修改后候选的完整实机对照。

PTY 的预定 PID 规则只处理已严格匹配原 Start 的顶层/句柄/订阅 PID、Pty 控制参数、Start/Connect 的 result.pid，以及测试程序 FIFO JSON 和最终二进制帧中 ready.pid。FIFO stdout 必须逐字节等于该上传程序的规范 JSON 加换行；二进制帧必须完整匹配 NUL 头、准确长度、规范 JSON、窗口值及原载荷。验证后仅在比较副本中重建这个确定的 PID 字段及由其位数决定的帧长度，原 JSON/帧字节仍留在证据中；不接受重复 JSON 键、额外空白、替代编码、截断或多余内容。所有其他输入、UID/环境/尺寸、错误文本、startup 前缀和载荷保持精确相等；只合并回调分块。未知 Start/信号/disconnect 不重放，错误 Connect 仅关闭该订阅，失败收尾只控制原 PID，并汇总原错误与所有收尾错误。它不调用全局 List，也不把 End 当成同步列表移除或整棵进程树停止。

[PTY 对照回归](../tests/compat/test_pty_compare.py)通过原固定同步/异步 SDK 和受控 RPC 事件检查相同步骤、不同位数原 PID、启动前缀、分块、窗口、输入、真实 SDK 终局解析、错误重连/ready 身份、坏帧/历史重放、未知回执与部分收尾失败；setup/文件/身份读者在该夹具中受控返回。原[真实私有 PTY 检查](../tests/compat/test_pty_probe.py)另同时运行旧模式和可选 ready 模式的同一上传程序，检查完整字节、规范帧、resize、退出和 kill/wait；不读取宿主 profile、不执行 envd 或用户切换。此扩展已接入双端实机入口，实际结果与上述组件回归分别记录；它们不能代替完整故障/期限/资源矩阵。比较规则的技术复核与精确 KVM 验收仍须独立记录，C02 固定调用集和发布门槛未改。

#505 的 PTY 双端编排已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38827811936) 通过：源 927b13d8ceb654b3b127db4d575ba151d2180c02、checkout e7de93b1853a5f3d51fbcf863a3db3fc0be7e50d；新增 10 项 PTY 对照回归、原真实私有 PTY 检查、固定 SDK 139 项、封存 Redis与四项 CI 成功。这不包含以下文件扩展，也不表示已执行 Go/Rust 产品 VM。

[文件双端片段](../tests/system/sdk_file_compare.py)沿用同一实例、用户、路径和 mtime 计划，对比 root/ubuntu 的相对路径与 `~/` 主目录、文件归属、未知用户、缺失路径、文件/目录类型错误、不支持的 `~user` 写入和拒绝后的合法调用。私有目录案例明确核对 ubuntu 命令不能遍历 root/0700 目录，但指定 ubuntu 的文件 API 仍可读、列举、覆盖并改变文件归属；新建子目录不改变父目录归属。它检验固定 envd 的文件行为，不承诺来宾用户 DAC 隔离。实际 mtime 在属性检查前用 root 命令设置，路径、权限、归属、大小、时间和 metadata 仍完整比较；未把返回的时间字段直接改成常量。

同一调用集的 multipart 部分失败继续参加 Go/Rust 及同步/异步的严格对照：中间项为已有目录，首项完整保留，后项必须不存在。octet-stream 使用原 SDK 的 bytes 输入及显式模式，每项保留 15 秒 HTTP 请求期限；不用会省略客户端期限的 IO 对象。固定同步 SDK 顺序发送，异步 SDK 并发发送，因此报告单列 `sdk_files`，在每种 SDK 模式内逐项比较 Go/Rust，不能将两个 SDK 的部分失败结果强制相等。输入、原异常类型/文本、最终文件字节及所有属性仍精确比较，原共同调用集仍做跨 SDK 对照。

octet 异常之后不重发整批，只查询原路径。同步确认首项，异步确认首/末两项的完整内容与所选用户归属；最终再读取全部预期文件和错误目录，并核对顺序模式的末项缺失。观察最多 15 秒、128 轮，每次读取使用剩余期限；首次可见后消失、大小回退/超长、非文件、错误字节、超时或观察次数耗尽都不能通过。观察中的调用/结果/错误原样留在 `settlement.calls`，失败保留部分记录。比较前重新验证这份记录的路径、方法、错误类别、单调大小、请求期限、最终归属与完整字节；这些有限只读采样的次数、时点、缺失错误文本和瞬时属性单独留作证据，不作为两台 VM 必须同速完成的相等字段。该排除仅适用于 `settlement.calls`；场景中的错误、输入和最终快照没有此排除。文件状态完整不证明并发 HTTP 请求均已收到回执、请求资源已释放或数据已持久化。

[文件对照回归](../tests/compat/test_file_compare.py)通过固定同步/异步 SDK 的真实回环 HTTP 检查 multipart 原顺序与错误解析、同步 octet 遇错停止，以及屏障控制下异步错误先返回、其他原上传仍待完成。另用受控文件结果和可推进时钟检查消失/回退/错内容/期限、完整证据与比较排除范围；私有目录的错误身份或初始归属必须在覆盖前失败。[入口编排回归](../tests/compat/test_guest_compare.py)检查四台实例复用计划、各模式 Go/Rust 文件结果失配拒绝、未完成文件观察保留及原实例收尾。回环夹具不实现业务文件系统；这些测试不证明来宾权限、真实磁盘行为、生产网关或跨 VM 隔离。该扩展及下述 List 场景共用真实 Go/Rust 双端入口，实机结果按上述组合验收记录；完整故障/资源矩阵、服务重启及 E03/E06/E07 须分别核对，不能从组件通过推断，比较规则的技术复核也须独立记录。

#506 的文件双端编排已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38831403800) 通过：源 e07d2c0cedc7a91482249f44e69bd1ae3fbfdf5b、checkout f3ddcced9cedb92ca85fe69db27d2b9a494af51e；新增 12 项文件回归、2 项编排回归、固定 SDK 153 项、原 Linux SDK/Rust 组合、封存 Redis 与四项 CI 成功。它不包含后续 List 或终局收尾修正，也不代表 Go/Rust 产品 VM 对照。

[完整 List 双端片段](../tests/system/sdk_list_compare.py)在原实例中同时保持 root/ubuntu 两个普通命令和一个 ubuntu PTY，读取完整列表，增加同一 ubuntu PID 的订阅后再次检查列表没有增加条目。随后依次检查 PTY SIGKILL、root 正常退出、ubuntu 退出 17；每次移除后及保留终局 Connect 后，仍核对全部存活项和全部字段，最后要求空表。记录每次原 Start/Connect 的 PID、输入与回调分块，保留终局不重放输出；一次性文件检查程序仅执行一次。不使用 tag 启动或仲裁，此处 tag 必须保留原 None，不能用空字符串代替；已批准的确定性 tag 规则不改变本片段的无 tag 调用范围。

原程序独占创建案例标记，然后通过 stdout/PTY 发出 NUL 分隔的 ready 字节，再等待一个明确的输入字节。同步 SDK 使用公开迭代接口消费到标记，后续 wait 继续原事件流；异步 SDK 等待原回调，最长 20 秒。PTY bootstrap 保持在 512 字节以内并进入 raw 模式。取得全部 ready 后才观察活跃列表；没有依赖 sleep 判断进程已经启动。原 Start 和活跃 Connect 流期限为 60 秒、保留终局 Connect 为 20 秒、普通请求为 15 秒；所有输出（包括 PTY 启动提示/回显）保持原字节并比较。未知 Start/输入/信号/disconnect 不重发；只向已知原 PID 发失败收尾信号，收到真实 End 后即使退出类别或字段错误也不追加 kill。所有返回的订阅都各尝试一次关闭，原失败和全部收尾错误共同保存。

固定 Go 的 [List](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/list.go)遍历[原 sync.Map 包装](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/utils/map.go)，没有顺序保证。预定比较规则先检查每个 PID 是唯一原 Start 的正整数引用，整个回复恰好包含全部预期存活项；未知、额外、重复或缺失 PID 均失败，cmd/args/envs/cwd/tag 按固定 SDK 的原公开输入逐字段严格核对。仅比较副本的这些已核实 PID 引用转换为 root/ubuntu/pty 三个逻辑名称，并按逻辑名称排列列表；原顺序与数值仍保存在报告。命令参数、环境中类似 PID 的数字、输出、错误文本和其他字段不搜索替换。初始 cwd 缺省与显式路径、空 env 与 PTY SDK 补入的 TERM/LANG/LC_ALL 均保留。该规则不适用于文件 ListDir 的词法深度优先顺序。

准备/身份命令已经返回终局后，先有限查询至登记表为空，才开始上述受控命令集合；初始观察只作为前置条件，完整记录原条目，不控制未知 PID，也不据空表推断来宾所有进程已停止。固定 Go 的终局缓存和列表移除可能晚于 End，因此每次终局后有限观察原已结束条目消失：其余存活项必须始终完整且元数据正确，只允许这一个已知结束项仍在表中或已移除；观察到移除后的稳定快照和后续查询均拒绝它重新出现。初始及移除观察各最多 15 秒、128 轮，请求使用剩余期限，单份列表观察最多 16 项/128 KiB；这是探针材料边界，不是产品列表或内存上限。原采样保留在 observations.calls，比较前重新核对结构/唯一 PID、有效期限、准确终局边界及移除阶段的全部字段；仅这些前置/移除采样的次数、时点与初始条目不跨 VM 判等。各阶段固定期限的完整快照仍严格比较，不能过滤不匹配条目来通过。

[List 回归](../tests/compat/test_list_compare.py)通过原固定同步/异步 Commands、Pty 和 CommandHandle 消费受控事件与预定 List 回复，验证不同列表顺序/不同 PID、全部元数据和条目、活跃多订阅、延迟移除、额外/重复/缺失项、存活项丢失、结束项重新出现、错误重连、坏 ready/缺 End/历史重放、未知输入和部分关闭失败。可推进时钟另核对期限及次数上限；同一程序在真实私有 pipe/PTY 子进程上检查 ready、等待输入、退出和 kill/wait，不读取宿主 profile、不切换身份、不执行 envd。该片段已接入真实 Go/Rust 双端入口；原固定 SDK 下的全部 List 字段覆盖不等于完整 E03–E07，正式服务重启、tag 和故障/资源场景须分别核对原实机报告。比较规则的技术复核仍须独立记录。

#507 的 List 回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38833503900) 通过：源 117e7e9e7a767b1f18fc7e99a412806b3004f346、checkout 9d133d3ed35412bf30db67fbd38adc0a2233afe2，9 项 List 回归包含在固定 SDK 162 项中。#508 的后台/PTY 终局后不补发 kill 回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38834237283) 通过：源 db570135ee33a391394c17a37aa84c66726e9e58、checkout 59088f9d58a716778ba7bd2606c0df090b717936，固定 SDK 165 项通过。两次封存 Redis 及四项 CI 均成功；均不包含真实产品 VM 或之后的 stdin/期限收尾改动。

[单存活 tag 双端片段](../tests/system/sdk_tag_compare.py)在原四 VM 调用计划中，为 root 的空 tag 和 ubuntu 的特殊字符 tag 各执行两个顺序命令。每个命令先独占写入 once 标记并发出原就绪字节，消费就绪后关闭初始订阅，按 tag 重连、写入空输入和全部 256 个 byte、关闭 stdin，核对 hash/stdout/stderr 与实际 End。随后按 tag 控制须返回原 not_found，保留 Connect 只返回原终局；第二次 Start 复用同一 tag 后，旧 PID Connect 必须返回原 not_found，原标记不能被重放。活跃 List 的全部字段与 tag 存在性仍严格核对，终局移除共用上述有界观察检查；保留 Connect 后再次要求完整空表。固定 Go [Start](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/start.go) 在新进程启动成功后、登记前清除非 nil tag 的旧终局，空字符串也进入该分支；本片段据此核对成功复用，不推断失败 Start 的清除时序相同。

固定 Commands.run 不暴露 tag，因此该片段通过同一 sandbox 已配置的[原生成 ProcessClient](../tests/system/sdk_tag_rpc.py)发送 tag 字段，仍使用原同步/异步 CommandHandle、原鉴权和传输；不修改 SDK、不重新配置路由或泄露连接头。Start/活跃 Connect 为 60 秒，保留/旧 PID Connect 为 20 秒，一元及初始就绪等待为 15 秒；外层原 VM 寿命不刷新。仅同一时刻一个存活 tag 的成功/保留/复用行为进入 Go/Rust 相等比较，不把已批准的重复存活 tag 拒绝和多个不同 tag 的 Go 遍历差异混为相等。

比较只改写已核实的两次 Start PID、对应句柄/列表引用，以及精确核实的旧 PID not_found 文本；原错误类别、tag、配置、输入、输出及原证据均保留。原 List 前置/移除观察的采样差异按同一检查排除，实际固定快照仍比较；不搜索替换任意数字。未知 Start 不重试；失败收尾只作用于尚未取得真实 End 的已知 PID，收到终局后不补发 kill。预期旧 PID 拒绝却返回句柄时只关闭该订阅，不按其 PID 发信号；原错误和关闭错误共同保留。

[tag 对照回归](../tests/compat/test_tag_compare.py)以原 SDK 句柄和预定事件检查重连、旧 PID/字段错误、未知启动/输入、缺 End、错误退出类别及精确收尾；实际生成客户端经回环 HTTP 核对空/特殊 tag、原 Basic/token、期限和流式/一元错误解析。相同私有程序另在真实 pipe 子进程检查 ready、输入摘要、stderr 与 once。上述回归不执行 envd；该片段在真实 Go/Rust 双端入口中的结果须独立记录，不能表示正式服务重启、完整重复 tag 差异矩阵或 E03/E04/E05 已通过。比较规则的技术复核仍须独立记录。

[已批准 tag 差异片段](../tests/system/sdk_tag_policy.py)接在同一四 VM 计划的命令/文件调用集之后，为 root 和 ubuntu 分别发送相同的三个原生成 Start：两个不同 tag 的命令保持 stdin 打开，再尝试与第一个 tag 重复的第三个命令。每次成功 Start 都先消费实际 ready，完整 List 核对所有存活 PID、配置及 tag 字段。重复 Start 前后分别查询两个 tag：Rust 必须返回对应原 PID，固定 Go 允许精确 not_found 或该 tag 已知的原 PID；有重复项时仅允许该 tag 的两个原 Start 之一，不接受另一 tag 或未知 PID，也不假定各次 sync.Map 遍历次序相同。此片段不通过重试等待某种 Go 次序。

固定 Go 的重复 Start 必须成功并实际执行一次；Rust 必须返回精确 already_exists，之后核对重复程序的独占标记不存在。所有成功启动的命令均通过各自原 PID 关闭 stdin、等待真实 End、核对输出及 once 标记；不按歧义 tag 发送结束/清理操作。终局移除继续使用同一有界完整 List 观察，其他存活项必须保持。未知 Start 不重放；不符预期但成功的 Start 先保留原句柄用于失败收尾，重复返回同一 PID 不产生第二个发信号责任；错误 Connect 回复只保留并关闭订阅。所有公开可观察的关闭/清理错误与原失败共同保留，SDK disconnect 返回不代表服务端订阅或 VM 已物理收尾。

这些已确认差异保存在每台 VM 的独立 `tag_policy` 原始证据中，由各端规则逐步断言，不改写成两端相等。流式和一元原 ConnectError 另保留原 RPC code 与完整 details 字节；预期拒绝同时核对代码、全文和无额外 details。原相等调用集仍逐字段比较。每台 VM 新增两次准备命令、六次带 tag 的 Start 尝试（Go 六次执行，Rust 四次执行及两次拒绝）、八次 tag Connect；不增加 VM、不刷新原 300 秒寿命或改变可选 14 阶段采样计划。Start 原流期限为 60 秒、Connect 为 20 秒，初始 ready 等待及一元请求为 15 秒；同步首帧仍受原 60 秒流期限约束。

[tag 差异回归](../tests/compat/test_tag_policy.py)以预定列表/事件和成功/拒绝回复驱动固定同步/异步 SDK 原句柄，检查两端 Start/Connect 请求逐字相同、Go 漏查/不同重复项选择保留、Rust 错误接受/漏查、未知启动/EOF、错误 PID/元数据、重复副作用、缺 End 及多个清理失败；[双端编排回归](../tests/compat/test_guest_compare.py)核对同一输入和 kind 传递、部分差异证据及已知 VM 收尾。它们不重新实现 Go/Rust 登记算法，也不执行 envd；真实双端 VM 的策略结果在同一入口的 tag_policy 证据中记录。并发 tag 预约和全部故障差异仍需独立验收。

[命令参数双端片段](../tests/system/sdk_argument_compare.py)在同一输入计划上执行前台/后台两组案例。每组分别检查 root/ubuntu 的公开目录、root 私有目录以及指向它们的符号链接；Python 程序核对实际物理 cwd、有效用户、空字符串/引号/中文参数和含空值/换行的环境变量，stdout/stderr 与完整终局逐字段比较。两组各有 13 类拒绝：未知账户及未知账户伴随缺失 cwd、root/ubuntu 的缺失路径/悬空链接/普通文件/非目录父路径，以及 ubuntu 无权进入的目录/链接/私有目录下的缺失子项。每次拒绝必须是指定 SDK 异常类型，保留并比较原错误全文；随后检查该次唯一标记不存在，再执行合法 ubuntu 命令。准备时确认账户不存在，读取目录/文件归属、权限和固定实际 mtime，最后核对普通文件内容未变。

每台 VM 的该片段包含 66 次原 Start：两次准备、12 次合法上下文、26 次拒绝及 26 次拒绝后的健康调用；正常路径得到六个后台句柄。命令及其请求期限显式为 15 秒，准备沿用原命令默认请求期限，VM 寿命仍由外层限定。后台比较仅将已验证的原 Start PID、result.pid 及 wait/disconnect 的 handle_pid 转成同一逻辑引用；只合并同通道回调分块，原数字和分块仍保存。命令、参数、环境、输出及错误中类似 PID 的文本均不得替换。预期拒绝却成功返回的后台句柄先纳入所有权，再按原 PID 尝试一次失败收尾；未知 Start 不补造 PID、不重发，已经取得公开终局不追加 kill。原失败和全部收尾失败共同保留。

[参数对照回归](../tests/compat/test_argument_compare.py)用固定同步/异步 Commands 和真实公开句柄消费预定 RPC 事件，覆盖完整调用矩阵、精确输入与回调、异常全文、严格 PID 引用、非法 PID、缺 End、相反结果及多个收尾失败；文件属性和查询回复由受控操作提供，不实现业务文件系统。另在私有 Python 子进程执行同一上下文程序，检查参数、环境和符号链接物理 cwd，不切换身份或读取宿主 shell profile。该片段的真实 Go/Rust VM 结果由双端入口独立记录；上述受控回归不代表 Linux 账户/目录权限、完整畸形参数矩阵、重复 tag 政策或 E03 验收通过，C02 固定调用集保持原样。

#513 的参数双端回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38840358332) 通过：源 59ad1cd9a64592170d4aa44c09c9d1af175da7e5、checkout 81fd6689002e2482c7f421824e6f966201ec387c，新增 9 项包含在固定 SDK 204 项中，原 Linux SDK/Rust 组合、封存 Redis 及四项 CI 成功。它不包含下述独立参数探针的收尾修正，也不代表真实 Go/Rust 产品 VM 对照。

[stdin](../tests/system/sdk_command_input.py)、[命令参数](../tests/system/sdk_command_arguments.py)和[文件权限/部分批次](../tests/system/sdk_file_permissions.py)探针也接受上述同一组候选参数：同步/异步模式均在原调用集前后核对身份，文件探针分别核对两台实例，报告将每份观察绑定到原 sandbox_id；原调用输入和 VM 寿命保持不变。已知实例按逆序各尝试一次销毁，某台拒绝、报错或取消不能跳过另一台；全部收尾异常连同原调用异常保留，创建结果未知不重试。[受控编排回归](../tests/compat/test_candidate_probes.py)覆盖这些顺序、身份变化拒绝和部分失败；它替换 SDK 操作及案例函数，不执行真实案例、主机 canary 或产品 VM。SDK 销毁确认仍须由获准的实机监督器补充精确资源审计。

文件权限探针在失败时也输出有限报告：逐模式保留已完成案例组、失败阶段和错误类别，创建前登记原尝试序号，只有原 create 返回才补充 sandbox_id；未知结果不会因已知实例的销毁确认而消失。未完成案例组不计通过，原调用和全部清理错误共同保留。组合监督入口在探针进程失败后、恢复和清理前，经原宿主固定 TLS 来源做一次中心状态观察，并记录原服务 cgroup；最多使用原 900 秒探针期限内剩余的 5 秒，不扩展期限、不重试创建或停止服务。私有诊断记录观察时间和观察失败类别；它是失败后的状态，不代表请求发生时的状态或新的准入判据，观察失败也不能覆盖原探针失败或跳过清理。[监督回归](../tests/compat/test_guest_faults.py)覆盖一次观察、期限已尽、观察失败和报告写入失败。

#497 的候选探针编排已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38793635811) 通过：源 586a8e4fb0473c813d8baec9601a548be8e353d6、checkout 4140d26ad2780573401422311406b8177185af93；新增 9 项编排包含在固定 SDK 98 项中，封存 Redis及四项 CI 成功。此处仍为受控 SDK 操作，不是三组案例在真实候选 VM 上的执行回执。

独立[命令参数探针](../tests/system/sdk_command_arguments.py)的合法后台上下文和预期拒绝却成功返回的句柄同样使用 KnownCommand：先验证原 PID，等待缺 End/超时/取消时只向原已知 PID 尝试一次信号，信号失败也继续关闭订阅；非法 PID 仅关闭返回订阅。公开终局已经返回后不补发 kill，并严格核对 stdout/stderr/exit_code/error。结果验证在所有权范围内完成，原失败、信号失败及关闭失败共同保留；Start 结果未知仍不重试。文件存在性和最终内容调用先取得结果再断言，原 Start/文件输入、案例顺序和 12 项报告保持。[原 SDK 收尾回归](../tests/compat/test_argument_probe_cleanup.py)覆盖完整 30 次 Start 编排、原同步/异步句柄、未知 Start、非法 PID、缺 End、期限错误、受控 wait 取消及多个失败；它不执行 envd、真实 Linux 用户权限或产品 VM，不能代替真实资源清理验收。

#514 的独立参数收尾回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38841612428) 通过：源 04a7d70c3528ba9ac36740409dc59ab121a218f4、checkout 50c749c8ebcd2aa6731d9196418fc657aef29102，新增 8 项包含在固定 SDK 212 项中，原 Linux SDK/Rust 组合、封存 Redis 及四项 CI 成功。它不包含下述文件期限证据改动，也不代表真实产品 VM。

[命令流期限](../tests/system/sdk_command_timeouts.py)、[文件请求/空闲期限](../tests/system/sdk_file_timeouts.py)与[一元 RPC 期限](../tests/system/sdk_rpc_timeouts.py)同样接受上述候选参数，覆盖原 run/connect/wait、文件传输和已选命令/文件一元操作矩阵。身份观察在整组案例前后执行，使用自己的 20 秒命令期限；原案例参数、未知结果观察、无重放及 300 秒 VM 寿命保持。可选报告绑定原 sandbox_id 和前后相同的运行身份，默认报告保持原字段。[同一编排回归](../tests/compat/test_candidate_probes.py)还核对期限参数不被观察预算替换、文件初始写入晚于身份核对，以及案例失败与销毁失败同时保留；这些受控操作不构成真实超时/终止或传输验收。

#499 的期限探针编排已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38797587711) 通过：源 7795e782440e731aea50276aa82292ef240d82aa、checkout 7b937bfb8017a92dc84693e0464994dd620647a5；固定 SDK 100 项、封存 Redis 与四项 CI 成功。该结果仍不包含真实候选 VM 的期限矩阵。

文件期限探针只读取自己的固定 69,000 字节内容或未知上传后的前缀；其流式收集器逐块检查原字节前缀和长度，超长/损坏立即失败并关闭原读取器，不先累计任意正文到 EOF。文本/bytes 模式仍由原 SDK 缓冲，返回后才检查；这个探针内容边界不是产品文件上限、SDK 内部缓冲或实际 RSS 保证。read_observation 记录公开返回的 public_bytes/public_sha256 和公开完整返回的 public_eof，超时不把前缀提升为完整结果；零公开字节不表示网络未接收数据。未知上传的单次只读观察另保留 observed_sha256，与原 observed_lengths 区分当次不存在、空文件、部分或完整内容；这些不是写入停止、持久化或回滚回执，不重发写入。成功批量回复必须保持原路径顺序，不能只比较集合。

探针自身的完整性失败与读取器关闭失败共同保留；固定 SDK 在处理传输错误/取消时若又被关闭异常覆盖，只有 ReadTimeout、TimeoutError 原因以及没有另一原始失败的异常链才可归为预期期限。其他失败不能借关闭超时通过，失败后不继续健康调用。原请求参数、上传源类型/编码、负值期限分类、VM 寿命和候选身份观察保持。[文件期限回归](../tests/compat/test_file_timeout_evidence.py)让原固定同步/异步 Filesystem、HTTP 序列化和公开流读取器消费预定 HTTP/RPC 回复，覆盖每种客户端 16 组读取和 64 组上传参数、原 timeout 选择、流关闭、前缀/超长/截断、异常链、取消、乱序回复及上传源关闭。HTTP 回复与时限错误由受控传输提供，未验证 pyqwest 的真实计时、服务文件效果或网络；异步负 idle 参数仍由原 SDK 的 wait_for 拒绝。它不执行 envd、不构造业务文件系统，也不代替真实 VM 文件期限、E03/E05 或实际资源峰值验收。

#516 的文件期限证据回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38843146836) 通过：源 b98a44c51dd1b0935553f92daa6c94f0fabd5756、checkout 1b24f70a0327158129f9820e0ae3097c12c51e13，新增 10 项包含在固定 SDK 222 项中，原 Linux SDK/Rust 组合、封存 Redis 及四项 CI 成功。该回执不包含上述新增 keepalive 选择组件或真实 VM 文件期限矩阵。

stdin 和命令期限探针共用原 Start 身份的收尾记录：只有已返回并通过正整数范围检查的原 PID 可以收到单次失败收尾信号；每个返回的订阅各尝试一次 disconnect，未知关闭回执不重试。错误 Connect 的订阅仍关闭，但其 PID 不用于控制；原异常、信号异常和全部关闭异常共同保留。原 wait 返回 CommandResult 或抛出 CommandExitException 即记录已收到终局，后续错误类别、完整字段或标记读取失败仍判失败，但不再补发 kill。缺 End 或流期限失败不伪造进程已结束。默认成功结果也要求 error 为 None；原 timeout/request_timeout 输入和 SDK 错误映射保持，进程期限与流期限的竞态按下述分别记录。

命令期限 Start 未返回 PID 时，只读取一次 List，记录 cmd/args/envs/cwd/tag 全部精确匹配原提交的候选条目；多个匹配也不代表取得 Start 身份，不根据标记子串或匹配结果连接、发送信号或重试 Start。报告新增 terminal_observed、original_pid、unacknowledged_candidates；原实例仍由外层销毁并等待实机资源审计。已收到命令期限终局后，最多 15 秒/128 轮观察原 PID 从 List 移除，每次查询使用剩余期限，尚未移除时必须保留原元数据；不要求 End 后瞬时消失。单份列表最多 128 项/128 KiB，拒绝重复或非法 PID；这些是探针观察边界，不是产品容量保证。post_end_list_observations 保留原 PID 的各次观察，不据它证明整张表或进程树已空。

[收尾回归](../tests/compat/test_command_probe_cleanup.py)通过固定同步/异步 SDK 的原 Commands 和句柄消费预定 RPC 事件，覆盖 stdin 默认/二进制/重连、成功及错误终局、缺 End、标记失败、期限恢复、延迟移除、未知 Start 候选与错误 Connect；受控句柄故障补充重复引用、无效 PID、取消及所有收尾错误保留，可推进时钟核对截止时点和次数上限。不实现另一套来宾注册表，不运行产品 VM，也不把本地通过计为真实期限或销毁验收。此改动不涉及 C02 原固定 sdk_data_contract 调用集。

#509 的收尾回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38835915317) 通过：源 dfe563a64202aad0ece5a41832c14ced87f760cc、checkout 6b1c74e81ed789b5fd331812342fe1fcd7e9a42b，新增 14 项回归包含在固定 SDK 179 项中，封存 Redis 及四项 CI 成功。该证据不包含下面新增的期限结果修正或真实 VM。

固定 Go 的 [Start](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/start.go)从同一 Connect 头另建进程上下文，其期限与 RPC 流上下文分别管理；[Handler](https://github.com/e2b-dev/runtime/blob/f455fd58fa3f289e78ce1de690c35968d8d29322/packages/envd/internal/services/process/handler/handler.go)通过真实 exec.CommandContext/wait 产生终局。固定 SDK 把负 timeout 量化为 1 ms。run 的该案例保持 stdin 开启且程序等待输入，只接受原 DEADLINE_EXCEEDED 映射，或 CommandExitException 的准确四字段 `exit_code=-1, stdout='', stderr='', error='signal: killed'`；意外成功、其他退出码/信号/输出仍失败。expected_outcomes 记录两种预期，outcome 记录本次公开调用实际返回的类别，terminal_result 保留原 SDK 公开终局字段；不把两种结果归一化为同一观察。Connect 的新流期限不会改变原执行期限，其案例仍不能把进程死亡作为预期超时。

wait 记录 initial_wait_outcome，再通过同一原 PID 的恢复订阅验证后续终局。执行期限可能在用户程序写入一次性标记之前到期，所以 Start 期限案例允许观察到 0 或 1 次标记，报告实际计数；已有标记仍必须完整且恰好一次。Connect 期限后主动关闭 stdin 并成功完成的案例仍要求标记为 1。若 SDK 在消费 End 后又收到 RPC 流错误，两个固定客户端均优先抛出流错误；探针按这个公开失败记录，不读取 SDK 私有缓存来改判成功。[期限结果回归](../tests/compat/test_command_deadline_outcomes.py)用预定 RPC 事件控制两种结果、尾随错误和标记时点，核对原同步/异步 SDK、原 1 ms/1 s/60 s 参数、同 PID 恢复、全部终局字段和单次收尾。受控事件不证明真实 Go/Rust 的竞态频率或执行期限精度；真实 VM 矩阵以相应期限探针的原报告绑定精确候选，不能由这些受控事件回归代替。

#511 的期限结果回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38836815182) 通过：源 36b6864f95679238c9368f9248042fe9e521b5ef、checkout 58951e4dc42d501721908a67b39d392734fbe9a8，新增 7 项包含在固定 SDK 186 项中，封存 Redis 及四项 CI 成功。该证据不包含下述一元命令收尾改动或真实 VM 期限矩阵。

一元命令期限探针同样使用原 Start 的收尾记录。被测试的 kill 在调用前记为已尝试；成功、失败、取消、无确认或超长头拒绝后都不再补发第二次 kill。未知 CloseStdin 不重发，必要时只对原 PID 尝试一次独立的收尾信号；收到公开 wait 终局后不再发信号。每个返回订阅各关闭一次，原错误及信号/关闭错误共同保留；仅案例与收尾成功后运行健康命令，避免后续健康失败覆盖原错误。原 VM 销毁和实机资源审计仍承担最终停止责任，不将未知 kill 或信号确认记作进程退出。

对超长头明确拒绝的 kill/CloseStdin，不能只凭 List 条目证明原命令仍可用：探针向原 stdin 发送一次独立输入，再正常关闭并核对原流的完整十六进制输出及终局。该恢复只用于已确认拒绝，未知调用不重放。其他输入案例也严格核对完整 stdout/stderr/exit_code/error，不能用 strip/fromhex 忽略额外空白或重复输入；未知输入仅允许原输入完整出现一次或未出现。报告将旧 observed_live 改名为 observed_listed，明确只是列表成员观察；新增 original_pid、terminal_observed、signal_attempt_source 和 rejection_recovered，分别记录原身份、公开终局、信号尝试来源与拒绝后恢复结果。首个被测 RPC 的参数保持不变，后续 List 和收尾控制请求显式使用 15 秒期限；wait 仍继承原 Start 的 60 秒期限。

[一元命令回归](../tests/compat/test_unary_command_probe.py)使用固定同步/异步 SDK Commands 和句柄，按预定 RPC 回复并在明确控制调用后放行 End，覆盖全部六类命令 API 与四类期限参数、负值成功/未知的两种结果、旧 List 条目、缺 End、未知 Start、错误终局、错误十六进制输出、取消、false 信号回执以及原错误和收尾错误同时保留。同一等待输入程序在私有 Python 子进程验证空/二进制输入的准确输出。它不实现来宾注册表，不执行 envd、真实期限竞争或产品 VM；一元文件案例和 C02 固定调用集不在此修改范围。

#512 的一元命令收尾回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38838312267) 通过：源 c9c7f61b652ea91dd4bb19ee7bf15e2797a23306、checkout b27803302ae6a5be4b747208585a79cfbdf58fb6，新增 9 项包含在固定 SDK 195 项中，原 Linux SDK/Rust 组合、封存 Redis 及四项 CI 成功。该证据不包含上述新增的参数双端片段或真实产品 VM。

[PTY 候选入口](../tests/system/sdk_pty.py)通过原固定 SDK 的公开 `pty.create/connect/send_stdin/resize/kill` 和同步/异步句柄，对 root、ubuntu 各执行直接退出、断线重连后 code 17、等待输入时 SIGKILL 三种案例。使用 SDK 原 `/bin/bash -i -l`，在私有目录写入有限 Python 程序，通过 FIFO 就绪屏障核对原 PID、UID、cwd、环境及三个终端描述符；之后发送空输入及分块的全部 256 种字节，验证 2304 字节原样合并输出、初始/调整窗口、超出 uint16 的尺寸收窄、准确终局、立即晚连只返回 End、单次启动标记及存活时 List 包含原 PID。结束后的 List 状态只记录观察值：固定 Go 先广播 End 再调用终局保存/删除钩子，不能额外承诺 End 后立即查不到 PID。交互启动命令小于 512 字节，输出上限 128 KiB、元数据上限 4 KiB；登录 shell 的前缀单独记录长度/摘要，不当作固定二进制帧，也不擅自归一化为 Go/Rust 完整对照。原 shell profile 须保留请求的 cwd/自定义环境；模板还须具备 `/usr/bin/python3`。每个 PTY 60 秒、晚连 20 秒，VM 300 秒，不延长寿命以掩盖超时。

该入口采用同一候选参数和前后运行身份观察，Start 结果未知不重试；错误 PID 的连接只关闭该订阅，失败收尾只尝试原已知 PID 的信号，信号结果未知不重放，随后关闭全部已知句柄并销毁原 VM，保留全部收尾错误和原异常。它已接入上述组合验收，产品 VM 的通过结论须来自对应候选的原报告。[本地回归](../tests/compat/test_pty_probe.py)分别运行真实私有 PTY 上的原上传程序/短命令，以及受控 RPC 事件下的原固定 SDK Pty/CommandHandle，核对二进制损坏、截断/多余字节、历史重放、错误重连 PID、未知 Start/信号和部分收尾失败。私有 PTY 不读取宿主 shell profile、不切换身份、不操作宿主终端；受控 RPC 不执行 envd。它们不能代替真实登录配置、Linux 身份切换、网关/来宾服务、进程树收尾、完整 PTY 故障/期限矩阵、双端 E03 或 KVM 验收，也未加入 C02 固定监督调用集。

#500 的 PTY 探针回归已在 [Linux CI](https://github.com/VeriInfra-Lab/sandproof/actions/runs/38800712959) 通过：源 359ced1c8edfa474057f518eb8aaf07654edf76d、checkout d5f12c63110c46fca05ee094bd6f500b28d0d2d7。新增九项回归包含真实私有 PTY 程序和原 SDK 的受控 RPC 调用，固定 SDK 共 109 项、封存 Redis和四项 CI 成功；不包含产品 VM 上的 PTY 探针或此后的阻塞准备改动。

| 实机入口 | 必查内容 |
|---|---|
| [C02 固定监督](../tests/system/sdk_c02_acceptance.py) | 批准的精确提交、中心/宿主双产物与固定 Redis/TLS 清单、宿主/探针配置；单轮私有身份、实际角色进程回执、失败收尾和原资源审计 |
| [基础 SDK 服务](../tests/system/sdk_server_smoke.py)、[查询列表](../tests/system/sdk_list_queries.py)、[详情](../tests/system/sdk_sandbox_details.py) | create/connect/get/list/kill、字段默认值及归属；真实启停，不以接口成功冒充资源消失 |
| [寿命参数](../tests/system/sdk_lifetime_values.py)、[运行起点](../tests/system/sdk_running_start.py) | 同步/异步默认与显式参数、延长/缩短、总上限、到期及同库重启 |
| [进程崩溃](../tests/system/server_process_crash.py)、[未就绪中止](../tests/system/server_unready_abort.py)、[启动恢复隔离](../tests/system/server_prepare_recovery_isolation.py) | 宿主动作前后退出、回执丢失、恢复同一 VM、单实例故障不阻塞其他实例 |
| [私有系统盘](../tests/system/sdk_private_root.py)、[文件权限](../tests/system/sdk_file_permissions.py) | root/普通用户、两实例隔离、基础镜像不变、失败初始化不污染新实例 |
| [公网规则](../tests/system/sdk_public_network.py)、[网络回执崩溃](../tests/system/sdk_network_receipt_crash.py) | 禁网/公网/静态 IPv4 的真实 TCP/UDP；宿主管理、私有目标及其他沙箱拒绝；丢回执恢复原规则 |
| [网关慢流](../tests/system/gateway_slow_boundaries.py)、[上传中断](../tests/system/transfer_interruption.py) | 命令/文件超时、断线、大输出、迟到拒绝响应、撤销后中继停止并回收 |
| [磁盘预留与耗尽](../tests/system/server_disk_reserve.py)、[物理文件系统组件](../crates/host/server/src/storage.rs)、[固定物理配置](../crates/host/node/src/physical_profile.rs)、[有界轮转](../tests/system/server_bounded_churn.py) | 空间不足仍能收尾、同文件系统要求与跨文件系统拒绝、部署 profile 与真实字节、位置复用及旧动作拒绝；组件通过不代替新入口的实机压力验收 |

网络测试须按当前合同报告 IPv6 与 DNS 边界，不把来宾配置或仅拦 TCP/53 当作完整 DNS 防绕过。静态规则使用合同中的部署配置，不虚构固定 SDK 没有的创建字段。DNS 域名过滤/严格转发控制等未交付能力不能计入通过。

C02 在交给中心/宿主装配前显式声明原启动期限 300 秒和禁用公网，保持原 NativeSettings 缺省行为；装配发生在 Rust 反序列化之前，不能依赖它补字段。执行时必须提供 `--cgroup-parent` 指向批准的空且已委派 VM cgroup 父组，宿主内存上限沿用实际模板的 `host_memory_bytes`；服务进程仍使用独立的 `--service-cgroup-record`。[准备回归](../tests/compat/test_c02_preparation.py)把原 C02 池配置交给实际共享渲染器，核对两端收到同一配置及模板对应的宿主资源声明；只构造私有文件，不启动服务或 VM。

C02 的公开租户与宿主本地 owner 分别核对：公开身份来自原中心审计，本地 sandbox/owner 来自同一完整创建身份的原宿主 inbox。保存这份映射后，SQL 状态、退休证书和物理资源回执必须匹配各自的本地 owner；不能将公开租户编号当成本地 owner，也不能从公开 sandbox 编号推导本地编号。[监督回归](../tools/tests/test_system_acceptance.py)覆盖不同本地 owner 的活动/退休记录及错租户、错 owner 拒绝；原 SDK 调用集和 5 秒到期场景保持不变。

C02 原始目录含凭据、配置及完整日志，只在私有目录保存；`--export-run` 输出有限脱敏摘要。安全导出须确认原执行结束/锁状态，不因丢失结果补造通过。监督器无法确认收尾时保留未知占用和现场；禁止全局杀 Firecracker、宽泛删除 jail/网络/目录。清理后核对原 PID/启动时间、目录身份、namespace、cgroup、磁盘及源镜像摘要。

