# 系统验收清单

[文档目录](README.md) · [产品范围](project-blueprint.md) · [模块合同](module-contracts.md) · [开发规则](../CONTRIBUTING.md)

本页维护场景与通过判据，不维护逐批进度或机器台账。每次验收在 issue/PR 绑定精确提交、配置、产物摘要、结果和未运行项；原始日志放私有 artifacts 或脱敏 CI 附件。基础、组件、KVM、题集和形式化证明分层报告，不能互相冒充。

## 两沙箱生命周期干扰对照

使用同一获授权模板及两个不同请求编号创建独立沙箱；模板仅属于一个用户时，不用第二个
未授权用户绕过可见性规则。保持控制 CPU/内存、Redis 持久化、所有超时和健康窗口不变。
[原生命周期客户端](../tests/system/lifecycle_unload_scenario.py)允许调用者显式选择初次
请求编号；同用户的后续操作仍须分配不同完整请求键，不重发副作用未知的操作。

[同伴请求采样](../tests/system/lifecycle_peer_probe.py)在 A 上最多每秒开始一轮、最多一个
未完成请求，分别记录状态查询、短命令写入独立标记和原 SDK 文件回读。关闭 SDK 自动重试，
保留每次失败，回读不匹配必须失败；日志只保留错误类型/状态码，不复制异常正文。样本上限
512 轮。B 分别保持运行、暂停/恢复、写入固定文件后暂停/恢复，记录各阶段时间和 A 的请求
分布。它是干扰对照，不是开放到达率压力或 p99 保证。任何协议、资源、产物或清理未知均不
视为通过；性能诊断允许采集同一服务组及辅助进程的 CPU 栈，最终对照须注明诊断开销。

## 单机物理余量验收

固定同一源码、模板和资源形状，分别报告最低启动卷与允许暂停/恢复的卷容量，不能把两者
混为一项“最低部署容量”。规划给出固定增长、最大操作余量和 inode 上界；Rust 必须按相同
要求激活。普通检查覆盖精确边界、算术溢出、外来池/缓存和 Python/Rust 相同口径。
实机复用既有生命周期入口，核对小卷创建及首条命令、暂停/恢复/再暂停、低空间时原实例
继续运行和精确清理。磁盘未来写满的逻辑额度保持，不以本轮采样占用替代上界。
原登记/并发检查继续验证两个请求不能重复消费最后额度、未知操作不提前释放及重开保留责任。

## 拆分验收专题索引

- DeltaBox 热分支与整根检查点验收（`#1026` / `#1178`–`#1188`）：见 [DeltaBox 验收清单](testing-plan-deltabox.md)。
- 既有持久化/身份/有界运行的历史 PR 组件回执：见 [既有组件验收流水](testing-plan-component-log.md)。
- 实验性 Rust 来宾守护进程（`#311`）验收：见 [Rust envd 验收清单](testing-plan-guest-envd.md)。

## 第一阶段生命周期验收

以下 E1–E16 是第一阶段完成判据；各场景是否通过仅按 issue/PR 的精确版本证据判断，不把旧 S/DC/DK 或两题成绩迁记为通过。首次卸载后查询 Unloaded 的成功只覆盖这条有限链，不完成 E1 的恢复连续性或整个故障矩阵。原基础/兼容/晋升检查继续保留，后文旧 V1 描述是既有工程检查，不扩大第一阶段证明目标。每批记录同一源码、工具/FC/guest/镜像/CPU/内核/文件系统指纹、故障点、操作键、持久与物理轨迹及精确残留。

| 场景 | 输入与故障点 | 必须观察的结果 |
|---|---|---|
| E1 正常连续 | RAM-only 随机 nonce、已修改磁盘、长期 guest 进程；unload 后 resume | 新 VMM 继续同一状态和进程；旧 VMM 已退出、运行名额确实可复用；不能用磁盘文件重建 nonce |
| E2 请求重试 | 同键同全文/不同全文、并发重发、过期窗口 | 同一原结果或明确冲突/过期；无第二身份/执行；未授权 owner 不可查询 |
| E3 捕获前/中崩溃 | 暂停确认前后、Full 文件写入及克隆/摘要/同步窗口重启 host manager | 原唯一 live/frozen 状态仍可继续；无未提交来源导致停机；普通失败不变 destroy |
| E4 文件已发布未登记 | rename/同步完成后 SQLite 提交前崩溃 | 由原计划对账；目录存在不直接授权恢复；无静默遗失或逐出 |
| E5 已登记未收 stop 回执 | bundle 登记后旧 VMM stop 回包丢失 | 保留完整来源和原停止责任；只有真实退出/释放后报 Unloaded |
| E6 已加载未激活 | LoadPaused 完成、MayHaveExecuted 标记前后崩溃 | 未越过激活点的原候选可安全对账；旧工作失效后才允许受控重试 |
| E7 激活结果丢失 | 运行状态已推进，但响应/manager 丢失 | 接续同一原候选，绝不停止后重载旧来源；原 VMM 死亡明确不可恢复，不假成功 |
| E8 终止竞争 | unload/resume 与 destroy/到期并发 | 当前终止否决新资格/发布；在途责任仍可收敛，无旧结果复活 |
| E9 复用与迟到清理 | 旧 stop/delete/回执在位置重新使用后到达 | 不影响新身份；不能只按路径/PID 清理 |
| E10 恢复与 GC | 取 pin、加载、File 映射与 Retiring 交错 | 已接受 reader 获完整材料或新请求拒绝；无 check-then-delete；运行 backing 不被提前删除 |
| E11 空间/部分失败 | ENOSPC、短写、sync/rename/删除失败、提交未知 | 不发布不完整材料；保留责任/配额；解除外部故障后能继续或规定失败收尾 |
| E12 多用户多周期 | 至少两 owner、多会话、重复 unload/resume；有限名额竞争 | 不串身份/状态；材料/运行/临时峰值账一致；正常准入不是全部拒绝 |
| E13 独立重启 | center/host 各在持久/发送/回执窗口重启，重复乱序投递 | 每个可能效果可找到原责任；两库可暂时不同，不能永久丢失唯一账 |
| E14 数据断线与新授权 | 关闭旧连接、保留 guest 进程、恢复后持旧/新凭据访问 | 保留进程继续；旧凭据拒绝、新授权成功；无 TCP/vsock 连续承诺 |
| E15 到期与材料 | TTL 到达时存在 loader/VMM/backing/清理任务 | TTL 进入终止而非直接 unlink；真实使用结束后才回收和退额 |
| E16 实用性测量 | 相同镜像/CPU/工作集，冷/热缓存，反复周期与不同材料规模 | 分别报告 freeze/capture/copy/sync/stop/load/activate/ready 时间，p50/p95/样本数，CPU/RSS/实际磁盘及峰值；不只报 API 返回耗时 |

E7 必须在恢复后制造只存在于最新 RAM 的变化，再丢失激活确认，才能排除“重载旧快照也能通过”的伪测试。E10 包含 load 返回后、VMM 仍运行的时段；E1 包含旧 slot 被另一个会话实际复用。观测 oracle 接受临时两库差异，检查最终事实、责任和禁止状态，不要求每瞬间强一致。RAM/文件见证使用明确屏障或描述允许捕获点；不能把应用的两个非原子写入强行要求为永远相等，从而误报协议错误。

E8 的[原 journal/应用回归](../crates/host/controller/service/src/controller/lifecycle_inbox/source_work/tests/end_pipeline.rs)
区分第二次 Unload 的 Freeze 仍为 dispatched/OutcomeUnknown，以及原 Freeze 成功观察已保存两种情况。
真实 SQLite 重开后，观察不可用不能代替成功、派发当前终止围栏或释放原恢复 backing/pin/额度；
成功分支由受控提供方返回完整原 Freeze 观察，检查先保存该观察，再派发同一当前 Kill 的围栏和同源 Stop，
Stop 前 backing 责任保持。原应用恢复协调器另检查观察不可用时不执行新动作，解除观察故障后只重查原 Freeze，
再执行当前终止动作；Host 观察与效果仍由受控提供方给出。它没有执行真实 VMM 查询或 SIGSTOP，不证明不响应的 VMM 已能终止，
不能用该组件结果改判实机故障场景或代替完整 E8/E15 验收。

[公共生命周期响应检查](../tools/tests/test_lifecycle_public_identity.py)核对请求接受、同键并发回复、
重放、管理服务重开、卸载事实和同伴状态。操作键、版本、寿命及摘要中的整数、浮点数和布尔值
必须各自保留原类型；JSON 键顺序和空白允许改变。检查使用受控的 HTTP 和来宾提供方，实际
终止、恢复及到期场景的实机证据仍按各自精确候选登记。

### 从性质定位测试与缺口

下表定位已有入口及需要检查的覆盖范围，不代表执行结果。每批在 issue/PR 逐项记录：
精确提交、入口/选择、实际命中的同步点、用户可观察结果、物理/持久证据、收尾结果，以及
尚未检查的分支。状态使用「当前提交实跑」「历史证据已核对可复用」「仅组件通过」
「入口存在但未执行」「失败/阻断」；一项同时包含不同状态时分别列出，不用一个绿色覆盖整行。
历史报告仍保留原提交；源码相同只能支持明确输入范围的复用，不能把旧普通检查、单题成绩
或一个故障代表写成当前完整生命周期/故障矩阵通过。LC-G 编号引用[现有性质定义](formal-verification-design.md)，不另造测试版业务规则。

| 场景 / 主要性质 | 已有入口或组件定位 | 需要单独核对的覆盖范围 |
| -- | -- | -- |
| E1 / G1、G2、G3、G5 | [生命周期入口](../tests/system/lifecycle_unload_scenario.py) `normal`；[物理与账本观察](../tests/system/lifecycle_unload_runtime.py) | RAM-only 见证、同一进程/文件继续；另一会话实际复用旧位置；每次恢复的首条命令可用，不能只检查 Running。 |
| E2 / G2、G4、G5 | 生命周期入口的同键屏障并发、重放/owner 检查；[中心决定](../crates/center/core/tests/lifecycle.rs)、[Redis](../crates/center/store/tests/redis_ledger.rs) | 已有同键并发及异文拒绝代表；过期窗口、不同操作的并发重发和回包丢失组合仍须分别记录，同时核对实际实例和原操作结果。 |
| E3 / G1、G4 | `capture-freeze-receipt`、`capture-measurement-partial`；[捕获故障门](../tests/system/lifecycle_unload_capture_faults.py) | 冻结前后、Full 写入、克隆/摘要/同步是不同窗口；复制改为 CoW 后不能直接沿用旧复制中断证据。普通失败必须能继续原 VM。 |
| E4 / G1、G4 | `capture-seal-receipt`；捕获故障门 | 文件完成、封存、SQLite 登记各自的前后窗口；目录存在不能代替恢复授权。 |
| E5 / G3、G4 | `capture-stop-receipt`；生命周期物理观察 | 区分已经退出但回执丢失、仍运行、观察未知；Unloaded 与释放位置必须有原对象依据。 |
| E6 / G1、G2、G4 | `restore-prepare-receipt`、`restore-prepare-destroy` | LoadPaused 与可能执行标记两侧分别检查；加载未知时不能重新分配另一个候选。 |
| E7 / G1、G2、G4 | `restore-activation-loss`、`restore-candidate-exit` | 存活分支必须保留激活后新增 RAM；死亡分支明确 StateLost，不能重载旧来源假装恢复。 |
| E8 / G2、G4、G6 | `restore-prepare-destroy`、`restore-activation-destroy`、`capture-freeze-receipt-destroy`；[公开竞争入口](../tests/system/sdk_lifecycle_races.py) | 激活前/实际激活后的 Destroy 是不同窗口；有限代表仍需独立实机验收，不完成全部 Destroy/到期竞争。 |
| E9 / G2、G3、G4 | `normal` 的实际位置复用、`material-retirement-late-receipt`、`slot-reuse-late-stop-delete`；[精确材料回收](../crates/host/runtime/src/snapshot_material_retirement_tests.rs)、[进程身份观察](../crates/host/runtime/src/uid_retirement_tests.rs)、[迟到材料回执组合](../crates/host/controller/service/src/controller/lifecycle_inbox/source_work/tests/material_retirement/application.rs)、[复用观察器与回执门](../tests/system/lifecycle_late_material_receipt.py)、[原 Stop/Cleanup 迟到重放](../tests/system/lifecycle_late_host_actions.py) | 回执代表压住原删除后的结算；动作代表保存原 Destroy 的 StopVm/CleanupVm，在另一 owner 实际复用后重放并独立检查资源和 guest 连续性。入口已接、自测通过不表示实机已验收，也不覆盖任意 unlink、CleanupSlot 或完整 E9。 |
| E10 / G1、G3、G4 | `normal`、`material-retirement-restart`；[旧代回收观察](../tests/system/lifecycle_unload_retirement.py)、[源材料观察](../tests/system/lifecycle_unload_cow.py) | 顺序 A/B/C 回收不覆盖 reader 已接受、Load 返回、VMM 仍运行时的全部 GC 交错；分别观察 pin、文件与结算。 |
| E11 / G1、G3、G4、G6 | [空间不足入口](../tests/system/host_enospc.py)、`capture-measurement-partial`；[Full 回收组件](../crates/host/runtime/src/snapshot_full_retirement_tests.rs) | 空间不足、短写、sync/rename/删除失败、提交未知需分别记录；保留原沙箱，并检查解除故障后的产品收尾。 |
| E12 / G1、G2、G3、G5 | `normal` 的两 owner/两会话/三代保存点；[同伴采样](../tests/system/lifecycle_peer_probe.py) | 两会话有限代表不等于长期容量或开放并发压力；记录逻辑额度、物理峰值和最后实际残留。 |
| E13 / G4、G6 | `normal` 的双管理重启、捕获/恢复故障选择、`material-retirement-restart`；[解码后终止组件](../crates/center/service/tests/business_authority/lifecycle_decoded_resume.rs) | 实际 mTLS/JSON 解码后到原 Redis CAS 的有限交错是组件边界；一次双重启不覆盖中心/宿主各自持久化、发送和接收确认窗口的独立中断及消息乱序。 |
| E14 / G1、G2、G4 | `normal` 的旧/新授权检查、`data-drain`、`command-disconnect`；[真实上传排空](../tests/system/lifecycle_unload_data_drain.py)、[命令订阅观察](../tests/system/lifecycle_command_disconnect.py) | 在途上传只有已写前缀见证，不表示完整上传成功；命令切片检查同一原 PID 的静默 Start 订阅关闭、relay 内核退出与恢复后重新订阅，不覆盖任意输出中断点；不承诺旧 TCP/vsock 连续或命令重放。 |
| E15 / G3、G4、G6 | `restore-prepare-expiry`、`restored-running-expiry`；[到期观察](../tests/system/lifecycle_unload_expiry.py)、[生命周期与寿命组件](../crates/center/core/tests/lifecycle.rs) | 分别核对加载中到期和运行 backing 到期；实际结果绑定精确提交，回收中及其它交错仍须另跑。普通 Destroy 和寿命不重置不能代替到期验收。 |
| E16 / 实用性 | 生命周期入口的 `operation_timings`；同伴采样与既有 Harbor 入口 | 公共操作耗时不等于 freeze/capture/sync 等内部分段；冷/热缓存、规模、样本数和资源峰值分别报告，不从一题推出性能排名。 |

E13 解码后终止组件使用原 `InternalClient`/`InternalServer`、独立登记的 mTLS peer、
有界 JSON 解码与完整 `matches_request`，在客户端原调用已成功返回后持有同一 Resume
观察值，再经原公开 Destroy 应用入口接受终止，交给原 `AuthorityPort` 的真实 Redis CAS。
该 Destroy 调用直接进入应用方法，不经过外层公开 HTTP 路由；实际传输检查位于前面的内部 mTLS 调用。
它同时要求正常当前 Resume 经原确认加状态提交接受；终止后旧值按 Stale 拒绝，只有原
持久确认的一次 revision 递增，完整业务状态及 Redis 原 payload 字节保持，重开原
Redis 账本后仍如此；同会话改 center/retention/node/version 的
反例使用同一完整合同。反例是解码后主动构造的值，不声称原客户端接受了错误字节。
物理就绪与材料事实由受控 Host 提供，原接收方提供匹配观察；实际 TLS、HTTP、JSON、
公开接受与 Redis 路径原样执行。客户端返回是已解码的组件屏障，不能换成 relay flush
或 EOF；本入口不声称截住已部署父调用的同一次 CAS，也不代表真实 VM、独立服务重启
故障、全部乱序、系统 E13 或形式证明完成。

[普通恢复竞争组件](../crates/center/service/tests/business_authority/lifecycle_resume_races.rs)
分别从原 `reconcile_once` 和公开查询应用方法进入，沿真实 Redis 保存路径处理同一
Resume。既有受控 Host 先保留完整成功回复，原 Destroy 接受后才放行；查询必须明确
返回 Conflict，后台不得完成旧恢复，完整终止状态与未完成 Destroy 责任保持，不能提前
退额。两条入口各有不插入 Destroy 的正常对照，必须采纳同一回复并进入 Running。
从启动该调用之前计时到调用返回，须小于夹具原 200ms 回复预算；否则测试失败，不能把
超时拒绝当成终止检查通过。没有新增生产控制点；Host 物理事实受控，没有执行外层
HTTP、真实 VM 或中心进程重启，不能据此声称全部 E8/E13 或形式证明完成。

[调和回复期限组件](../crates/center/service/tests/business_authority/lifecycle_ready.rs)
复用原真实 Redis/应用夹具、200ms 回复期限和同一 Create 工作。持有一条已进入的
Host 观察回复，同伴先由原 worker 提交 Running，再检查其公开查询；只在记录的剩余
预算加采样时刻这一保守期限上界之后放行完整原 Ready。原扫描只完成同伴，原接受的
完整 Sandbox、编号前沿和在途责任保持；下一次调和继续同一原工作，不能新建 Create
或释放未确认责任。既有 `Ok(2)` 并发用例和全部预算/断言保持。此处跨越的是回复期限，
没有推进业务时钟或制造 TTL 到期；Host 物理事实为受控输入，无 KVM/新 Lean 结论，
也不能把该确定性分支直接认作任何旧计数失败的根因。

[Unloaded 准备夹具](../crates/center/service/tests/business_authority/unload_setup.rs)
仍走原公开 Unload 应用方法，不经过外层 HTTP 路由。正常 Ready 只调用一次；
仅在返回 Busy 后，读取完整已确认
CenterState 并断言与原 Running Create 状态相同，才允许用同一 session、完整请求及
原 200ms 单次预算再准备一次。第二次仍失败就保留失败；OutcomeUnknown 和其它错误
不补发，确认状态本身未知也停止。这是至多两次的测试准备，不能用于重试未知写入或
承诺一条请求必然成功。原主体断言和单次期限测试不使用此准备策略。独立组件回归用
真实 Redis 和受控 Host 检查一次成功、已知 Busy、实际跨期限的迟到 Ready 及未知结果
停止；不把夹具调整称为旧 CI 超时根因修复或 KVM 验收。

准备夹具另直接检查两个停止边界：首个 Busy 已由原公开方法确认无重放后，
只丢失随后状态确认的真实 Redis 回执，原 helper 返回 OutcomeUnknown 并保持围栏，
显式恢复后完整状态及原包络字节不变；受控观察连续两次因原时钟偏差规则返回 Busy，
原 helper 保留第二次 Busy，最多两次原来源观察，不发第三次或新键。两例均保留原
200ms 单次预算，不修改准备算法、生产重试策略或实际期限。

E13 首次 Unload 的中心回执窗口使用同一入口的显式 `--scenario unload-receipt-restart`，默认 `normal` 不变；该选择器的精确实机结果按 issue/PR 记录，入口存在不代表验收通过。它装配[一次性回执门](../tests/system/_internal_fault_relay.py)和[恢复观察器](../tests/system/lifecycle_unload_receipt_loss.py)，在原配置封存及服务初始化前接入同证书、固定回环地址的双向 mTLS relay，不改变预算、原库、身份或生产协议。回执门只在原 `/internal/lifecycle/unload-observation` 返回真实完整 `Unloaded` 时，在发送任何回复头之前挂起；`Pending`、`OriginalContinued`、其他路径和错误状态均不算完成回执。并发完成回执必须全文相同，显式丢弃、关闭后端并全部排空才提供证据；超时、503、回复尝试或 relay worker 失败不能代替该证据。原 Create/DK02 行为保持独立。

该选择为原 SDK 后台 RAM 见证启用 relay 的数据回复流式透传，真实回复头/首帧不等待整个命令流结束；控制回执仍走原有限完整解析。两端保留原 mTLS 和固定路径检查，请求及回复仍各限 2 MiB、原 worker 上限 8，每个数据 worker 至多一个取消监视器，流不得延长原场景绝对截止时间。客户端取消、产品原数据撤销或停止夹具时关闭该调用拥有的后端连接；数据中止只表示该数据流结束为未知，不补发第二个 HTTP 回复，也不能作为 Unloaded 证据。此有限测试 relay 不提供通用大文件/无限输出代理。原生 `secure_data` 的 `original_stream_crosses_python_relay_before_eof_and_cancels_backend` 复用原 Rust 流提供方和两段真实 TLS，检查 EOF 前首帧及取消后的真实后端流关闭；该组件不执行来宾命令或 VM。

观察器范围为同一原 Create→首次 Unload：在门武装前单独计划读取原中心审计取得 `create_identity`，原宿主运行证据提供四个寿命字段，公开 Unload 回执提供完整接受键/会话/版本；按 `hold → center_stopped → discarded → restarted → recovered` 顺序比对原中心审计和实际进程观察。`hold` 在门已截获真实完成回执时记录 `Processes.observe()`；随后只强停中心，原 `Processes.audit('center')` 必须仍显示完整接受的 Unload、尚未保存结果且未退额。`observe_survivors(processes)` 直接复用原 procfs/cgroup 观察器，要求中心已死、Host/Redis 的 PID/启动时钟/账号/二进制 inode 均未变化。丢弃后等待 `drained`，使用 `relay.unload_loss_evidence()`，再启动原中心并采样 `Processes.observe()` 交给 `restarted`。恢复后的原生中心审计只允许该操作增加同一完整 `unloaded` 结果及相位变为 `unloaded`；Create 历史、接受时刻、完整 intent/context/retention、源代/capture、摘要/材料字节、寿命保持；完成结果保存后，只释放该会话原实例/CPU/内存运行额度，磁盘额度保持，未收结果时不得先退额。节点身份与注册策略也保持；`NodeRegistration.refresh_node` 实际更新的健康租约和物理 `free` 可以刷新，`free` 仍须在原 limit 内，不能用物理空闲代替逻辑退额。

中心原生审计需要停止其写者，因此故障窗口的重启后进程采样先完成，再做恢复后的计划审计；武装前及恢复后的计划停止在报告中分别记录，不能冒充全场只有一次重启。任何需要重启 Host 的离线审计也放在该窗口之外。Unload 已完成时原 VMM 应已退出，不能套用 DK02 要求旧 VMM 仍运行。该选择器继续复用原 `RuntimeServices`、受保护配置、HostLease、固定预算及同一个绝对截止时间，并执行原 normal 的 A/B/C 三代、另一 owner 实际位置复用、源材料回读、旧代退休及 Resume→Destroy→GC；relay 同时透传原 Resume 观察路径。仍须实机核对 Host 原持久 Unloaded/清单及材料、原 VMM 退出、重复观察的原捕获责任和最终精确收尾，不能仅凭字段相等断言物理事实。包括失败路径在内均停止本夹具拥有的 relay、等待原有限 worker；最终 relay 错误使报告失败，未知产品资源和 HostLease 按原路径保留。

[自测](../tools/tests/test_lifecycle_unload_receipt_loss.py)覆盖正常记录、遗漏/变更字段、进程身份、共享计划审计和门/观察器的真实装配顺序、截止时间及失败关闭；原生 `secure_probe` 的 `original_unload_receipt_is_held_dropped_and_retried_across_double_mtls` 使用 Rust 真实请求/响应编解码及原双向 mTLS relay，并在显式丢弃/重试后实际传输原 Resume 观察请求，两端 CA/SAN/叶 pin/ALPN 保持原检查。其 receiver 是受控值提供者，不是持久收件、Redis 恢复或 VM 证据。这些组件检查不表示 E13 或 Linux/KVM 场景已验收。

回执场景 relay 的数据回复使用明确的 HTTP 分块结束标记，不能依赖 Python TLS socket
关闭表示正常 EOF。原生组件同时检查首帧转发、正常完整结束和取消后后端关闭；实际传输
错误、声明长度截断、取消或场景截止均不能补成功结束标记。2 MiB 正文字节上限不变，
分块编码仅补 HTTP framing，不能把丢失或截断的数据变成成功。SDK 错误类型必须结合原始
RPC/传输错误判断，不能把所有 TimeoutException 都解释为真实等待超时。

E13 的 [Destroy 终局提交回归](../crates/center/service/tests/business_authority/lifecycle_terminal_reply_loss.rs)
分别丢弃实际保存 `Cleaned` 和实际保存 Host 确认的 Redis 提交回包。两侧都要观察到
中心状态未知且禁止继续派发，并用独立 Redis 读取核对原业务块。前者不能向 Host 发确认，
显式对账后只补原 Destroy 的确认。后者对账后直接读回已确认终局，不能再发原动作。
仍保留原结果、额度结算和全文重放。Host 的终局和确认由组件夹具提供，实机收尾单独记录。

E13 首次 Resume 的中心回执窗口使用同一入口的 `--scenario resume-receipt-restart`，精确实机结果同样按 issue/PR 记录。该选择复用上述双 mTLS、有限流、固定配置/预算/绝对截止时间和中心独立重启流程，保留原 normal 的两 owner、实际位置复用及 A/B/C 三代。它在首次 Unload 已完成、原来源物理证据取得之后计划读取中心审计，随后只武装 Resume 门；不会同时丢弃 Unload 回执。`/internal/lifecycle/resume-observation` 只有 HTTP 200、完整当前请求相同的 `Observed` 才在回复头前被保持；Pending、NotCurrent、NotRunning、Expired、StateLost 均不触发。全部 binding、操作参数、center、retention、接受版本与独立原 Unload 来源关联，目标代允许大于来源代的空洞，不要求加一，也不要求 key window 等于 retention window。

并发只读 Resume 观察的 `observed_at_ms` 可以变化；每次实际合法时间单独保留，完整意图和另外四个寿命字段必须相同。门终身最多保持八份完成回执，显式丢弃、后端关闭并排空后，才允许 `held == dropped > 0` 且 `response_attempts == 0` 的丢失证据。超时、503、回复尝试、工作者失败和未知收尾不能代替它。中心停止后的原账本必须仍为同一 Resuming、当前操作尚无 Running 结果，原 Create/Unload 历史不变；接受 Resume 时相对 Unloaded 精确重新占用原实例/CPU/内存额度，磁盘额度不变，中心故障及恢复不能重复占用或提前释放。重开后只允许同一 Resume 增加原寿命的 Running 结果和更新 `last_running`，新的合法只读观察时间不冻结。

[Resume 观察器](../tests/system/lifecycle_resume_receipt_loss.py)在强停中心之前、以及原中心重开就绪之后，短暂只读原宿主 SQLite，按完整意图核对同一 restore claim、可能执行标记和 backing 使用 pin，并复用原受保护进程记录、procfs、netns、磁盘、cgroup 及位置 UID 观察器核对同一活候选；不停止或重开 Host/Redis 来取得该窗口的证据。故障后原计划 Host 审计另核对同一 context/source/pin，原 RAM/进程/文件继续与材料未写坏仍由正常链独立检查。候选未知或换代使本轮失败并保留原责任；两次快照相同不证明窗口内没有任何 API 调用，也不替代 E7 激活后新 RAM 的独立故障证据。中心计划审计重启、原双管理重启和故障后 Host 计划审计分别记录，不能说全场只重启了一次中心或 Host 始终未重启。

[Resume 自测](../tools/tests/test_lifecycle_resume_receipt_loss.py)覆盖完整字段关联、原来源独立寿命、合法时间变化与限额、未知/替换候选拒绝及原编排顺序；原生 `secure_probe` 的 `original_observed_resume_receipt_is_held_dropped_then_read_again` 通过真实 Rust 编解码和两段原 mTLS 运行保持、显式丢弃及重读。其事实提供方仍是受控值，不能当作宿主接受、持久收件或 VM 运行证明。实机须在独立新部署上运行此选择，核对报告 `resume_receipt_restart` 的 pending/fault_window/candidate/recovery、`resume_receipt_same_candidate`、三轮正常记录与最终产品 Destroy/GC/额度、relay 和环境收尾；任何必需观察缺失仍未验收。该有限代表不关闭全部 E13。

该 Resume 选择另在武装故障门前建立正常同伴的原 SDK RAM/进程/文件见证，中心恢复后、
计划 Host 审计前，用同一执行授权推进一次计数。`resume_receipt_peer_progress` 分别保存
同伴 session、初始化状态、前后见证和完成状态；初始化未知或恢复后未推进使场景失败，
保留两会话，不重发 Resume 或自动 Destroy。复用同一个正常 Running 消费者和受控 SDK
自测，保留失败 Unload 的原结果/寿命判据。该观察不承诺中心停机期间公开 API 可用；
默认 normal、三代流程、原预算和故障点保持，新增实机仍须由 ning 验收。

先收齐正常链：create → 修改 RAM/文件 → unload → 双管理重启 → 另一 owner 复用旧位置
→ resume → 继续修改 → 后续保存/恢复 → destroy。复用 `normal` 原有三代检查，不改成
更短演示；逐代验证旧材料回收、当前来源可用、两会话无串扰，最后同时核对公开结果、
SQLite/Redis 责任、实际 VM/文件/网络及额度。产品收尾通过之后才做测试环境回收，两个结果分别保存。
本轮未做的故障窗口保持缺口，不因正常链通过关闭 E2–E15；有限时间内收尾也不是 G6 的全称证明。

独立生命周期实机入口 `tests/system/lifecycle_unload_scenario.py` 使用两个保留会话、两个运行位置：第一会话卸载后让第二会话占用原位置，再恢复第一会话，核对另一会话未受影响，随后销毁第二会话。`normal` 在同一第一会话形成 A/B/C 三个保存点并各恢复，继续核对旧代回收；其它明确故障选择只按其原有限周期和到达点验收。会话保留数直接传给中心账本和宿主 inbox，不从任务数推算。该入口可使用已有基础模板；两题评测的 10 GiB 模板不是此场景的前提。按实际模板大小和 2 GiB VM 内存计算完整包络，继续检查原有限激活上限、实际可用字节/inode、同文件系统以及材料项目硬配额。该场景不代表两题评测或 E1–E16 全部通过；实际部署和结果绑定精确提交另行记录。实机服务使用优化构建（`opt-level=2`），显式保留调试断言和溢出检查，并记录构建输入与实际二进制摘要；基础单元测试仍走原入口。未优化程序在受限 CPU 下的超时不能直接当作产品性能结论。

E14 的显式 `--scenario command-disconnect` 保留同一正常链的两 owner、实际位置复用、三轮保存/恢复、源文件核对、旧代材料回收与最终 Destroy/结算，实际执行与收尾结果按对应候选的 issue/PR 记录。它只对原 RAM witness 的唯一公开 PID 调用固定 SDK 2.51.0 的 `commands.connect`，在首个 Start 事件返回后由同一线程单次 `handle.disconnect`；不并发关闭正在执行的生成器，不调用 kill/close_stdin，也不重发未知 Connect 或改用 Start。首次 Unload 前及每次 Resume 后各执行一次，并用原受保护 helper route 和原 pidfd 确认对应 host relay 的内核退出，再经独立有限命令确认原 guest PID/start ticks/RAM nonce 不变、RAM counter 与磁盘标记继续进展。每轮恢复仍先由原场景核对新元数据/激活 RAM 与旧凭据拒绝，再用新授权连接原 PID。客户端关闭返回不等于内核退出，relay 退出也不表示 guest 退出或全部服务端登记已退休。报告不保存 bearer 或原 RAM nonce。这一静默命令订阅代表不覆盖任意 stdout/stderr 中断、卸载撤销时仍持有的命令流或网络连接连续性；普通自测的 SDK/受保护 route 提供方是受控输入，真实 Linux 子进程与 pidfd 检查也不代替 KVM 验收。

E14 的 [`unload-replay-connections` 见证](../tests/system/lifecycle_unload_connections.py)采用原受控部署、
固定 SDK 2.51.0 和原命令 Connect。首次 Resume 后，在目标与独立同伴各开一条订阅并记录原
session、运行代、VM、relay 身份和 pidfd。每次进展向原来宾进程提交新的随机挑战，只在预先
打开的订阅上接收对应输出，并前后核对原 relay。公开旧 Unload 返回原接受，同键改文返回
409，两路原订阅均须继续工作。中心命中公开重放时直接返回历史接受。当前 Unload 则经过
Host 收件和原 watch 撤销，原调试门和 Busy 回执把目标 relay 绑定到当前请求并检查 Freeze 尚未
派发。放行后观察该 relay 的内核退出、目标原流中断及同伴原流继续输出，再销毁和核对两会话
的物理资源、配额和测试环境收尾。观察窗口内不续期、重开服务或主动断开订阅，且须早于两会话
实际到期和 SDK 流期限。该场景使用受控宿主和镜像，实际回执按精确候选登记。范围为有限命令流、
一次恢复及公开重放，Host 直接历史收件由独立协调器检查覆盖。

正常链复现与收尾按下列顺序记录，不能用测试环境卸载工作卷来代替产品回收：

1. 固定干净源码提交和实际 Center/Host 二进制清单；保留优化构建的调试断言及溢出检查。
   普通测试解释器还须实际支持 `os.pidfd_open` / `signal.pidfd_send_signal`，仅 Python 版本满足不足以说明环境完整。
   真实 Redis 二进制须由运行测试的账号可执行且摘要匹配原固定材料；不放宽受保护材料目录的权限。
2. 使用[原 fixture 构造](../tests/system/_complete_runtime.py)和[原容量计算](../tools/runtime_acceptance_budget.py)
   生成两 owner、两位置、1 GiB 基础磁盘及 2 GiB 内存的显式输入。工作卷大小是部署选择，
   与启动所需空间、材料项目硬配额、实际物理峰值分别记录；不能把预分配卷大小写成实际使用量。
3. 由[原存储工具](../tools/single_host_storage.py)准备独立工作卷，使用原 HostLease 排除冲突任务，
   再经[配额读回](../tests/system/lifecycle_unload_quota.py)核对实际内核额度及原文件系统身份。
   保留原服务/VM cgroup、独立角色账号、镜像摘要、TLS 和启动检查，失败不自动缩小预算或延长期限。
4. 执行原生命周期入口 `--scenario normal`，完整保留三轮保存与恢复；记录全部 CLI 参数、
   SDK/Redis/Firecracker/宿主版本和部署期限。不同部署期限的结果不能直接拿来做延迟排名。
5. 核对 `complete`、三项 `cycles`、每轮 `cow_source_after_guest_write` 的源文件未改写及原 backing pin；
   前两轮 `old_material_retirement` 必须同时表明旧 VMM 退出、旧材料确已删除、释放正额度且后继材料仍被保留。
   最终 `settlement` 必须来自原产品账本和物理观察，不能用操作被接受或公开状态文本代替。
6. 只有原入口给出 `product-gc-settled-exact-runtime-free-managers-exited` 才进入环境回收。
   先导出原报告、SQLite/Redis 及日志的受保护证据并保留摘要；确认原服务组为空、原 VM 域无进程、
   工作卷身份未变，再正常卸载并删除本轮创建的原工作卷，最后释放原 HostLease。未知结果保留现场，
   不使用强制/惰性卸载、全局 kill 或按目录年龄删除。

测试报告分别写「产品资源归零」「测试部署已回收」「剩余或未知资源」。普通测试中预置的特权忽略项
不计为实机通过；受控并行下通过与默认高并行失败也分别保留，不以重跑覆盖原失败记录。
这一正常链不代替其它故障选择、到期竞争或全称证明。

同一生命周期入口用 `--scenario` 明确选择 `normal`、`restore-activation-loss` 或
`restore-candidate-exit`。后两者复用受保护的激活观察门，先确认原持久激活标记与只存在于
最新 RAM 的变化，再丢失管理服务的激活回执。存活分支必须接续同一 VMM/netns 和来宾进程，
继续完成两轮恢复；退出分支只运行一个故障恢复周期，由隔离测试监督器先核对原进程身份、
持有 pidfd，再仅对该句柄发送退出信号并确认内核退出，不用 PID 缺席或超时代替退出。
随后检查公开 `StateLost`、同请求重放及管理服务重开后仍为同一结果、旧授权及本次恢复
凭据拒绝、原恢复记录/材料引用保持且未出现替代候选、另一用户会话不受影响，最后由公开
Destroy 和原产品流程完成 Cleaned、物理释放及账本结算。故障注入不修改账本或删除进程/
材料记录；退出本身不是释放位置或材料的凭据。该分支不认领正常两周期或任意故障后的
状态可恢复性，不能关闭存活分支的原断言。

E7 的 [迟到就绪回归](../crates/center/service/tests/business_authority/lifecycle_resume_races.rs)
使用真实 Redis 与原中心后台或查询入口。先保持同一 Resume 的旧就绪答复，再通过原
查询把 `StateLost` 保存到仍是同一键和版本的 Resume；在旧答复的原期限内放行，
核对旧就绪被拒、业务块字节及原额度保持、全文重放只返回原接受。已发布过 Running 的
查询分支还核对本次恢复的数据凭据已撤销。重开原 Redis 账本仍读回同一
`StateLost`，无需再次询问 Host。Host 退出与就绪来自受控组件输入，实机分别验收。

`restore-prepare-destroy` 先核原 LoadPaused 候选，再持同一 pidfd 暂停该 VMM 进程，
使原只读 API 观察暂时不可用。只有真实 Destroy 已进入宿主、原终止围栏已安装且原
Prepare 仍未完成时，才恢复这个进程供原取证/Stop 流程推进；SIGCONT 不等于激活 vCPU。
原另一会话的查询在该候选仍停止期间必须返回。随后复用已有 Cleanup 成功但 SQL 回执
未记录时的管理服务退出点，稳定读取原 Prepared/Stop 完整回执及精确进程退出；未决
Cleanup 阻止明细退休，不靠轮询碰巧抢在 GC 之前。重开后沿原 Cleanup 观察、公开
Cleaned 与产品结算完成收尾，不用缺失记录或测试信号冒充成功。

同一场景还在公开 Destroy 已接受、原 LoadPaused 候选仍停止的 `Terminating` 阶段，
以及实际产品回收后的 `Cleaned` 阶段，分别重放原完整 Resume 请求。必须返回原历史接受，
当前终止版本和阶段保持不变；同键改写期望版本必须冲突，数据访问和旧凭据仍拒绝。
前一重放之后继续检查原 Prepared/Stop 与没有第二次 Prepare/Activate，后一重放之后继续
核对最终资源结算，不能只凭两次 HTTP 202 宣称不会复活。这只覆盖原保留窗口内的重放，
不替代过期窗口、迟到物理删除或 TTL 竞争。

到期代表使用 `restore-prepare-expiry` 与 `restored-running-expiry`，第一会话初始寿命明确
为 75 秒，另一 owner 保持原部署寿命。不得改宿主时钟或发送第一会话的 Destroy；若到期前
未达到指定加载/运行位置，场景失败而不是跳过。依据原 Rust 中心审计中的实际内部终止键、
原寿命和完整操作历史确认后台到期，不能从经过了某段等待或公开查询自触发到期推断。
内部终止没有采样接受时刻，报告必须保留 Unsampled，不能伪造一个到期接受时间。

前者复用原 LoadPaused 候选暂停，在后台终止已到达时确认原材料使用登记与正额度仍保留。
为确定性覆盖原缺陷，加载中代表在期限到达前停止中心，观察宿主独立进入原 Resume 的
期限补偿后再恢复中心；不得用中心先发 Kill 的另一合法交错替代。中心的暂停只影响管理
服务，不暂停宿主时钟或修改寿命。到期加入原 Resume 的期限补偿，而不是另建 Kill；同一原生操作只能计数一次，但真实
重复 Prepare 或任何 Activate 仍须拒绝。仅在原操作已关闭运行资格且完整身份一致时撤去
进程暂停，让原只读 Prepare 观察完成；这不执行来宾激活。原终止围栏必须在 Stop 前生效，
并在 Cleanup 已完成、SQL 回执尚未写入的固定位置核对其成功回执及文件，再完成实际回收。
后者在原 Stop 派发后、物理效果前
让宿主管理服务退出，稳定核对到期后的原 VMM 和另一 owner VMM 仍在、来源文件完整、
使用登记和额度未提前清除，再重开原管理服务完成 Stop/GC。管理服务退出期间不承诺另一
会话的管理请求持续可用；恢复后仍须确认它保持原实例且可用。两者最后分别记录自动终止
完成与全局资源归零，不把它计入主动 Destroy 的操作耗时，也不替代其它到期/回收交错。

`normal --expired-window-replay` 在完整原三轮正常链及产品结算之后，另检查 E2 的窗口边界。
[窗口观察器](../tests/system/lifecycle_window_replay.py)只轮询原服务的当前窗口，等待产品按
原保留期、确认和关窗协议自然退休，不改时钟、数据库、保留期或原场景绝对期限。
退休后原 Create 原文和合法改参、旧 Resume/Destroy 须因过期窗口返回 Conflict（409）；
旧 Unload 及原/另一 owner 查询先查已退休会话，须返回 NotFound（404）。各接口只接受
自己的精确分类，不能把任意错误算作拒绝成功；旧数据令牌仍拒绝。原物理/账本结算须再次确认无新责任。
同配置重开两个 manager 后重复这些检查，原窗口不得倒退。

为排除“所有请求都拒绝”的伪通过，再用同一 owner、同一原序号和完整原参数，在原接口
返回的新窗口创建一次新的会话，确认实际 Running、首条 SDK 工作和原 VMM 身份。新键原文
重放须保持同一接受及同一 VMM，旧请求拒绝不能影响这个后继。最后通过原 Destroy、原
物理观察和产品结算确认后继收尾，之后才允许回收测试部署。原正常链的三轮、两 owner、
位置复用和材料检查均保留；附加创建/销毁的计时另列，不改写原三轮或第一次结算的时长。
本扩展没有故障写重试，不以 Stale 推断旧请求历史上没有执行。

新窗口验收按 JSON 类型核对重放接受，以及重放后和旧请求拒绝后的两次完整 Running
查询。字段顺序可以变化，数值相等的布尔或浮点值必须拒绝。观察器回归从原场景入口
读取受控 JSON 回执，覆盖回执与查询中的这些差异以及提前失败后保留现场的路径。

报告的 `known_sessions` 纳入已取得合法接受回执的后继会话及其当前已知接受。
窗口扩展失败时，`expired_window_successor_write_attempt` 保存后继最近一次 Create 或
Destroy 的完整操作键。尝试记录只说明客户端进入了发送路径。回执未知时该次接受记录
为 `null`，仍可从会话清单看到此前已核准的接受。失败后按已知身份保留现场。

[HTTP/Redis 组件](../crates/center/service/tests/business_authority/lifecycle_window_replay.rs)
另覆盖确认/保留期限/准确关窗回执三个独立门、同一 owner 尚被保留的旧窗口请求、不同
owner 的独立键域，以及原 Redis 权威重新打开后的拒绝前沿。其宿主终局证据是受控输入，
不算真实 VM 退出或完整 E2 实机通过；观察器自测同样不代替实际运行。每个层次的执行提交、
结果和未运行项分别在 issue/PR 记录。关窗与丢回包的组合仍需另验。

[Resume 并发组件](../crates/center/service/tests/business_authority/lifecycle_resume_replay.rs)
从受控宿主 Unloaded 结果和真实 Redis 账本出发，屏障后将同一完整请求两次交给原公开
HTTP 路由。正常对照核对两份相同的公开接受。故障对照让 Redis 实际提交，然后丢弃该
次写的答复，两个请求都得到未知，原结果经耐久重确认后由同键原文读回。推进到无法
读取的时钟后，全文重放仍返回原接受，同键改写期望版本仍冲突。原 Redis 负载、恢复
材料键、记录与额度只允许一次业务决定。宿主结果由受控提供方输入，KVM 恢复结果另验。

`restore-activation-destroy` 复用 E7 的原激活门，在原 MayHaveExecuted 已持久、实际
激活后的新 RAM 见证已取得、SQL 尚无激活回执时接受公开 Destroy。复用原只读候选观察，
核对完整 Resume/来源摘要、原激活标记、完整进程记录（包含 CPU 域）、位置/UID/网络/
cgroup 及 backing pin；不能把旧 Unloaded VMM 登记为这次清理对象。原门继续后管理服务
必须在既有激活回执前退出 86，随后只为精确终止收尾登记实际新候选，不称公开 Running。

重开原 Host 并持既有 Stop 门，同一 SQL 快照须有当前 Destroy/Kill、真实终止围栏及
全局唯一同源 Stop。原 Prepare/Activate 身份、完整 Full、寿命、正在使用的 pin/正额度
和原材料保持，另一 owner 的实际 RAM/文件工作负载继续。历史 producer End 或 producer
释放见证可以合法补齐，不将这类历史字段冻结成强一致要求，也不提前释放 live consumer。
放行后在原 Cleanup 成功但回执未入库的退出点确认完整 Stop 回执与原 pidfd 的内核退出，
再沿原产品 Cleanup/GC 达到 Cleaned；旧激活可仍未知或有同源迟到回执，均不能恢复终止
资格。两阶段旧 Resume 重放、异文冲突、同伴同源进展及最终资源/材料结算分别核对。
入口及受控自测不代表 KVM 已执行；本分支终止在首次恢复的公共 Running 之前，不认领
正常三周期、E7 存活恢复或全部 E8 交错。未知/失败保留原工作、材料、首错及 HostLease。

正常同伴在 Stop 门持有时及原会话 Cleaned 后，都按当前 Running 接受核对同一 RAM、
进程、前后文件和执行授权，并各推进一次计数；同伴寿命仍由原物理观察核对。
受控编排回归实际执行共享 Running 检查器：门持有期间停滞时不放行 Stop，Cleaned 后
授权变化时不自动 Destroy 同伴。失败 Unload 的原接受、结果及寿命检查继续保留。
初始观察也通过真实 SQLite 字节回执进入相同检查器；解析后仍核对完整身份、命令、
成功结果和原进程。重复 JSON 键、损坏回执或外来身份必须拒绝，未收回执仍保持未知。

宿主扫描公平性组件把“第五个请求获得工作名额”和“其创建完成”分开观察：第一轮四个
缺失模板请求持额，第五个不能进入；第二轮必须实际选中第五个，再于模板边界等待同轮
其它回调结束，避免材料维护的同沙箱工作许可竞争替代扫描测试。仍只执行两轮，保持
原成功计数、一次 Prepare、其余请求未被接纳和最终名额归零断言；不以额外扫描或延长
期限取得通过。这里不承诺任意并发维护下单轮必然完成，真实竞争的收尾另由对应场景验收。

失败卸载后继续原 VM 再退出，由同一入口分别选择
`continued-after-capture-exit` 与 `continued-before-admission-exit`。前者用受保护的
测试门，在原工作器 Ready 和 SQL 授权之后、Full Release 之前，核对完整动作、Full
摘要和真实工作器，再取消原等待；必须由该工作器自己持久记录 `NoRequest`，不能由
监督器写入结束事实。随后沿产品继续协议确认原 RAM、来宾进程、凭据和寿命未重置。
后者先保留合法来源及失败工作责任，在同一正式材料预算内触发下一次准入拒绝，并
核对确无新的本地 Pause/Full；若原合法回收使所需责任不再占额，须记录场景未到达，
不能暂停回收、降低容量检查或伪造记录来凑出拒绝。

两者都只对已核对身份并持有 pidfd 的原候选注入退出，检查 StateLost、同请求重放、
双管理重启、旧凭据拒绝及另一会话不受影响；历史 `OriginalContinued` 保持不变，
没有替代加载，也不能先清 pin 或退额。最后必须沿公开 Destroy 完成产品回收。
两种资格分别登记到达证据：未准入路径不得借不存在的 Full，已有捕获路径不得借旧
Resume 围栏。存活、错误工作/围栏/进程、观察未知及观察期间终止的拒绝另由确定性
组件覆盖。新增场景的实际执行状态按精确候选回执判断，不由入口存在推断通过。

再次卸载的组件必须经过公开的 create→unload→resume→失败卸载继续→新键 unload，
同时核对原历史和接受结果；不能只手造已接受意图后调用宿主准入。受控 Host 必须区分
旧 Create 与当前 Resume 的真实观察来源，错误来源返回 NotCurrent，不能对任何旧
Create 都返回 Observed 而掩盖路由错误。新的运行观察应核对已有继续事实，不改写历史。

续期组合在同一公开链的 Resume 与失败卸载之间加入原 `set_timeout`：续长后越过旧来源
期限但尚未到当前期限时，新键卸载仍可接受；缩短后即使旧来源尚有效，到达当前期限
也必须拒绝。核对原来源和继续历史不变，并保留错 owner、错全文、终止抢占及迟到观察
的拒绝条件。需要以真实 Redis 组件区分修复前后的同一断言；不把这项组件结论记为
真实虚拟机或任意续期交错的形式化证明。

在途数据写入代表复用正常两会话入口中的原 VM。先发送一个声明正文尚未完整的真实
上传，实际读回已写前缀，并核对原持久 route 与仍存活的精确中继。卸载撤销后，调试
屏障只停在该中继原停止流程之前；必须观察后台确实推进了同一完整卸载请求并因尚未
排空返回 Busy，而非在后台尚未运行时检查一次数据库。屏障期间不得派发 Freeze/Seal，
旧授权必须拒绝；放行后只沿原停止/等待与许可释放流程，再完成捕获、重启和恢复。
恢复后核对真实前缀、旧凭据拒绝及新凭据可用。上传没有发送最后一个字节，不报告上传
成功、原子写入或自动重传。独立 body/relay 两种释放顺序另由实际 SQLite 与子进程组件
覆盖；组件通过不能替代这一物理代表。屏障仅用于隔离调试验收，不提供退出或业务资格。

未知加载与终止的组件分两阶段检查。第一阶段保持 Prepare 未知，销毁/到期及重开不能
清除原加载责任或 backing 引用；此时阻塞可以是正确行为。第二阶段解除故障，通过原
只读恢复入口提交同一 Prepare 的确定观察，必须接续原停止与清理，不能再次 Load 或
Activate。分别核对显式 Destroy 与到期补偿，以及来源摘要/代数错误的拒绝。Resume 的
补偿清理计划排除已确定回收的旧代资源时，还须验证存活、未回收、当前代和记录缺失的对象仍被
保留，并运行原正常恢复及再次暂停回归。受控物理提供方的组件结果与实际 LoadPaused
回执丢失场景分别报告。

上述有限代表使用同一实机入口的显式 `--scenario`，默认 `normal` 不变：

| 选择值 | 实际到达点与接续要求 |
|---|---|
| `data-drain` | 首次卸载前持有实际上传中继；原驱动已经尝试推进但尚未排空，不得派发 Freeze；结束后按正常链恢复前缀 |
| `unload-replay-connections` | 在首次 Resume 后保持两个独立租户的原 SDK 命令流。旧 Unload 原文重放和同键改文拒绝后两路继续工作。当前 Unload 触发原目标 relay 的撤销与排空门，同伴原流继续响应 |
| `capture-freeze-receipt` | 原 Pause 已返回、SQL 尚未收到回执；重开原管理服务，保留同一 VM 与原卸载责任（E3） |
| `capture-freeze-receipt-destroy` | 原 Pause 已返回、SQL 尚未收到 Freeze 回执时，公开接受 Destroy；用同一 SQLite 读快照核对原 Kill、待回执 Freeze 和原材料责任。在持久接受原 Kill 后恢复同一 VMM 应答，并观察终止围栏、同源 Stop、原进程退出、旧请求重放、同伴继续及最终 GC（E8） |
| `capture-freeze-receipt-expiry` | 保留原到期期限，由仍在运行的 Center 自动接受终止。审计重启后先确认原进程的监听端口，按原截止时间观察实际到期，再沿同一 Kill、围栏、Stop 和 GC 路径验收（E8/E15 的一个窗口） |
| `capture-measurement-partial` | 当前 CoW 路径在 Memory 整文件克隆完成后、目标摘要尚未读完的实际 `Measuring` 窗口注入；原工作器记录真实 Returned End，失败后继续原 VM，再显式销毁，不称第二次 Unloaded，也不把该事件称部分复制写入（E3） |
| `capture-seal-receipt` | Full 包和原物理完成记录已发布，SQL 尚未采纳；按原工作核对完整材料并接续，不能仅凭目录存在授权恢复（E4） |
| `capture-stop-receipt` | 材料已采纳且原 VMM 已确切退出，SQL 尚未收到 Stop 回执；重开后按原责任完成卸载（E5） |
| `restore-prepare-receipt` | 原候选实际 LoadPaused，SQL 回执和激活标记尚未记录；接续同一候选 PID/代数/VM，不能重新加载来源（E6） |
| `restore-prepare-destroy` | 在同一 LoadPaused 候选的观察暂不可用时，经原公开接口接受 Destroy；先确认宿主终止意图及真实终止围栏，再取得原加载事实并沿原 Stop/GC 收尾，禁止第二次加载或激活（E8） |
| `restore-activation-destroy` | 实际激活及新 RAM 见证之后、激活 SQL 回执之前接受 Destroy；同源终止围栏/Stop、pin/材料、同伴进展及原退出/GC 分别确认（E8；实机待验收） |
| `material-retirement-restart` | 原 A 已按固定计划实际删除、SQL 仍为 Retiring 时同步重启管理服务；同一计划结算，当前 B 完整并合法恢复，最后产品 Destroy 退额（E10/E11/E13，G7） |
| `unload-receipt-restart` | 首次完整 Unloaded 回执在回复头之前截住；只强停中心、审计同一待办且未保存结果，再显式丢弃并恢复；故障窗口 Host/Redis 原进程保持，前后计划读取分列；接续原 A/B/C 三代、位置复用、材料与最终收尾（E13 的一个中心回执窗口，实机未执行） |
| `material-retirement-late-receipt` | 另一 owner 保持占用旧位置；旧材料实际删除后，压住原回执并验证占用者的原 guest RAM/进程/凭据和文件读写，放行后同一计划结算，再沿两会话原 Destroy/GC 退额（E9 的回执代表） |
| `slot-reuse-late-stop-delete` | A 卸载后恢复，经原 Destroy 在 CleanupVm 成功、SQL 回执未记录的退出点保存真实 StopVm/CleanupVm；恢复并完成 A 的产品 GC/退额后，B 实际复用该位置。停下原 Host，用同候选的受信助手重放两条旧命令，独立核对 B 与账本，再恢复原 Host、读写原 guest，最后销毁 B 并退额（E9 的动作重复代表） |

迟到材料回执代表沿原两会话与两位置预算执行：来源会话恢复到另一位置后再次卸载，
另一 owner 一直保持原占用。原门先核对实际删除完成、完整 work/plan、已采纳的后继材料
及仍为 Retiring 的完整额度；只读观察器在此时固定基线。门内和原回执结算后分别通过
同一 SDK 读回并推进原 RAM-only 见证、读写原磁盘标记，核对 guest PID/start、RAM/激活
见证、凭据及公开 Running 不变；同时比较原宿主 PID/start/boot、运行代、磁盘/网络/
cgroup 身份、其它材料记录与账本预留。只有原完整命令放行后的 SQL Settled 才算结算，
门的命中、发出 release 或路径缺失均不单独算通过。两会话最终须由产品 Destroy/GC
完成物理与额度收尾，之后才退休本次精确门文件。

该门的基线位于实际删除之后，证明范围限于后续迟到回执；不声称已经覆盖迟到 stop、
迟到 delete、B 在删除前后的全部物理变化、项目配额的任意交错或完整 E9。安装测试门
会在进入该窗口前按原实现重启 Host；门内保持同一 Host 进程与配置，不把这次准备重启
写作 E13 故障恢复。未知、身份变化或期限耗尽保留失败报告、原责任和未确认的资源，
不能刷新基线、放大预算或替换为一次正常场景。实机结果按精确候选和原批准输入另记。

迟到 Stop/Cleanup 代表另需 `--stale-probe <同一制备 target/release/examples/stale_host_actions>`
及 `--stale-probe-sha256 <批准制备清单中的 SHA256>`；使用唯一制备入口原有的 debug assertions
构建，不能拿另一个候选助手或缺失退出点的普通 release 替代。保存动作时核对完整公开
Destroy/原 Host intent、本地操作、原 Prepare resource、当前代 VM/epoch、成功 Stop 的
PID/start 回执及尚未记录的 Cleanup 回执；动作缺失、退出码不符或历史先被退休均失败，
不重新拼装命令。A 的原回收和退额完成后才让另一 owner 复用，同一 position 还须直接
接续旧 VM（expected_previous），否则不能算覆盖此代表。
生命周期请求采用协议 4，原生 WorkAction 采用协议 1。原 Prepare/Stop/Cleanup 的资源
均须与同一来源 VM 的 resource_id 一致。保存动作时，公开接受、Host 版本、本地操作、
终止 epoch、命令和 Stop 回执的身份字段须保持 JSON 整数类型。Cleanup 回执未登记
要求原列为 SQL NULL，已存储的 JSON `null` 会拒绝并保留原故障现场。

重放期间所属 Host 保持停止，助手初始化、传输、超时或格式失败不能通过。原助手把
两条动作的 `Unknown` 或 `DefinitiveFailure` 汇总为未成功。独立核对原 node/claim
元数据逐文件身份与摘要不变、原 B 的 PID/start/boot、UID、netns/cgroup/磁盘身份
以及只读 SQL 的代数/凭据/额度/其它来源不变；恢复原
配置 Host 后，再通过同一 SDK 凭据读写原 guest RAM 和磁盘标记。此处是已经正确回收的
原命令迟到重复，不覆盖第一次物理删除与位置释放的任意竞争，也不把准备停启写作 E13。
观察证据不足时保留两会话、原输入和责任；最终须取得两次产品 Destroy/GC 及零额度证据。

有序到期保留 TTL 前的原冻结观察。Center 持久接受自动终止后、Host 重开前，
用现有观察器在 Host SQLite 复查原 Freeze 回执为空、Full 未放行、原材料责任及原端点。
报告保存 `freeze_after_expiry_acceptance`。复查失败仍保留原自动接受，停止终止接续。

在 `capture-freeze-receipt-destroy` 的 Host 重开前，以当前 Destroy 版本和新键尝试 Resume，
要求 409。原样重放 Destroy 须返回同一完整接受，仅改 `expected_version` 的同键请求须返回
409。每次请求后核对完整公开 Terminating 视图。Resume 拒绝及 Destroy 重放检查后，分别
复查同一冻结窗口、原 VMM 端点、待回执 Freeze 和 backing pin/正额度。任何一处失败均
保留已取得的接受和观察记录，停止后续 Host 重开与 Stop 放行。

捕获点复用原第二次卸载，LoadPaused 点复用原第一次恢复；不为每个错误码新建虚拟机。
命中故障开关、退出码 86、发送 gate 命令都不是通过条件，仍须比对完整请求、动作、
来源、实际工作器/进程与持久记录，并完成各分支的公开结果和原产品回收。测试控制文件
仅在原物理完成及产品 GC 后核对原身份退休；未知或失败保留原始证据。

E4 的 [SQLite 登记回归](../crates/host/controller/service/src/controller/lifecycle_inbox/source_work/tests/end_pipeline.rs)
在原 Seal 与捕获结束记录已入库后，对同一 `CommitSnapshot` 回执注入实际 SQLite 回滚或
实际提交后的结果未知。重开须保留原材料和额度。回滚分支没有登记或普通 Stop，未取得
确切观察时继续保持未知；已提交分支不再次观察。接续时只保留一份原回执历史，普通 Stop
绑定原 VM，且确认原物理位置释放后才可读到 Unloaded。VMM、文件及释放的输入由受控
夹具给出，实际材料发布与实机回执仍按 `capture-seal-receipt` 单独核对。

实机 Redis 等待预算通过公共参数 `--redis-operation-timeout-ms` 显式配置，默认 1000，范围 1–60000 毫秒。先定位同步落盘、调度或资源争抢；确认为部署负载与预算不匹配时，才根据证据选择该环境的值，不能因失败直接加大。参数在创建资源前校验，进入原中心配置及其摘要；生命周期报告的 `measurement_identity.redis_operation_timeout_ms` 核对并记录实际值。它不改变 `appendfsync always`、写前后健康检查、未知结果围栏、HTTP 状态断言、请求/场景期限或寿命，也不允许重试未知写入。该值是存储操作的等待配置，不是整个 HTTP 请求的硬墙钟上界；一次查询可包含多次顺序确认，验收须同时检查外层期限。某一环境通过不能说明任意存储负载都满足该预算。

### CoW 文件与恢复组合

固定候选先核对运行根、store、恢复私有目录所在的同一实际挂载、reflink 和项目配额
能力；普通测试沿同一受支持文件系统建夹具，不用 skip 或复制回退让不支持环境通过。
能力不符须在放行捕获/恢复前明确拒绝；能力预检不能代替每次实际克隆/同步错误处理。
初始化须实际完成私有双文件 clone/读回/同步/精确删除，之后才发布 version 2 布局；
旧 version 1 拒绝且无自动迁移。对原公开 `reopen` 检查正常打开→同设备不同 bind mount
拒绝→卸载该别名后恢复正常，原布局字节不被改写；mount ID 仅在当次 FD 上观察。
探针或后续发布失败后保留原目录锚点/部分文件，不能自动清空后伪装为首次初始化。

E11 的[回执目录同步对照](../crates/host/runtime/src/snapshot_completion.rs)分别覆盖材料完成
和原 Full API End。测试使用同一目录的 `O_PATH` 描述符，让原文件完成重命名、最后的
目录 `fsync` 返回内核 `EBADF`。此时最终路径已有原字节，使用该描述符读取仍须失败。
以正常描述符重开后，由原读取入口同步目录并读回同一 inode、相同字节。整个过程
保持独立键并核对暂存不存在。组件结果约束文件读取与同步，SQL 收件、停机和产品实机
另行验收。

真实文件检查覆盖 state/RAM/磁盘的原字节、完整长度/摘要、稀疏区间、不同 inode、单链接、
原属主及只读/可写模式。分别改写源与目标、unlink 一方后核对另一方仍保持原内容；
测试可由自身文件的可信属主显式改权限制造写入，不放宽生产封存模式。覆盖重复目标、
符号链接/硬链接、替换、跨挂载/不支持、配额不足以及第二个文件失败，保留已创建文件
和原工作责任。源 stamp（含时间字段）按原判据检查，观察到合法变化时先分析裁定，
不能为测试通过直接删除检查。

E11 的[项目配额克隆对照](../crates/host/runtime/src/snapshot_store_tests.rs)在批准的私有
reflink XFS 卷上运行。准备一个非稀疏的 2 MiB 来源和同一挂载上的两个空 store。
用原配额工具分别读回项目标签、继承、硬限、实际用量及卷空闲。受限 store 采用
1 MiB 项目硬限且留足 inode，健康 store 使用另一个能容纳完整克隆的项目。
通过 `SANDPROOF_UNIT_CLONE_QUOTA_SOURCE`、`SANDPROOF_UNIT_CLONE_QUOTA_STORE`
和 `SANDPROOF_UNIT_CLONE_QUOTA_CONTROL` 提供三个规范绝对路径，再显式选择：

```sh
cargo test -p sandbox-runtime --locked --lib \
  snapshot_store::tests::actual_project_quota_clone_failure_with_healthy_control \
  -- --exact --ignored --nocapture --test-threads=1
```

受限项目必须到达原 `BeforeClone`，记录实际 ENOSPC 或 EDQUOT，且没有完成克隆或发布。
不调整限额，使用同一个来源 FD 在健康项目用新键完成克隆及同步，核对源摘要、独立 inode
以及受限项目的原部分文件仍在。再次读回两项目和卷的用量，与固定提交的真实测试输出一并
保留。原双路径的配额负例仍可独立运行。本对照只验证文件层克隆与保留责任，产品继续运行、
数据库记账和最终回收须由各自实机场景取证。

E11 的[清单短写对照](../crates/host/runtime/src/snapshot_store_tests.rs)以单独子进程运行
`actual_manifest_short_write_retains_stage_and_allows_healthy_publication`。原 XFS 三件
材料可写入并克隆，同一子进程的 `RLIMIT_FSIZE=128` 与忽略 SIGXFSZ 只作用于该进程。
原发布入口须留下清单的 128 字节前缀并返回 EFBIG，原 staging 和已测材料保持，旧键
不能打开或重新接管。提高该子进程上限后，以独立新键用同一源材料完成发布及读回。
重开 store 后用原有计划精确回收残件，保留新包和原来源。只验证文件层短写及收尾，
主机空间/配额、数据库责任和真实 VM 的结果各自验收。

捕获故障点须对应真实克隆前后、目标摘要读取、同步与发布窗口；不能将摘要读取进度
标成复制写入。恢复失败不得发布 Loaded/Ready、解除 source pin 或回退另一个 capture。
事件选择使用同一 `SnapshotArtifactEvent` 及原 artifact/work 身份；`Cloned` 不等于
`Synced` 或完整 bundle 发布，Measuring 的已读/总字节须来自原目标而非测试自己推算。
该中途摘要门只接受当前 schema 2、`measuring-cloned-artifact` 阶段和
`0 < measured_bytes < total_bytes`，不保留旧 `capture-copy-partial` 选择值或 copied 进度别名。
历史 #712 的逐块复制故障证据保留原提交身份，不改记为本次克隆窗口已经通过。
一次固定候选的定向真实生命周期仍检查 RAM-only nonce、guest 进程、磁盘和原运行身份、
位置/材料回收；恢复后写入不得污染封存来源。已有工程链只能按实际输入范围复用，
不将旧逐块复制路径的实机结果直接记成新 CoW 路径通过。

小样分别记录逻辑长度、实际分配/共享块、后续写入增长、配额结果、读写量和耗时；
保留 Firecracker Full 写 RAM、目标全量摘要读取的成本，不预设零读写或加速倍数。
普通/文件组件、真实 KVM、形式证明及完整论文矩阵分别报告；本项不提前回收仍被运行
VMM 使用的材料，自动回收按下述材料级判据验收。

### 后继接管后的旧代材料回收

确定性组件须覆盖后继未完整发布/未持久登记/提交未知、普通暂停失败均保持 A；合法
B 接管且全部原使用结束后可以退休，不能以全部拒绝满足安全。beginRetire 与 claim/
新引用的交错在同一 SQLite 事务只能有一方成功；原 loader、activation、Full worker、
private backing、位置或其它 pin 未决时拒绝退休。真实结束必须完整匹配原材料/代次，
并检查原释放事实在后继 Unloaded 事务固定，不能由位置最新记录或当前终止证书补造。

E11 的[提交结果丢失对照](../crates/host/controller/service/src/controller/lifecycle_inbox/source_work/tests/material_retirement/commit_reply_loss.rs)
从原应用入口触发删除许可与结算的 `CommitUncertain`，分别重开已提交和已回滚的 SQLite。
未收到确认删除许可时不调用删除端。重开后，有固定计划则继续同一计划，确认回滚且无
计划后才重新询问。已结算不再次删除或退额，未结算时保留原占用并用同一计划重试。
新运行代的 backing、凭据和原释放记录须保持。Host 回执由受控提供方给出，
本对照验证 SQLite 与应用编排，真实删除和 VM 观察另行验收。

Retiring 提交前后故障、部分删除、删除完成丢回执、管理重启及重复/迟到回执均沿原
work/plan 继续。核对错误身份不能删除后继或复用位置，后继再演进/续期不使合法旧计划
损坏或不能结算，结果重放不双退额。旧 SourceWork/inbox 历史和消费标记仍可查询/
重放，旧 Resume 不重新加载；直接使用当前严格内部格式，旧开发数据拒绝且不迁移。
逐项核对源包、private backing、在途克隆和收尾的原预算；Retiring 未结算仍全额占用，
回收受阻时按原容量拒绝后续工作。逻辑退额与共享物理块释放分别报告。

E11 的[实际 unlink 失败对照](../crates/host/runtime/src/snapshot_material_retirement_tests.rs)
用已批准 Linux 宿主的私有挂载命名空间，将原 Memory 文件绑定挂载到自身。原文件
身份和已保存计划须继续匹配。真实退休先删除 State，在 Memory 的 unlink 返回
`EBUSY` 后停止，保留原 Memory、Disk、原回执标记和另一键的材料。移除本用例的
私有挂载后重开 store，用同一份序列化计划完成回收，重复执行仍成功。组件结果只
约束文件和原计划，产品层的持久责任、配额和 VM 证据另行验收。

G6 只扩展唯一 `normal`：产生 A→恢复 R1→B→恢复 R2→C→恢复 R3。在每次 Resume 前
沿当前完整包锚定 C6 原目录/文件身份，真实 guest RAM/进程/磁盘推进后全读原五个文件，
关闭观察 FD 才开始下一次 Unload。B/C 完整接管后，在会话仍未终止时用原 SQLite 的
只读一致快照观察旧材料 Settled、固定原计划/回执及原预留结算，再核对原精确路径已
删除和当前来源完整。观察不能停止/重启 manager 以碰巧制造窗口，不持旧 FD 阻塞 GC，
也不把路径缺席当作结算。正常收敛后的旧大文件数量不随完成轮数增长；当前来源须仍
合法恢复并延续原见证，最后通过公开 Destroy 完成原产品回收和总账结算，环境收尾另记。

G7 在同一入口选择 `material-retirement-restart` 回收中断/管理重启代表：B 的 Unload
已接受后先等待明确同步点，不以 public Unloaded 作为到达原删除 gate 的前置条件。原计划已经 SQL
持久且物理删除完成，但尚未记录结算；部分删除由组件覆盖。监督器将生产 gate 与原
work/plan、原 capture key、raw-plan 长度/摘要及真实 source resource 对上；同一只读
SQLite 事务按 B 原 accepted key/version/intent/capture 及 A closure 的后继绑定核对
B 已持久接管、Retiring 仍占额度，再全读 B 完整材料。原 manager 均已确切停止、
新 manager 尚未启动时，沿同一重启流程再次只读核对 A 仍为 Retiring、原 raw plan/
closure/claim/release facts 不变且完整占额；此刻已 Settled 表示未取得中断切点，必须失败，
不能记 G7 通过。检查成功才重启同配置 manager。consumer
等待 ready 使用原操作/总场景期限，producer 的 post-delete timeout 不从 arm 时提前消耗。
原 one-shot consumed 必须在
ready 之前持久，重开保留相同测试环境变量，让真实删除重试核对同一 consumed 后不再
等待；不能跳过原物理身份检查。重开继续同一固定计划并到达 Settled 后，再要求原
public Unloaded 与完整后续链，不能由 gate/SQL 观察伪造公共成功。旧请求/原 claim 不变，当前来源可恢复，最终 Destroy
结算；不以退出码或测试 gate 文件作为业务完成凭据。其它交错由上述确定性组件覆盖，
不展开任意排列或重复整套论文矩阵。实际执行和首次失败仍绑定精确候选保存。

### 同一性质拒绝的错误版本

隔离副本分别引入：捕获失败就杀原 VM；快照未提交先 stop；激活未知后重新 load 旧来源；检查引用后无保护删除；load 返回立即释放 backing pin；超时/进程查询缺席即退额度。负例必须通过语法/抽取并到达错误分支；预期证明目标不可满足或同一可执行性质产生反例，不能把编译失败、环境超时、改弱断言当拒绝成功。不把错误版本合入生产。

### 论文证据与环境

普通单元/组件/CI 在测试机 ning，形式化验收在 msra；地址、路径和凭据仅存私有操作记录。KVM 场景使用按开发指南批准的专用隔离环境，运行前核精确候选与全部资源；不得把普通证明机默认当特权 VM 测试机。所有原始证据保留，按同一输入复用已有检查而不混用不同版本。

LC-G1–6 的全称证明、LC-I1–10 实现连接与 E1–E16 实测分别报告。额外统计真实证明覆盖、外部条件/自有可信适配的代码规模及剩余缺口；错误率/延迟/开销不预设结论。与已有系统比较时固定版本和能力边界，公开报告、历史已修错误、本地模型候选和真实产品复现分开；不擅自测试外部生产云。

## 1. 系统场景

| ID | 场景 | 通过依据 | 主责 |
|---|---|---|---|
| S01 | 原客户端创建、连接、查询、销毁 | 同一实例；真实停止后才返回销毁完成 | C+A+B |
| S02 | 多次命令、后台进程、输出及非零退出 | PID/句柄、输出和退出码正确，后台任务不会被误重复派发 | B+C |
| S03 | 上传下载、修改系统文件、安装依赖 | 私有系统可写、共享基础镜像不变、宿主文件不被越界修改 | B+C |
| S04 | 两用户、两沙箱交叉访问 | 未授权管理、命令、文件和网络请求拒绝，资源不混绑 | A+C+B |
| S05 | connect、set_timeout 与到期 | 延长/缩短语义正确；旧定时任务不会销毁已续期实例 | A+C |
| S06 | create 与 kill、并发重复 kill | 不发布虚假成功；最终无运行残留，无误杀 | A+B |
| S07 | VM 启动后回执丢失、重复派发 | 恢复认出同一资源，不再启动第二台 VM | A+B |
| S08 | controller/worker 在关键窗口重启 | 提交前无外部动作；提交后能重放/对账；未知结果不丢失 | A+B |
| S09 | 旧资源清理迟到、标识被系统复用 | 只处理绑定身份，不影响其他或新资源 | B+A |
| S10 | 禁网、公网/静态规则与资源限制 | 实际探测不能绕过策略，不能访问宿主管理或其他沙箱 | B |
| S11 | 磁盘/配额不足、恶意大输出或文件 | 新请求合理拒绝，收尾仍有空间，宿主与其他沙箱不受污染 | A+B |
| S12 | 客户端超时及命令通道断开 | 状态未知可观察，不自动重复执行有副作用命令 | B+C+A |
| S13 | Dockerfile/OCI 构建、模板创建、执行、评分与清理 | 原环境定义经通用模板链准备，不按题目追加产品行为；全新实例、原解答/评分、真实资源与精确收尾；报告实际适配范围 | B+C |

每个测试至少关联一个场景或明确缺陷。新增测试只补实际需求或缺失证据，不无限扩展矩阵；成功、拒绝、未知、失败与未运行分别报告。

S02/S11/S12 的命令输出验收采用持续流策略：超过旧累计上限仍完整成功且只派发一次；同时保留请求、文件和一元回复的边界测试、断线重连、背压及撤销测试。宿主辅助工具另测 stdin 阻塞、双输出互堵、无输出不退出、stdout/stderr 超量、早退、正常退出与原进程精确回收；未知退出保留额度使用受控观察点测试，不冒充真实不可中断内核故障。实机启动/初始化、网络观察、启动首帧和销毁收尾须绑定同一提交并检查残留；这些工程验收不代表形式化证明。

选定实机入口复用[外层监督器](../tests/system/server_slow_boundaries.py)的 `--command-output-only`：两个全新隔离 VM，固定同步/异步 SDK 各收完整 33 MiB 输出、核对单次派发与模板启动首帧，然后按原 VM/目录/网络/cgroup 身份销毁并检查残留。该选项不运行原慢文件场景；不冒充完整故障矩阵、完整题集或真实不可中断进程故障。

## 2. 模块与故障检查

| 模块 | 基础/组件重点 | 相关场景 |
|---|---|---|
| A：核心与持久服务 | 顺序拒绝、归属、同键改参、旧代数/尝试、重复回执；真实 SQLite 提交前后、不确定 COMMIT/ROLLBACK、缓存差分与恢复 | S01、S04–S09、S11–S12 |
| B：宿主与数据执行 | 固定资源身份、目录替换、持有者排空、未知观察、磁盘/网络/限额、迟到清理、上传与中继收尾 | S02–S04、S07–S12 |
| C：客户端与公共框架 | 固定 SDK 字段/错误/默认值、get/list 筛选排序分页、寿命、命令/文件协议、模板及 Harbor 全链路 | S01–S05、S12–S13 |

并发使用屏障和明确故障点，时间边界使用可推进时钟。基础检查不创建产品 VM，不访问付费模型或 E2B 云服务；命令见开发指南。功能测试不产生证明结论。

串行边界诊断用[应用组件夹具](../crates/host/controller/service/tests/application_lifecycle/contention.rs)：两位置完整配置、真实 SQLite、受控宿主与时钟。屏障将一次准备操作至少阻塞 25 ms，分别观察另一实例的正常/过期鉴权、续期和到期清理；比较新库与 12 次创建/销毁/维护后的检查点，输入尾上限固定 64，并核对实际裁剪。运行 `cargo test --locked -p sandproof-controller-service --features contention-diagnostics --test application_lifecycle contention:: -- --nocapture`，输出请求、锁等待/持有和受控工作执行耗时；基础检查也覆盖默认关闭及显式开启两种编译。数字不是实机宿主成本或吞吐承诺，不设置平台相关的性能通过阈值。慢操作的等待影响须如实记录，但不能据此取消安全锁；并发优化需另行决定。

### 持久化、身份与有界运行（历史组件流水）

详细历史组件回执与精确提交见 [既有组件验收流水](testing-plan-component-log.md)。

## 3. Linux/KVM 验收

实验性 Rust 来宾（`#311`）的隔离重启与组合验收已独立拆至 [Rust envd 验收清单](testing-plan-guest-envd.md)。

## 4. 通用模板与 Terminal-Bench

当前使用[冻结的 2.0 兼容回归](../benchmarks/terminal-bench-2.0-suites.json)，题集与批次大小由配置选择，使用通用模板链，不按题目增加产品逻辑。已登记解答修补只在评测层显式启用、核对原脚本摘要并单列结果，原评分/资源/时限不变。2.1 原题全部 89 题为发布前待办，其完整锁和[配置](../benchmarks/terminal-bench-2.1-suites.json)保留；不把旧成绩或修补版结果合并为原题通过。[评测入口](../benchmarks/README.md)维护版本锁与命令。

- 先核对固定 Harbor 与 SDK 联合依赖，再固定全题集 ID、任务文件、环境/原解答/原评分和资源/阶段时限。
- 用户 Dockerfile/公开 OCI → 通用构建转换 → 不可变 Ready 模板 → 全新沙箱 → 原初始化 → 标准解答 → 原评分 → 销毁与精确残留检查。不得为某个题目改产品行为。
- 产品功能以[自助模板链](../tests/system/template_self_service.py)、[公开 OCI](../tests/system/server_public_oci.py)和[通用题目监督](../tests/system/harbor_generic_chain.py)验收；选定真实 Dockerfile 多阶段、ENV/WORKDIR/USER、CMD/ENTRYPOINT、错误产物和发布/清理故障也须覆盖。
- 原题资源与阶段时限不能静默放宽；资源不足、网络外部依赖、原解答/评分问题和系统缺陷分别归因。初始化/标准解答退出 0 不足以通过，还须原评分 reward=1。
- 所有固定任务均进入报告，不删失败或未运行题。版本、原始/本地修订模式、环境变体和跨提交结果分开；修订必须列出改动与原因。
- 正式题目与构建服务在同一宿主配置下核对资源争用、同租户/跨租户容量拒绝及收尾；普通串行实跑不表示满载压力通过。
- 先以少量诊断任务打通完整链路，再跑固定全集；不要求接付费模型。每次重构重跑受影响合同与系统场景，阶段晋升按开发规则执行。

本阶段先验收少量 2.0 兼容题与真实自动检查，全部兼容题和 2.1 原题全量未运行不计完成。人工诊断可按 owner 要求跳过外部网络阻塞并在独立身份中换题，不分析或修复网络；原非成功状态、实际范围和精确清理仍由自动报告保留。固定自动回归不动态换题，不能靠跳过得到正式绿灯。特殊单次晋升豁免只记录于对应 PR。

稳定晋升配置：2.0 `ci` 配置两题 polyglot-c-py、db-wal-recovery；原解答和原测试断言保留，只在独立派生任务中用预装 Python/pytest 替换联网评分启动。使用不可变干净模板、全新沙箱和私有工作盘，禁用公网；不复用解答后的磁盘或旧成绩。结果为 `prepared-ci` 环境及 `ci-preinstalled-v1` 评分启动变体，不是原环境、原评分启动或通用模板构建的验收。鉴权、故障恢复、流式边界仍由相关定向测试检查；构建/镜像/平台安装工具改变时补通用构建实机测试并刷新受影响模板。完整 2.1 原入口 89 题在网络合格主机上作发布前验收，不阻塞每次晋升。

当前检查为 `E2E / terminal-bench-ci`，专用 App 已接通，两级晋升的实际规则见[开发指南](../CONTRIBUTING.md#5-github-配置)。部署/更换时须在同一精确提交上实测两题成功、真实评分失败及随后干净成功，绑定模板/评分依赖清单摘要、候选二进制和基线，独立核对清理；缺包不回源、不跳题、不伪造通过。证据留 #14，不在本页维护另一份运行进度。2.0 smoke 四题、十六题及全量入口保留供显式扩展验收，不混用预装和通用构建报告。

### 配置题集自动验收判据

- 每批大小由批准配置确定，题内串行；使用锁定的 OCI 或原 Dockerfile/context 经通用模板链准备。2.0 的原解答/已登记修补模式固定且分批隔离；2.1 只能使用原解答，不接付费模型，不修改原评分/资源/时限。
- 每题评分 reward=1，且原沙箱、构建、服务、代理的进程/网络/cgroup/jail/磁盘均精确收尾。少题、非零退出、超时、失败或清理未知均不得绿灯；检查名称独立为 `E2E / terminal-bench-2.0-compat` 与 `E2E / terminal-bench-2.1`，手动覆盖另加 `/ diagnostic`。仅配置全部选中题通过才成功；完整锁全部通过才记全题集，兼容版不能称原题全部通过。
- 候选/基线提交、配置、工具及任务逐文件摘要固定；每批报告记录可启动模板摘要。分批汇总结果先持久保存，再回收该批已确认的私有产物。
- 普通 CI 与 KVM 共享准入锁；先暂停新准入，等待全部原任务退出才独占，不能取消已有任务来冒充空闲。只有所有验收资源确认停止后才释放自己的标记。
- 准备与批次使用独立 systemd 单元；管理服务重启接管原身份，不盲目重复提交。启动回执未知且单元无法认出、清理未知时保留原占用，发布失败并要求核对；回写终态丢失只重试同一检查，不重新跑 VM。
- 实测真实成功、失败和随后干净恢复，并验证原单元接管、管理凭据不进入准备/批次/来宾、外来资源不被清理。组件故障夹具不能代替这些宿主验收。
- App 授权、受控安装和两级晋升门槛部署以对应 issue/PR 实测为准；保护要求专用 App 的精确检查名称，手动 `/ diagnostic` 或其他 App 同名检查不能代替。未返回成功不得晋升，不配置空绿色工作流。安装、私有配置与安全边界见[CI 运行环境](ci.md)。

## 5. 中心与宿主既有工程验收

本节定义 #292 的必需验收；下方区分已接入的组件检查和仍需实测的完整链路，脚本存在不表示场景已通过。合同依据见[中心与宿主高级操作](module-contracts.md#中心与宿主的高级操作合同)，性质与外部条件见[验证设计](formal-verification-design.md)。首先在同一物理 KVM 主机运行中心、Redis 和一个真实节点，各自独立进程/账号/目录，经版本化双向认证 HTTPS 通信；不使用同进程调用、免鉴权或免持久化替身冒充真实闭环。多台真实宿主另立后续任务，关单范围见蓝图。

普通隔离 CI 已在现有 SDK 合同任务内接入 [check-distributed-contract.sh](../scripts/check-distributed-contract.sh)，使用固定真实 Redis、专用回环数据目录和受控节点/时钟/证书运行下列组件检查；不增加任务检查名称，不访问 KVM 或生产凭据，Redis 不能全由假库替代。脚本包含共享身份、真实 TLS、Redis/SQLite、中心服务与唯一产品入口的定向检查，并明确输出未验收项；固定依赖制备与普通执行环境见[CI 运行环境](ci.md)。这些组件检查不能代替下列 DK 故障组和两题的候选实机验收。

KVM 继续使用可信外部监督器，候选同一提交离线构建 `sandproof-center` 与 `sandproof-host`，实际核对两个 `contract-versions`，绑定二进制/协议/业务信封/宿主格式、固定 Redis、证书配置、模板和完整宿主预算摘要。每轮独立 Redis/SQLite/登记/端口/实例身份；固定受保护测试证书须核对摘要、双方用途与名称，不能关闭证书验证。中心与 Redis 分别为不同非 root 身份，宿主为 root；SDK/Harbor 只指向中心，经真实双向认证宿主启动运行。下列 DK 故障组在两题前执行；只有故障组、两题原定判据、精确收尾与报告均通过才发布 `E2E / terminal-bench-ci` 成功。工具合同源码和自测不代表整条链已安装/验收；新监督链完成真实正负例及取消收尾前，当前已安装门槛保持，不以旧链绿灯替代新架构结果。

两层预算计入原受控准入/独占，不取消他人任务或清空全局资源。故障/缺材料/超时/未知与未运行不能绿灯；结果留 CI 附件和 issue，不每次回写文档。

### 已实现的通信基础检查

独立通信基础的组件入口为 `bash scripts/check-distributed-contract.sh`：同一脚本运行 `cargo test --locked -p sandproof-protocol --test internal_contract` 和 `cargo test --locked -p sandproof-internal --all-targets`，对应测试也随工作区基础检查执行。它们使用独立回环端口和临时测试 CA/证书（仅测试依赖 rcgen 0.14.10），实际交换 TLS/HTTP 字节，不使用生产凭据；核对完整身份/计数器拒绝、双向证书链与登记摘要、证书名/用途、只读路由、两端头/正文边界（含错误响应和分块超额）、握手/完整请求期限、超额即拒及调用方取消后的原连接回收。定向运行不代替开发指南的完整基础检查，实际结果绑定 PR 提交。

本段传输测试只覆盖 DC02 的认证/身份基础与传输预算；高级操作、持久映射和真实 Redis 的组合检查见下一节，不表示 DC02 整体、S1 或任何 DK 用例通过。只读探测也不作为节点健康/可接单证据；双服务实机部署及新 KVM 监督链的正例、负例与取消收尾仍须独立验收。

### 已实现的存储基础检查

同一组件脚本还执行 `sandbox-center-store` 的默认检查和 `redis-tests` 真实引擎用例。运行前把输入锁中的官方 Redis 归档下载至独立临时目录、核对 SHA-256，再编译 `make MALLOC=libc BUILD_TLS=no`；通过 `SANDPROOF_REDIS_SERVER` 提供该构建的绝对可执行路径。版本不符或缺失立即失败，不自动联网安装、使用系统版本、mock 或 skip。此测试 feature 只控制夹具，不提供产品运行模式。测试创建私有目录、独立回环端口和非生产凭据，仅停止/回收本轮子进程及目录。

存储用例覆盖单块 CAS/旧修订冲突、原字节替换拒绝、缺账本不初始化、格式/部署/TTL/损坏/超额拒绝、超过 Lua 整数精度的修订及耗尽、必需持久化配置、实际 noeviction 拒绝、访问凭据/写者身份、引擎卡住时的期限、Redis 崩溃恢复、截断 AOF 拒绝且不修复，以及实际提交后丢失回执时的围栏和耐久重确认。单独的存储测试不宣称无半额度/无重复 VM 的组合结论；实际结果绑定 PR 提交。

同一脚本也运行中心纯决策与原 SQLite 持久收件：多节点确定性负载选择、租户/平台额度、健康/物理空闲/模板否决、未知保留绑定、销毁超越迟到就绪、停止不释额、固定寿命、续期与销毁槽边界；收件包含全文/摘要去重、错身份/窗口/非规范化参数、销毁先到、提交前回滚/后重启以及 SQLite 提交结果未知的两种耐久结果。真实 Redis 与真实 SQLite 既使用明确标注的组件传输替身，也通过真实双向认证 HTTPS 组合，验证提交→异步派发→持久收件、写库后丢回执保留原身份/额度、原请求重放与迟到隔离；HTTPS/SQLite 另验证重开原库及 HTTP 取消不提前返还实际阻塞工作名额。它们不是已部署双服务或 KVM 验收。DC01–DC06/DC08–DC09 的组件覆盖不是整条链路完成；唯一产品入口、本地执行映射、确认/退休与容量仍须在同一候选上通过对应实机矩阵，全部 DK 和监督器受控安装验收不得省略。

### 5.1 组件用例（DC01–DC11）

最小真实创建／销毁的组件证据可通过[独立实机入口](../tests/system/internal_lifecycle_smoke.py)手动验收：普通用户以 `cargo build --release --locked -p sandproof-center-store --example kvm_lifecycle` 构建[组件装配](../crates/center/store/examples/kvm_lifecycle.rs)，配合同源码 `sandproof-host relay`；保护精确提交/固定产物后按 `--help` 提供批准配置。它沿用原独占、真实 Redis/mTLS/SQLite/VM 及精确资源审计，不下载镜像、不接付费模型、不改全局网络；仅为组件装配，不是另一生产入口或旧公开服务降级。

正式 SDK、Harbor 与晋升必须使用唯一中心/宿主 `initialize|serve|audit --config` 入口及[共同角色夹具](../tests/system/_center_host_services.py)，不能用组件示例代替。合并运行池与构建池静态目录时，前缀别名不得遮蔽模板 ID；与目标 ID 同名时直接使用该 ID，指向另一模板时拒绝装配。故障明确作用于中心、某个宿主或 Redis，重启保持原受保护配置与账本；公开客户端只访问中心。全局实例与本地 VM 编号通过原已校验宿主收件审计映射，不解析编号后缀。只读中心审计须停止该中心并取得原写者租约；无法观察原请求是否提交时保留未知责任，不将缺记录猜成 Cleaned。成功要求同一 Ready/Cleaned 身份、正确寿命与额度、实际进程账号/目录/cgroup、原 VM PID/时钟/网络/磁盘以及最终残留核对。缺角色、故障组、两题或精确收尾不能通过，安装与结果绑定 issue/PR 精确提交，不仅凭源码关闭 #292。

[发布 owner 退休回归](../crates/center/service/tests/business_authority/owner_retirement.rs)使用固定真实 Redis 与原验证证书，依次执行发布、终局确认和窗口确认退休，再为同一全局租户登记新本地编号；历史记录保持原样。退休前更换编号、退休后由另一全局租户复用旧编号均拒绝，原活跃编号和另一租户的新编号仍可使用。该组件不代替双模板顺序发布与原待结算候选的 KVM 恢复验收。

[宿主缓存 Linux 组件](../crates/host/server/src/linux/host_entry/cache/tests.rs)另用真实 inotify 观察验证：同一进程重复回执不重开/读取已封存产物，重启恢复则实际重新读取；不以耗时断言或替换 hash 函数代替该观察。替换 inode、符号链接、硬链接、属主/权限、可写父目录、截断和同 inode 内容变化均拒绝原回执，保留清单且不重新下载；正确字节的替换只能在重启完整重验后接受，坏字节重启仍拒绝。另沿原驱动和 SQLite 准入核对：正确的完整校验记录会传入节点提示，但节点校验失败时仍无物理动作和实例配置，同一原请求须经校验成功才可推进；错误修订、摘要或变化的产物不提供记录。原[节点文件回归](../crates/host/node/src/linux/publication_tests.rs)核对真实读取量、重启重算、内容变化拒绝和资源检查仍必需。[产物 HTTPS 组件](../crates/center/server/src/artifacts/tests.rs)通过真实 TLS 传输带中间非零数据及尾部空洞的镜像，回读核对完整字节、逻辑长度和物理占用，另拒绝错误零区域摘要、非空目标和非零起始偏移。沿原 root/Linux 隔离组件入口执行这些 ignored 用例，普通 CI 不取得宿主权限；它们不代替大镜像、真实模板构建或 KVM 验收。

| 编号 | 注入/输入 | 必需结果 |
|---|---|---|
| DC01 | 两个受控节点、多租户、并发创建及额度边界 | 固定绑定不冲突；平台/租户总额度不超限；本机拒绝不误记成功 |
| DC02 | 重复同操作、同编号异参数、错证书/租户/节点代际/协议 | 原结果复用或明确拒绝；无新增副作用 |
| DC03 | 中心提交前/后中断、提交回复丢失、发送后回执丢失 | 未提交不派发；未知只查/重发原请求；不分配第二个实例 |
| DC04 | 销毁先到、迟到创建/旧回执、过期窗口 | 不复活；旧请求明确拒绝；新实例不受影响 |
| DC05 | Redis/CAS 冲突、无空间、持久化异常、截断/错误类型/格式 | 无半准入/额度丢失；停止新派发；不静默初始化或造成功 |
| DC06 | 心跳过期/节点失联、清理回执未确认 | 不换宿主、不提前释放额度；恢复后按原身份确认 |
| DC07 | 全局 get/list 筛选/排序/分页、模板别名变化；续期确认后从另一入口查询 | 现有固定 SDK 合同保持；租户隔离；原不可变模板不改变；查询对应调用期间合法中心视图，已确认续期不被旧缓存覆盖 |
| DC08 | create/connect/set_timeout 重复/乱序、时钟偏差与期限边界 | 不重置原起点；未确认续期不报成功；到期撤销保持 |
| DC09 | 生命周期未知与退休、有限请求窗口/结果、身份耗尽及已结束键/引用回收 | 未知不回收；保留结果不提前驱逐；旧请求不再执行；驻留条数/字节随声明预算有界，不随历史总请求无限增加 |
| DC10 | 数据鉴权/路由、断线、慢流、超额、终止与流并发；受控端点登记丢失/消费者失效 | 两端资格和预算生效；不重执行或仅凭 PID 接管命令；不将通道结束当 VM 停止；局部失败按范围处理，其他合格消费者在声明条件下推进；无任意地址转发 |
| DC11 | 模板下载中断/损坏/无权限/无空间与重新登记 | 不发布错误模板，不替换 base；仅回收原临时资源 |

测试使用明确故障点、屏障及可推进时钟，不靠随机 sleep。两节点替身使用相同协议和本机端口合同，不另造一套业务规范。存储适配必须使用真实固定 Redis；内存假库不能代替 DC05。

### 5.2 单台真实 KVM 用例（DK01–DK06）

| 编号 | 场景 | 必需结果 |
|---|---|---|
| DK01 | 统一入口创建→get/list→命令→文件→续期→销毁 | 固定 SDK 实际调用及字段符合合同；真实停止；原资源无残留 |
| DK02 | VM 已就绪、节点事实已持久化，丢弃发往中心的回执并重启中心 | 原 VM 仍是同一个；恢复连接后可访问；不重启/不双跑、不重算寿命 |
| DK03 | 已接受启动/停止动作的节点服务强制中断及重启 | 保留原 SQLite 和资源身份，本地对账后向中心确认；未知不虚假成功 |
| DK04 | 受控网络中继阻断中心→节点、销毁竞争及到期 | 中心不换节点/不提前释额；节点本地期限执行；恢复后精确结算 |
| DK05 | Redis 正常重启及中断窗口；保持 VM/节点独立存活 | 新控制写入按合同暂停，恢复原账本；无重复创建/无权限降级 |
| DK06 | 两用户、固定活跃上限的连续创建销毁及历史退休，含两层重启和迟到请求 | 资源/日志/记录符合部署预算；旧请求拒绝；收尾预留有效 |

DK06 的循环次数、采样点、数据规模、期限及预算在验收配置中固定并纳入摘要，不写死为生产上限；不得只跑一次创建销毁就记作长期容量验收。采样包含两层受管驻留键/订阅/池/关联及队列规模，报告内存/条数/字节与预算的对应；库/内核剩余开销单列，不以计数稳定宣称整进程内存已证明。进程、网络、磁盘、数据库/Redis/AOF和日志残留按原身份观察，失败保留有限脱敏证据再精确清理。清理未知保留占用，不宽泛停机/删目录。

两台真机后续任务至少覆盖：同一用户跨节点、两节点全局额度竞争、真实模板传输、节点整机关闭而中心存活、网络分区/恢复、时钟与资源差异。其结果另记，不能由 DK 用例替代。

### 5.3 旧公开入口退出验收

以下是 #292 公开链路切换及关单的必需检查，不表示已经完成。新链路通过对应验收时，同批清除被替代的生产组装和工具引用；在新链路未接通前不提前删除仍在使用的服务。只保留一种生产架构，不提供开发阶段旧库升级或双模式部署。

- 公开 SDK 生命周期、命令/文件及模板用户入口均指向中心；宿主不安装公开用户鉴权表，不接受用户 SDK 管理请求。复用 DC02/DC10、DK01 的身份和端到端场景增加直连宿主拒绝断言，不新建重复故障矩阵。
- 中心或 Redis 不可用时，沿用 DC05/DK05 的失败关闭、固定绑定及本地收尾检查，并确认没有旧公开入口回退；不把节点可独立执行到期/恢复误当降级公开服务。
- 查清并删除原公开 SDK→本地应用组装、宿主全量用户密钥字段、旧模式开关/别名、被替代的配置样例和启动夹具引用。模板构建工具也迁移；保留唯一的本地状态机、SQLite、执行/恢复算法及其组件故障测试，不以清理旧入口为由删掉覆盖。文档/脚本/依赖引用与真实服务产物一致。
- SDK/Harbor 正式验收和两级晋升均运行同候选中心、Redis、真实宿主，经中心进入，报告绑定全部实际产物与协议；不能用旧链路的绿灯代替。普通组件 CI 与可信监督器的分批切换、固定材料制备及安装门槛只在[CI 运行环境](ci.md#中心与宿主拆分的-ci-扩展)维护。

## 6. 证明验收

按[证明工作流](proof-workflow.md)执行固定工具链、重新抽取、全部 Lean 编译与依赖审计。当前已证明输入与缺口只看[覆盖记录](proof-coverage.md)；基础、SDK、KVM 或题集绿灯均不能替代证明。
