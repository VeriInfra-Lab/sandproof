# 协调器的生命周期数据连接撤销选择

[模块范围](../../../../docs/formal/03-protocol-inbox.md) · [收件查询值合同](../inbox-state/README.md) · [证明工作流](../../../../docs/proof-workflow.md)

`ControllerApplication::record_lifecycle_intent` 在应用锁内调用原日志。纯函数 `data_revocation` 使用传入意图的操作以及这次日志调用的完整 `Result`，返回无动作、撤销指定 sandbox、广播三者之一。调用者在同一锁内执行选择并返回原日志结果。原实现对照固定于 #1056 合入提交 `d642a5f45253a716dbb8411a9942b8b9581dd5fb`。

| 传入操作 | 原日志返回 | 决策 |
| --- | --- | --- |
| Unload、Destroy | 当前条目且存在本地映射 | 映射中的 `sandbox` |
| Unload、Destroy | 历史条目或缺少本地映射 | 无动作 |
| Unload、Destroy | `CommitUncertain` | 广播 |
| Unload、Destroy | 其余错误 | 无动作 |
| Create、Resume、Renew | 任意结果 | 无动作 |

## 历史 Unload 的交付合同

从公开 journal 的同一次成功返回取出 `value` 和返回的 journal。比较传入完整意图的 `accepted_version` 与该回复的 `current_session_version`。在真实载入校验通过的 Unload 上，接受版本至多等于当前版本，且回复中存在本地映射。下列声明直接作用于这个返回值。

| 提供给网关组的结论 | 正式声明 |
| --- | --- |
| 严格旧版本当且仅当这次锁内决策为无动作 | `SandproofActualRecordRust.ValidatedUnloadMapping.no_action_iff_older` |
| 成功且无动作当且仅当原查找命中，选中的会话行和条目给出完整相等的 intent 和同一回复 | `SandproofActualRecordRust.UnloadRetainedRoutes.success_none_iff`，见同命名空间的 `RetainedWithoutTarget` |
| 当前版本只向本次回复映射的沙箱定向撤销 | `SandproofActualRecordRust.ValidatedUnloadMapping.target_iff_current` 与 `successful_state` |
| 普通拒绝选择无动作，公开提交不确定分支选择广播 | `SandproofActualRecordRust.UnloadRetainedRoutes.refusal_none_iff` 与 `SandproofActualRecordRust.PublicUnloadBroadcast.broadcast_iff` |

发送端由实际的 `ControllerApplication::record_lifecycle_intent` 持锁执行。`None` 分支直接返回 journal 结果。`Sandbox` 分支将本次值交给 `Inner::revoke_data`，从该沙箱的已登记发送者中逐个调用 `send_replace(true)`。`All` 分支遍历各沙箱的发送者执行同一调用。Charon 接线核对锁、方法、实参和发送者来源。[父调用](../../../../crates/host/controller/service/src/application/coordinator/lifecycle_intent.rs) · [定向发送](../../../../crates/host/controller/service/src/application/coordinator.rs) · [实际发送检查](sender_binding.py)

V7 提供认证上下文和网关订阅与运行代的对应。V5 提供同一 SQLite 事务及持久读回。标准编码、文件和数据库调用通过各自的逐符号合同提供。网关组从上述发送者继续到接收方，观察已有连接、同伴连接和其他独立撤销来源。B 负责两个观察者的 SQLite 验收，D 负责公共登记、正式输入冻结及最终组合。[事务定理](public-begin/ValidatedUnloadMapping.lean.in) · [全文重放](public-begin/UnloadRetainedRoutes.lean.in) · [依赖合同](../../../../docs/formal/dependencies.md) · [交付父票](https://github.com/VeriInfra-Lab/sandproof/issues/1122)

## 实际对应

在包含 #1061 的 `integration@1f0f1b7e` 上，[#1095 的步骤](https://github.com/VeriInfra-Lab/sandproof/pull/1095)可重建调度及登记组合。引入本次检查器后，再由主控应用[检查点增量](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/parent-checkpoint-inputs-candidate.patch)。同一函数从两份实际 Charon 父方法重新计算锁、定向发送、广播及各自的检查器回归，并与原记录逐字段比较。读取器核对基线、候选提交和候选代码树。抽取和读回都从父方法及 `Inner::revoke_data` 的 Charon 声明找到各自的源文件，将文件路径和完整 Rust 源文同相应版本逐字核对。原记录缺少重构前的广播检查时，按原提交保留历史结果。

基线父方法内联了撤销选择。[旧分支检查](inline_binding.py)沿传入操作、同一 journal 返回的 `current`、`local.sandbox` 和错误变体逐条核对实际 Charon 分支。只有 Unload、Destroy 的 `CommitUncertain` 分支进入同一 guard 的发送表。基线和候选的定向调用、广播双层循环及 `send_replace(true)` 均经过同一个发送检查器。原入口在基线回执中记录六项检查器回归，涉及操作、当前标志、沙箱、错误、发送表和缺失广播体。主控在已采用 #1093 的组合上可应用[输入增量](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/inline-dispatch-inputs-candidate.patch)。

`check.py` 对基线和候选分别抽取完整父函数。`wiring.py` 从真实 LLBC 检查锁、日志参数及原结果返回，核对候选把传入 `intent.request.operation` 和同一个结果交给决策。三个返回变体分别对应空分支、`revoke_data` 的原 sandbox 参数、原锁下 `data_revocations.values()` 的双层循环与 `send_replace(true)`。这是结构化调用接线检查。固定 Aeneas 翻译完整父方法时停在 `ControllerApplication` 的函数指针标记字段。

`guard_binding.py` 跟踪两版父函数从 `self.inner.lock()` 经 `Result::map_err`、`Try::branch` 到 journal 的正常控制流。它按本次 `FnOnce` 实例读取实际错误闭包，检查其返回 `JournalError::ControllerBusy`。在 `Break` 边，父函数把该边的残余交给 `from_residual`，随即返回。在 `Continue` 边，后续 journal 和撤销分支引用的 guard 来自这次成功载荷，guard 的释放发生在分派之后。三项检查器回归分别改变 guard 来源、错误闭包的返回变体和残余实参。该检查记录标准库调用及其操作数，锁的运行时行为与这些标准库函数的实现语义仍需各自的依据。

`journal_hook.py` 核对两版父函数传给原 journal 的第四个实参。它跟踪新建的 `NeverCrash` 经可变借用和再次借用到实际调用，再核对该调用的泛型参数以及 `CrashInjector::hit` 的具体实现。联合抽取把相同实现接到生成的 Lean 方法，核对候选父函数与联合视图所用的完整 Rust 文件及方法起点。两份父函数分别按自己的源码核对。该性质只涉及应用传入的故障注入钩子，数据库和宿主仍可独立失败。

`sender_binding.py` 在同一份父函数 LLBC 中读取透明的 `Inner::revoke_data`，检查正常控制流和调用实参。

- 定向路径使用所选 `SandboxId.0` 查询原 `Inner.data_revocations`。查不到时直接返回。查到时遍历本次查询返回的向量，`next()` 为 `Some` 时，将这次取出的 sender 作为 `send_replace(true)` 的接收者，为 `None` 时退出循环。
- 候选的广播路径在原锁下取同一张表的 `values()`。外层每次 `next()` 返回的向量产生内层迭代器，内层每次 `next()` 返回的 sender 接收同一个布尔字面值。检查器分别核对两层循环的退出和继续位置。

检查器还在候选 LLBC 的副本上逐项断开查表键、查无结果时的返回边、定向 sender、广播向量四处连接，要求对应诊断命中。这些回归只检验检查器自身。这里的证据止于 Rust 实际发起 watch 调用的位置。固定 Aeneas 单独翻译泛型 `Inner::revoke_data` 时停在 Serde 的相互递归 trait 组。迭代库语义、异常退出以及接收端观察均需独立证据。

检查器在私有源码副本复用收件包的 `proof_find` 和 `proof_state`，与决策和具体故障钩子的薄根一起抽取。固定 Charon/Aeneas 在同一视图生成 `Inbox::find`、`Inbox::state`、`data_revocation` 和 `NeverCrash::hit`。查找、查询和决策的转发根均按顺序传入原参数并返回本次调用的值。

- `never_crash_hit` 对任意 `CrashPoint` 及接收者证明，实际选中的 `hit` 返回 Rust 的 `Ok(())` 并保留接收者。
- `success` 和 `failure` 分别对全部成功值和完整错误枚举给出精确决策。
- `from_indexed_state` 在两个有效索引上把原查询接入原决策，以条目接受版本、会话当前版本及其本地映射表述结果。
- `other_version` 推出任何版本不相等的条目均选择无动作。这里的操作来自父调用的入参；日志返回的 intent 仍是独立字段。
- `replay_decision` 从实际全文查找返回的两个索引出发。原 `find_spec` 与 `inbox_found_reads` 给出命中会话、条目和完整意图，继而得到原查询的全部字段和确切撤销选择。任意重复键和会话均沿用原先遇到的查找结果。
- `historical_replay` 证明命中条目的接受版本与该会话当前版本不同时，选择无动作。`lookup_conflict` 证明全文查找遇到冲突时返回 `Conflict`，该错误对应无动作。`mapped_unload_replays` 在同一份带本地映射的会话中给出旧 Unload 与当前 Unload 的实际查找和选择见证。

本片从已解码收件值及进入查找的完整意图开始。调用前的认证、未命中后的写入和事务仍有各自的合同。日志事务的实际行来源、未知提交的耐久结局由 V5 提供。真实 watch 送达、网关撤销与在途 I/O 收尾由数据通路提供。上表描述此入口作出的选择；任何成功返回均不能单独说明实际连接已经断开。互斥锁、进程取消和错误载荷沿用[逐符号依赖](../../../../docs/formal/dependencies.md)。

## 从公开 journal 进入事务

基线和候选的协调器抽取都包含真实的 `ControllerJournal::record_lifecycle_intent`、`record_transaction_using` 和事务提供方的原 `proof_record_actual_parent`。检查器只在解包源码中追加提供方冻结的薄根，按同一份类型化 LLBC 核对下列正常控制流。

- 公开方法把本接收者的 `journal.connection` 与 `committed_world` 交给 `WorldTransaction::begin`。若结果进入 `Break`，它用本次残余和标准库同型 `From<JournalError>` 转换返回。该边不取命名空间，不构造 `StandardRecord`，也不调用录入。
- 成功边读取本接收者的 `namespace`，用本次事务、解引用后的命名空间和 `StandardRecordCodec` 构造 `StandardRecord`。它将原 intent、认证上下文和可变故障钩子按序传给录入函数，并直接返回该次调用结果。
- 两个调用点使用同一个录入定义和同一个 `StandardRecord` 事务实现。公开方法选择实际的 retirement、terminal、renewal、unload、graphic 五个实现和具体 codec。提供方薄根在相应位置传入自己的类型与字典参数。五个检查器回归各自断开一处操作数、错误返回边、构造字段、编码类型或提供方参数，均要求具体诊断命中。

候选还以四参数转发薄根单独抽取公开 journal。固定 Aeneas 为公开方法、该薄根、通用录入和原提供方薄根生成透明方法体。入口核对该视图与协调器视图的源码和调用选择，保留生成体、映射及外部符号清单。此视图的验收层级为 Rust 抽取与 Aeneas 翻译；下节的内核定理仍在已开始事务的原提供方工程检查。

与原事务视图相比，公开视图多出 12 个外部函数和 8 个类型。接入 Lean 时需要以下逐符号连接。

| 提供方 | 需要连接的内容 |
| --- | --- |
| V5 事务与应用状态 | 将 `WorldTransaction::begin` 的连接、`CommittedWorld`、成功事务与返回连接接到原录入证明的 owner 表示。接收者还携带 `ControllerLease`、`HostEpochObservation`。 |
| V0 字符串、V3 编码 | 连接 `String::deref`、`StandardGraphicBytes::all_graphic`、retirement 的 `digest/encode_intent/encode_receipt` 及 terminal、renewal、unload 各自的 `encode`，并落实五个具体实现类型。 |
| V3 收件、V5 持久化 | 将 `StandardRecordCodec` 的 `decode_maintenance/decode_inbox/encode_inbox` 接到各自现有值与字节合同。 |

## 从已开始的事务取得重放返回值

原事务证明的输入包含实际查找结果、两个机器索引和查询返回值。这里在该提供方自己的 Lake 视图中复用 `actual_root_replays_full_authenticated_request`、`InboxAdmission.accepts_iff` 和完整查找、状态合同，从载入后的值推出这些输入。父函数接收已经开始的原事务、命名空间、codec 和故障钩子。

- `JournalReplayState.retained_state` 适用于任意已载入收件箱。若配置与认证上下文匹配、封套有效且全文查找规范首次命中，实际父调用返回该会话和条目构成的完整工作状态以及原故障钩子状态。其 `current` 精确比较入参接受版本与命中会话当前版本，`local` 取自同一会话。定理内部用实际查找取得索引及界限。
- `JournalReplayState.refused_before_commit` 覆盖配置或封套拒绝，以及二者通过后查找遇到冲突。实际父调用在相应分支返回 `Conflict` 和原故障钩子状态。认证拒绝对收件箱的查找结果无任何要求。
- `JournalReplayState.same_key_capture_replies` 用原查找包的两份合法 Unload 封套作对照。同一来件遇到完全相同的存储条目时返回完整状态，仅改变存储的 capture 而保留键时返回 `Conflict`。每个分支只要求该次实际载入自己的样例。

这三条定理在原事务提供方的生成类型上检查；上节协调器的查找与决策在自己的联合抽取中检查。两处共同使用原 `InboxLookup` 与 `InboxState.workState` 规格。载入结果、字节可表示和 Graphic 字符检查沿用提供方的具名条件。实际 BEGIN、自动析构和物理回滚仍交由事务提供方。

## 载入阶段的首个拒绝如何返回事务调用者

`JournalLoadExit` 从原 `codec::load_using` 的实际返回或它发出的查询开始。定理同时给出两层可观察结果：`record_using` 返回出错时的 effects 状态，外层 `record_transaction_using` 返回同一错误和传入的故障钩子状态。载入失败和空值都会在认证、查找及提交前退出。这组结论对任意编码字典、事务实现和故障钩子成立，无需字符规则或解码字符串可表示的前提。

- `load_exit` 覆盖任意带载荷的普通 `JournalError`，并用原提供方的双向错误转换保留完整载荷。载入正常返回 `Ok(None)` 时录入返回 `UnsupportedStore`。`standard_record_reply` 将这一结论接到使用原事务 owner、namespace、codec 的 `proof_record_actual_parent`。
- `first_header_error` 覆盖检查收件表、读取版本、检查来源表，以及在当前布局上检查内部表的四个查询。每个分支只要求失败前缀的真实调用观察。下一次查询使用上一次返回的状态。
- `header_layout` 覆盖前三个查询均成功且布局提前退出的全部组合。版本与当前值不等且收件表、来源表均缺失时，录入返回 `UnsupportedStore`；其余提前退出组合返回 `CorruptStore`。当前格式且两表存在时继续查询内部表，`unexpected_internal_table` 证明若它存在则返回 `CorruptStore`。

表是否存在、版本值及查询错误来自本次事务的 effects 观察。SQLite 提供方仍负责说明物理库怎样产生这些观察。上述返回性质覆盖 Rust 的普通结果，析构和物理回滚按 V5 合同验收。

### StandardRecord 在同一存活事务上读取表头

`JournalHeaderReads` 将上面的查询条件接到实际读取实现。前提 `before.tx.parent.transaction = some raw` 标识本次录入持有的原始事务。布尔和版本读取沿原两次解引用到达 `raw.conn.base.reads.current.single`，在这份连接观察上使用原 SQL 和空参数。两条读取定理对任意正常返回的 SQL 成功值或错误成立，错误携带原 SQLite 载荷。借用结束后返回完整原 `StandardRecord`，包括命名空间、codec、事务及 commit/terminate 观察。

- `first_prepare_refusal` 只需第一条检查收件表的 SQL 在 prepare 时返回错误。实际录入体交回原 holder，外层事务交回同一个 SQLite 错误与原钩子。该错误的构造为 `Sqlite`，在协调器的撤销选择中属于无动作分支。
- `read_layout` 使用同一连接上的布尔、整数、布尔三个查询结果，覆盖所有在第三次查询后退出的布局。版本是否与当前值相等，以及两张表的存在位，共同决定 `CorruptStore` 或 `UnsupportedStore`。

这里复用 V0/V5 的 `queryBool`、`queryI64`、`queryRow` 和原 `StandardRecordIO` 调用合同。SQL 引擎如何产生这些观察、查询错误后的物理事务状态及 BEGIN 到 `raw` 的对应继续由 V5 提供。

本片复用[原 BEGIN 证明](../unload-parent-link/world-begin/UnloadWorldBegin.lean.in)的 `begin_success_keeps_original_owner`。其[抽取入口](../unload-parent-link/world_begin_capture.py)所列 `Cargo.lock`、`transaction.rs`、`allocators.rs`、`checkpoint.rs` 在提供方基线 `f26fc26a` 和 `a6f6b6b9` 的内容逐一相同。原 BEGIN 构建的 40 个 Lean 输入中，34 个已在同一生产版本的录入工程逐份匹配，其余 6 个属于 BEGIN 和 started-transaction 视图。

### 从 BEGIN 的成功结果连接原录入父调用

`JournalStartedHeader` 使用实际 `WorldTransaction::begin` 产生的事务。输入是原已提交 World 的读取结果、写入准备、`BEGIN IMMEDIATE` 返回的连接与 raw 事务、该事务的分配器上界，以及在它上面读到的匹配版本。结论保留 BEGIN 返回给 journal 的连接。录入时从 raw 事务读取，二者的角色各自保留。

`erases_to_entire_owner` 给出完整字段表示的见证。它只补入原录入视图要求的 commit、V5 调用和 terminate 观察，投影后恢复全部原 owner。`begin_to_first_prepare_refusal` 对每个投影等于本次 BEGIN 返回 owner 的录入调用者成立。它从完整投影推出活动事务槽和同一个底层连接，第一条 SQL 的 prepare 返回错误时，实际录入体交回原 holder，事务和原 `proof_record_actual_parent` 均交回同一 SQLite 错误及原钩子。

[物化与检查](journal_started.py)复用原 `stage1-unload-parent-transaction` 的 `begin` case。原 BEGIN 入口先核对本候选的抽取、类型化调用及源码，随后将联合页加入该 case 的构建和逐文件服务清单。录入一侧使用原事务提供方的同一生成类型、源绑定和表示，两个提供方共享的 Lean 输入必须逐字节相同。主控须在同一候选收齐原录入抽取与该 BEGIN 结果。V5 仍提供真实物理对象对应及 commit、terminate 的观察；公开 journal 如何选定调用者、具体 codec 与网关效果继续按各自入口验收。

[事务包登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/journal-provider-candidate.patch)以 #1061 的 `de37231d` 为补丁基线，供主控在叠入本生产版本的候选上接入。补丁将重放、载入首错与实际表头读取三页加入现有事务入口的构建根与逐文件检查清单，用 `current_file_overrides` 记录本版协调器，保留原冻结。事务独立入口的既有输入漂移仍需按各自提供方回执核对。

### 公开收件使用的两个标准解码器

[`DecoderCalls`](codec-read/DecoderCalls.lean.in) 把生产 `StandardRecordCodec` 的两个读取方法接到原事务的 `CodecTransfer` 定理。[接线检查](codec_binding.py) 从公开 journal 选择的具体字典读取方法槽，再在独立抽取中核对同一方法的源位置、完整切片指针和长度、派生字典、JSON 函数及返回槽。Aeneas 从这两个真实方法生成透明函数体。检查器拒绝将切片长度换成连接参数，或用维护配置的派生类型解释收件箱。

两条定理对任意编码方法、任意传入字节及任意存活事务成立。若相应的 `from_slice` 调用返回普通 Rust 结果，实际读取将成功值或完整 JSON 错误交给原 `mapJson`，并交回整个原 holder。表示沿用事务提供方的连接、配置、收件箱与 JSON 错误。固定 Serde 库及两个派生处理器按[逐符号合同](../../../../docs/formal/dependencies.md)提供，具体字节怎样解成字段仍需该提供方的证据。三个方法一同翻译时，编码路径在 Serde 的递归 Serialize trait 组停止。

[解码视图](codec_reads.py)使用单独的 Lake 构建目录。检查器逐项核对事务提供方的 Rust 输入、原模块清单和实际可达导入。生成类型页逐字节使用，函数页仅由工具引入三个外部调用使用的字典参数，两页原件均保留。ning 复用 `stage1-create-transaction-link` 的原生入口，其中的 `record_codec_keeps_full_inputs_state_and_first_error_on_the_original_connection` 在实际 SQLite 连接上观察调用参数和故障分支。

### 公开 journal 的 BEGIN 首错和成功续调用

`PublicBegin` 从生产 `ControllerJournal::record_lifecycle_intent` 开始。World 读取、写入准备、SQLite `BEGIN IMMEDIATE`、分配器读取中任一步正常返回错误，都只需给出到该步的调用观察。原提交版本变化时，在已有未借用条件下返回 `CorruptStore`。每个结论给出完整返回的 journal 和故障钩子。连接取自当前失败步骤或已经开始的事务，命名空间、memo、活动 host epoch 及包含文件字段的原 lease 均保留。定理对该文件句柄的值和类型均参数化。V5 负责操作系统文件及锁的实际身份。

BEGIN 成功后，`started_reply` 连接该次返回的原 owner、实际命名空间借用及完整 intent/context，经公开方法选中的字典进入原录入事务。它保留录入的完整结果、完成后的故障钩子及 BEGIN 返回的连接。`first_record_read_refusal` 复用已有事务 owner 的完整投影和原始首条 SQL 的 prepare 拒绝，推出公开方法返回同一 SQLite 错误和原钩子。录入前的首错不要求后续编码、提交或发送的结果。成功 owner 的额外 V5 调用观察可由现有 `callerOwner` 构造。具体解码复用上节的真实方法。四类标准编码和其余写入观察保留为逐调用参数。

[证明页](public-begin/PublicBegin.lean.in)、[表示和调用](public-begin/PublicCalls.lean.in)及[物化检查](public_begin.py)在主控登记候选中接入原 `stage1-unload-parent-transaction` 的 `begin` case。公开 journal 的抽取包含五个实际标记类型及 `ControllerLease.file`，并保留原录入提供方的全部生成声明。两个生成视图、原 BEGIN 和原有各页在同一隔离工程按完整导入闭包检查。ning 仍在同一集成候选收取原事务和协调器的原生回执。持久化、文件锁和 watch 的真实送达各由其提供方验收。

### 从公共收件结果到锁内撤销决定

从原 `WorldTransaction::begin` 成功返回、公开命名空间借用以及同一 owner 的 `SourceFlowLink.loadPrefix` 观察开始，`PublicReplay.retained` 将首次全文命中的完整工作状态直接交给生产 `data_revocation`。当前性由所选 session 的版本决定，本地映射取自同一 session。旧版本 Unload 保留现有映射，当前版本 Unload 选择其中的 sandbox。合法封套但同键异 capture 的请求，以及认证或封套不匹配的请求，均返回 `Conflict` 且无撤销动作。两条具体见证沿用已有输入，逐一检查公开返回和选中的动作。对其它正常错误返回，只有结束访问的操作遇到 `CommitUncertain` 时选择广播。[组合定理](public-begin/PublicReplay.lean.in)

同批重抽协调器父函数，核对同一锁内的 journal、原 intent/context、实际 `NeverCrash`、传给决策的 operation 和返回值。Lean 使用原决策与钩子方法的完整生成函数页，以及原动作和钩子类型的完整生成类型页。四个共享类型逐构造器、字段和载荷与事务提供方核对，错误沿用双向表示。原 `CoordinatorRevocation` 证明在这个共同环境重新检查。固定字符判断由实际标准实现履行。[抽取与接线检查](journal_decision.py)

载入的普通结果、解码字符串可表示性、V5 的事务观察和受信认证来源仍是具名前提。自动析构和物理回滚、watch 通知送达及网关路由关闭保留原验收分工。ning 在同一个集成候选运行 Linux 完整普通检查，核对下列两个原生断言组与父事务和收件组件回执。

### 直接消费 Rust 载入返回

`PublicLoaded` 采用 `JournalLoadExit.originalLoad`，即 `record_using` 在本次 BEGIN 返回 owner 上实际调用的 `codec::load_using`。调用结果包含完整收件箱以及当步交回的 holder。达到此处后，录入先检查认证，再按首个完整匹配读回工作状态。即使旧代映射指向当前 sandbox，撤销选择也使用该次读取的当前位。认证不符或同键异文时保留 `Conflict`，空库返回 `UnsupportedStore`，载入返回的其它普通错误保留载荷。成功重放时，录入体交回达到载入出口时的完整 holder。[Rust 载入返回的对应](public-begin/PublicLoaded.lean.in)

这一入口适合已经持有实际 `load_using` 返回证据的提供方。使用 SQL 或协议模型的载入观察时，原入口继续要求解码字符串可表示等合同，以便解释数据库内容如何产生这次返回。生成的录入与加载体沿用事务提供方冻结的完整 Request 视图。物理事务和网关通知仍按原分工验收。

### 首次写入的 Unload

同一次 BEGIN 和原 Rust 载入返回后，若认证通过、整个收件箱没有该键、首个同 ID 会话通过现有追加规则，`PublicUnload.fresh_unload` 给出原 `Inbox::record` 返回的新收件箱和索引。原 `state` 在该位置读出的完整 intent 与入参相等，当前版本就是本次接受版本，映射来自同一会话。原保存函数收到这份新收件箱和载入结束时的 holder。保存报错时可直接推出公开错误和撤销选择，无须提供提交观察。保存成功时，实际标准字典提交保存返回的那个事务对象。写前缺少映射会被追加守卫拒绝。成功提交后，协调器选择该会话写前映射的沙箱。提交不确定时选择广播，其余提交错误保留原载荷且无动作。[首次录入证明](public-begin/PublicUnload.lean.in)

正常见证复用原追加组件的合法 Unload、已有运行会话及映射到沙箱 10 的记录。证明给出实际追加后的状态。保存与提交的普通返回仍由 V5 提供，网关信号的送达仍由数据通路验收。ning 的同一原应用回归先检查旧请求重放，再首次录入后继 Unload。[原生交接](https://github.com/VeriInfra-Lab/sandproof/issues/635#issuecomment-7227746008)

### 首次 Unload 保存后的 SQLite 提交

在上述合法追加和保存成功的前提下，`fresh_sqlite_outcome` 使用保存返回的同一个事务 owner、其中的原始 SQLite 事务及其候选 World。V5 依次校验候选 World、收件箱、容量和事务。`commit_validation_error` 只要求到首错为止的调用结果。公开录入保留该错误的载荷，Unload 遇到 `CommitUncertain` 时选择广播，其余错误无动作。这条分支无需后续校验、底层提交或状态单元的观察。[证明与审计](public-begin/PublicUnload.lean.in)

四项校验均通过、已提交状态单元可借用且观察满足 V5 的 `PhysicalLink.LinkedCommitted` 时，底层 SQLite 提交有两种普通返回。成功分支还要求候选单元可借用，此时公开录入返回追加后的完整状态，选择同一会话映射的沙箱（无映射时无动作），已提交状态单元可观察到原候选值。错误分支保留 SQLite 载荷，返回 `CommitUncertain` 并选择广播，已提交状态单元可观察到 `none`。数据库此时的实际持久状态仍未知，网关送达由数据通路验收。

主控可先按 [#1088 的公开组装步骤](https://github.com/VeriInfra-Lab/sandproof/pull/1088) 采用前序登记，再随本页与 `public_begin.py` 应用[本次增量](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/sqlite-outcome-integration-candidate.patch)。这会给原页面增加两项审计。五个把登记器列为输入的组件需要在选定的最终提交上复验。

### 保存后提交未正常返回

`recorded_commit_dispatch` 从同一次真实录入返回的 `Recorded` 工作状态和完整 holder 开始。实际事务提交消费这个 holder 的父事务。提交正常返回时，公开 journal 保留其错误或工作状态，协调器把同一个结果和原操作交给 `data_revocation`。[证明与审计](public-begin/PublicUnload.lean.in)

`fresh_sqlite_dispatch` 将上述连接用于已认证、原库无键、现有会话允许追加且已成功保存的首次 Unload。在 V5 的四项校验通过、提交状态单元可借用的条件下，底层 SQLite 调用正常报错会保留错误载荷并选择广播。成功还要求候选状态单元可借用。首次追加成功已保证会话持有写前映射，提交成功后选择该映射中的 sandbox。若底层调用在 Aeneas 语义中返回 `.fail err` 或 `.div`，公开 journal 与撤销选择的组合分别返回同一错误或发散，调用方取不到撤销动作。该分支无需候选单元的借用条件。原提交状态单元的物理读回继续使用 `fresh_sqlite_outcome` 的 V5 观察前提，实际数据库持久性和网关送达由各提供方验收。

主控在已采用 #1090 登记的组合上使用[提交返回的增量登记](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/commit-dispatch-integration-candidate.patch)。同一页新增两项审计。ning 在最终共享提交沿用父事务、收件与应用回归的原生回执。

### 首次 Unload 的保存校验与编码首错

`fresh_save_refusal` 从本次 BEGIN、完整载入和合法追加出发。真实保存先校验刚追加的同一收件箱。
若校验返回业务错误，保存保留载入结束时的完整 holder，公开 journal 保留错误载荷。此分支的
撤销选择由原错误类别决定，无需假设有可借用的 SQLite 连接，也无需提供编码结果。

校验通过后，`save_encode_returned` 将 `StandardRecord` 的保存编码调用连接到同一存活事务的
连接、完整新收件箱和公开方法所选的编码字典。若编码返回 JSON 错误，公开 journal 返回原
`Json` 载荷。若编码成功且实际字节数严格大于新收件箱配置的预算，返回 `MaintenanceCapacity`。
两者均保留该 holder，协调器选择 `None`，证明只需到该首错为止的调用结果。等于预算会进入
后续摘要和更新步骤。具体 Serde 编码的字节语义、SQLite 持久化和网关送达分别由其提供方验收。
[实际生成入口的证明与审计](public-begin/PublicUnload.lean.in) · [主控登记增量](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/save-encoding-integration-candidate.patch)

### 保存前校验可以返回哪些错误

`ValidationErrors` 从实际的 `Inbox.validate_using` 开始，覆盖配置检查、保留槽、退役身份、宿主、所有者和会话，以及会话内的条目、续期和来源记录。对任意解码后的 Inbox 和类型正确的回调，校验正常返回的 Rust 错误只可能是 `CorruptStore` 或携带原错误的 `Json`。该分类无需假定编码成功、长度可表示或已存在可用事务。外层失败和发散沿用原抽取语义。

在首次 Unload 已经通过认证、未命中旧请求并允许追加的路径上，`fresh_validation_refusal` 取同一次追加产生的 Inbox。若保存前校验正常拒绝，协调器返回原错误，选择 `None`。此时无需外层 Inbox 编码、写入或提交的回执。外层失败或发散则在外层 Inbox 编码、UPDATE 和撤销选择之前原样返回。事务提交阶段的 `CommitUncertain` 仍由原 `fresh_sqlite_dispatch` 给出全部撤销的结论。两种见证共用实际公开字典，正常 Inbox 校验通过，只将其会话容量改为零就返回 `CorruptStore`。

主控采用组件内的 `validation-errors-integration-candidate.patch`。ning 使用同一候选的普通完整入口、已登记的 `stage1-inbox-validation` 和 `stage1-inbox-save` 原生用例。真实网关信号送达、SQLite 耐久性和崩溃恢复仍由各自提供方验收。

### 载入已有收件箱时的校验首错

在同一次 BEGIN 和命名空间借用之后，真实载入函数先读取布局和容量，再读取存储行、解码 Inbox、比较摘要和规范编码，最后核对预留容量。每个读取和编码观察都使用上一步返回的 holder。`load_at_validation` 将这一前缀接到原 Inbox 校验器。校验成功才继续第二次配置读取；正常拒绝时返回原错误和规范编码结束时的 holder。[载入与协调器证明](public-begin/LoadValidation.lean.in)

`journal_load_validation` 适用于任意传入操作。若上述校验正常拒绝，协调器返回原 `CorruptStore` 或 `Json` 载荷并选择 `None`。外层失败或发散沿真实载入、录入和公开协调器原样返回。该分支无需请求认证、查重、写入或提交结果。正常见证和清空 retention 槽的见证共用一组观察器，前者记录两次策略读取，后者在第二次读取前返回 `CorruptStore`。

SQLite 行、JSON 解码和编码以及摘要回调的实际结果构成本段的输入。回调参数及返回状态的对应关系由原载入函数给出，磁盘内容、字节真实性和网关送达仍需对应提供方的证据。主控在已采用保存前校验增量的组合上应用[本段登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/load-validation-integration-candidate.patch)，ning 复核 `stage1-inbox-load`、`functional` 与正式 Stage1 入口。

### 完整载入失败时的撤销决定

同一公开 BEGIN 成功并借用命名空间后，任意操作都使用原 `StandardRecord` 载入收件箱。载入正常返回错误时，`original_load_error` 将其限定在 `Sqlite`、`Json`、`UnsupportedStore`、`CorruptStore` 和 `MaintenanceCapacity` 五类。最后一项覆盖容量计算的受检算术溢出。证明遍历两次策略读取以及中间的全部布局、行、摘要、编码和 Inbox 校验分支。[完整载入证明](public-begin/LoadErrors.lean.in)

`standard_effects` 核对五个标准 SQL 读取方法和两个 JSON 调用的错误映射，包括借用连接、返回 holder 和错误载荷。`journal_load_refusal` 将每个载入错误连同原载荷交还调用者，选择 `None`。空收件箱返回 `UnsupportedStore` 并选择 `None`。外层失败或发散在认证与事务提交之前传播。此处无需假定读取或编解码成功。真实提交阶段的 `CommitUncertain` 仍按原决策处理。

`unchecked_first_read` 在同一载入函数上仅替换第一次使用的布尔读取回调，展示去掉该端口的错误合同后如何返回伪造的 `CommitUncertain`。实际标准端口的对应见 `standard_effects`，正常载入和保留槽缺失的同组见证见 `load_validation_witnesses`。具体 SQLite 数据、JSON 字节及网关信号送达由各自提供方验收。主控在 #1100 的组合上采用[本段登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/load-errors-integration-candidate.patch)，ning 在同一候选复核原生用例和正式入口。

### Unload 广播撤销的提交来源

同一次公开 BEGIN 成功并借用命名空间后，`broadcast_iff_finish` 将协调器选择 `All` 等价到原录入返回 `Recorded`，且同一次录入的收尾返回 `CommitUncertain`。`broadcast_iff_commit` 在新录入通过提交前热分支检查的前提下，将该错误定位到同一事务的 `WorldTransaction::commit`。两个定理都保留原错误载荷和公开 journal 的返回值。历史重放与当前重放均按返回状态选择 `None` 或对应 sandbox。[广播来源证明](public-begin/UnloadCommitOrigin.lean.in)

`record_errors` 覆盖完整载入、认证、全文查重、内存录入和保存。Unload 跳过 Destroy 独有的释放检查和本地终止。`save_errors` 将正常保存错误限定为 `CorruptStore`、`MaintenanceCapacity`、`Json` 和 `Sqlite`。在公开方法的两个提交故障点，实际 `NeverCrash` 均返回成功。

`before_begin_witness` 说明 BEGIN 前提的作用。仅替换 World 读取函数的类型正确提供者可在打开事务前返回 `CommitUncertain`，同一协调器便选择 `All`。要将结论扩大到调用入口，需要 V5 核对实际 BEGIN 前的读取和写入准备。事务内部校验或底层数据库提交的物理结果、真实网关信号送达仍由各自提供方验收。主控在采用完整载入登记后应用[广播来源登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/unload-commit-origin-integration-candidate.patch)。

### 从公开 journal 入口判定 Unload 广播

对任意 journal、已解码 Unload、上下文和完整返回值，`PublicUnloadBroadcast.broadcast_iff` 从公开入口判定何时选择 `All`。它同时确定返回的错误载荷、连接和 journal 其余字段。可逐项检查两种来源。

- BEGIN 返回不确定错误。`early_uncertainty_iff` 沿原调用次序给出首个错误及其实际连接。World 读取保留输入连接，准备返回自己的连接，分配器读取则保留 SQL BEGIN 返回的连接。准备和分配器的分支均要求之前的调用成功。SQL BEGIN 自身的正常错误映射为 `Sqlite`。从已打开事务构造 owner 时，原身份检查只能正常拒绝为 `Sqlite` 或 `CorruptStore`。
- BEGIN 成功且读到命名空间。原录入在这个 holder 上返回 `Recorded`，然后在该次录入交回的同一事务上提交，返回 `CommitUncertain`。前一节的定理给出这一分支的完整分类。

`preparation_first_error_witness` 使用同一个 World、同一份 SQLite 开事务错误和同一意图。准备先返回不确定错误时，结果带准备返回的连接并选择广播。将准备结果换为成功时，SQLite 的普通拒绝带回其连接，协调器选择无动作。

生产 `prepare_write` 在录入 SQL BEGIN 之前有自己的维护提交。`commit_housekeeping` 将该提交的 SQLite 错误映射为 `CommitUncertain`。V5 的 `automatic_publication_unknown_commit_recovers_both_durable_roots` 从 `journal.apply` 验证检查点发布的两种耐久结果。World 和分配器在本证明中仍是类型化调用，其具体错误可达性由 V5 提供。Unload 的网关通知送达由数据通路验收。

主控在 #1102 登记候选之后试套[公开入口登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/public-unload-broadcast-integration-candidate.patch)。ning 在同一候选的完整 `functional` 日志中核对已有的两个协调器用例和上述检查点维护用例。公共入口继续复用同一份原生封口。

### 公开调用何时定向撤销一个沙箱

对任意已解码操作，`sandbox_iff` 刻画了公开 journal 和协调器选择 `Sandbox id` 的充要条件。它要求操作结束访问、公开调用成功、返回状态的 `current` 为真，且返回状态的本地映射含有这个 `id`。同时给出本次成功 BEGIN、命名空间借用、录入结果与完整公开回复之间的关系。任何错误回复都排除了定向撤销。

对 Unload，`unload_sandbox_iff` 进一步给出两条互斥的录入路径。原载入和认证都必须成功。重放时，实际查到的会话和条目索引对应完整相等的 intent，返回状态取自这条记录。首次录入时，查找先返回缺失，随后原追加给出新收件箱和索引，原保存收到这个新收件箱及载入交回的 holder，最后在保存返回的同一个事务上提交成功。公开回复保留 BEGIN 返回的连接。`two_versions` 在同一个双条目收件箱中表明，历史 Unload 重放没有任何可返回的定向目标，当前 Unload 重放的成功回复只对应沙箱 10。[定理及见证](public-begin/PublicSandboxTarget.lean.in)

本段从已解码值和 V5 实际调用的返回观察出发。独立认证上下文来源、具体 JSON 编码字节、SQLite 物理耐久性及网关通知送达仍由各提供方验收。主控在 #1103 的登记之后试套[定向撤销登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/public-sandbox-target-integration-candidate.patch)。

### 首次 Unload 成功时映射来自哪一行

`public_fresh_iff` 从同次公开 BEGIN、命名空间借用、成功载入以及原查找未命中旧键开始。对于任意成功回复与撤销动作，它给出写入前的会话行、认证、追加、保存和提交的充要条件。原追加只能在第一个匹配请求会话 ID 的行成功。该行持有本地映射，来源执行代与请求一致，最后一项操作允许发起 Unload。新状态保留这一行的完整映射和拒绝信息，完整 intent 与入参相等，当前版本等于接受版本，`current` 为真。公开调用因此一定返回 `Sandbox`，目标就是写入前的映射。原查询命中旧键时沿用上一节的重放定理。[来源定理](public-begin/UnloadTargetSession.lean.in)

`appended_frame` 同时给出新收件箱的完整值：仅选中行追加一条待处理的原意图，索引等于此前条目数，其他行和收件箱字段保留。配对见证使用同一合法 Unload；有映射时成功，单独移除映射后，原记录函数返回 `UnsupportedInput` 并保留整个收件箱。在其他前提下，原首错仍可能先于映射检查。实际数据库耐久状态和网关通知仍由提供方验收。

主控在 #1106 试装后应用[公共登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/unload-target-session-integration-candidate.patch)。ning 可在同一候选的独立验收检出应用[测试登记补丁](unload-target-session-native-candidate.patch)，运行以下配对用例。退出码为零、完整测试名和 `1 passed` 都须匹配。原完整普通与 Stage1 验收继续使用未叠加测试补丁的选定源码。

```bash
git apply --check --index verification/experiments/stage1-protocol/coordinator-revocation/unload-target-session-native-candidate.patch
git apply --index verification/experiments/stage1-protocol/coordinator-revocation/unload-target-session-native-candidate.patch
cargo --config scripts/check-profiles.toml test --locked --offline -p sandproof-controller-service --lib \
  controller::lifecycle_inbox::tests::proof_append::fresh_unload_needs_the_prewrite_mapping -- --exact
```

### Unload 何时保留现有连接

公开调用返回成功且锁内选择无动作，当且仅当本次 BEGIN 载入的收件箱通过认证、查到完整相等的 intent，且该条目接受版本与所在会话的当前版本不同，或会话没有本地映射。返回的全部工作状态取自实际命中的会话和条目，返回的 journal 保留本次 BEGIN 交还的连接。反向证明使用首次写入的原追加守卫排除新写入，它成功时总有当前映射。正常返回错误时，无动作恰好对应同一次 journal 返回该错误且其构造器有别于 `CommitUncertain`。该分类从已解码值和原调用观察开始，实际网关与 VM 的行为由对应提供方验收。[充要条件与见证](public-begin/UnloadRetainedRoutes.lean.in)

对同一载入中任意两个命中同会话的 Unload，若它们都通过封套校验且会话仍有映射，则旧版本重放满足保留连接的条件，当前版本重放选择该映射中的沙箱。[配对原生回归](unload-retained-routes-native-candidate.patch)用实际 Create、Unload、Resume 和第二个 Unload 建立合法 SQLite 收件箱，从同一会话取出两个完整请求。在同一 watch 已收到首次撤销后，测试逐次检查重放送达的新通知及磁盘行。另一组值见证仅改变同一当前工作状态的映射，核对实际生成的决策分别返回定向撤销和无动作。主控可在首次 Unload 写前映射候选上试套[登记增量](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/unload-retained-routes-integration-candidate.patch)。

`InboxState.Values.inbox` 用于测试查找和状态投影。其配置有两个槽，槽记录却为空，`lookup_fixture_refused` 证明原完整校验会返回 `CorruptStore`。前面基于这个具体值的双版本定理以成功载入为前提。真实可载入的正例取自上述 SQLite 回归。

### 成功载入的 Unload 一定有映射

真实收件箱校验会扫描每个会话的全部条目。成功返回时，各条目的接受版本均小于等于所在会话的当前版本，每条 Unload 所在的会话都有本地映射。证明沿原载入器返回的同一收件箱倒推，不要求其它可能的解码结果可表示，也不要求编码器总是成功。首次写入继续使用原追加守卫给出的写前映射。[校验与公开回复定理](public-begin/ValidatedUnloadMapping.lean.in)

因此公开 journal 成功时，回复里的完整 intent 等于入参。接受版本严格小于回复的会话版本时，且仅在此时，锁内选择无动作。两版本相等时选择该回复映射的 `sandbox`。单独调用撤销函数时可以构造的无映射工作状态，已经被这条公开成功路径排除。实际通知、SQLite 耐久性和网关事实沿用各提供方的验收分工。

主控在 #1110 组合上应用[登记增量](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/validated-unload-mapping-integration-candidate.patch)。[定向原生测试](validated-unload-mapping-native-candidate.patch)从真实 Create、Unload、Resume 和第二个 Unload 取得同一 SQLite 会话。原校验接受该行，清除映射或将当前版本退回历史版本的两个内存副本均返回 `CorruptStore`。测试最后从只读连接重新载入整个收件箱。

### 首次 Unload 的保存更新和事务返回

首次 Unload 通过追加、新收件箱校验和编码后，`bounded_save_result` 处理编码长度小于或等于配置预算的路径。配置预算上界保证这条路径落在现有 SHA 库合同的正常长度域。借用同一存活连接的标准保存方法把全部编码字节送给摘要方法。实际更新语句的两个 BLOB 参数依次为这些字节和完整的 32 字节摘要。在当前 SQLite 适配合同下，每次正常返回均带回此次写入后的读视图。对应定理保留 owner 的其余字段。[保存更新证明](public-begin/PublicUnloadSave.lean.in)

`fresh_write_dispatch` 从同一次公开 BEGIN、载入和已认证的 Unload 得到追加后的收件箱与完整状态。SQL 报错时，协调器保留原 `Sqlite` 错误并选择无动作。更新零行或多行时返回 `CorruptStore` 并选择无动作。这两项无需提交观察。恰好一行时，原提交接收本次写入后的 owner，公开结果和撤销选择沿用该提交的实际返回。编码的具体字节由所调用的方法提供。SQL 调用的回执与后续物理耐久性由 V5 提供，接收端是否收到撤销仍由网关验收。[提交与撤销证明](public-begin/PublicUnload.lean.in)

主控在应用保存编码的登记增量后，采用本段的[登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/save-update-integration-candidate.patch)。完整事务作业通过 `PublicUnloadSave` 引入先前的拒绝页和本段的四项审计。

### 载入与保存的编码调用

公开 journal 的实际读取和保存字典在接收同一个完整 Inbox 和同一个事务持有者时，得到相同的编码结果。有存活事务时，每次调用都把完整 Inbox 交给该连接上的编码器，并保留返回的字节或 JSON 错误以及原持有者。[编码调用证明](public-begin/RecordCodecPorts.lean.in)

在同一次 BEGIN、载入、准入、追加和保存校验通过后，若事务槽已空，原解引用产生 panic。编码的外层失败或发散沿原保存、录入和公开协调器传播，此时尚未执行 UPDATE、提交或撤销分派。正常返回的 JSON 错误及行数结果仍由前述证明连接。具体编码器调用和 Serde 的字节语义继续由相应提供方验证。主控在保存更新候选之后采用[编码接线登记增量](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/codec-ports-integration-candidate.patch)。

### 首次 Unload 在追加前被拒绝

从同一次 BEGIN、命名空间借用和真实 `load_using` 的完整返回开始，若信封与配置通过认证、整个收件箱没有该键且存在同一会话，录入会选择首个同会话行。`fresh_refusal` 使用原 `record_existing_contract` 的有序判定。该判定拒绝 Unload 时，`Inbox::record` 返回原收件箱，`record_using` 交回载入结束时的完整 holder，公开 journal 返回相同的首错，协调器选择不撤销。这个分支只可能返回 `Conflict` 或 `UnsupportedInput`。证明无需提供保存、提交或通知的执行结果。[首错与协调器决定](public-begin/PublicUnloadRefusal.lean.in)

`mapped_guard_order` 固定同一个合法 Unload、映射到沙箱 10 的同一个会话和不匹配的执行代。容量为 2、已有一条记录时，保留给 Destroy 的最后一个位置先触发 `Conflict`。容量为 8 时，到达操作形状检查并返回 `UnsupportedInput`。两次调用的撤销选择均为 `None`。真实锁和网关信号的效果沿用原应用验收分工。

若整个收件箱既没有该完整键，也没有请求指定的会话，`missing_session` 复用 `record_new_session_contract`。按原 Rust 的 `freshDecision` 顺序，它必然拒绝 Unload，并把原错误带回公开 journal。收件箱和载入结束时的 holder 均保留，撤销选择是 `None`。`missing_session_guard_order` 固定一个合法 Unload，分别改变载入值的窗口和占用情况。窗口不匹配总是先报 `Conflict`，即使槽位已被另一会话占用。窗口匹配后，已占用报 `MaintenanceCapacity`，可用槽位才到达操作检查并报 `UnsupportedInput`。该结论从本次载入的返回值开始，物理收件箱及网关观察仍由提供方验收。[查无会话的实际录入和四个见证](public-begin/PublicUnloadRefusal.lean.in)

已经按 #1081 和 #1083 组装协调器登记的候选，主控可在引入本页及 `public_begin.py` 后应用[首错证明的增量登记](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/refusal-integration-candidate.patch)，一次纳入一页、五项审计。已经采用 #1087 的组合使用[从 #1087 补入两项审计的增量登记](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/missing-session-integration-candidate.patch)。五个组件把登记器本身列为输入，分别是 `digest-uses`、`record-reply`、`standard-blob`、`standard-digest` 和 `standard-save-digest`。主控采用这一版计数时，须取得这五个读取器对新登记器的复验。若同批采用 `protocol-record` 的协调器输入调整，先处理该组件，再应用增量登记。[组装基线](https://github.com/VeriInfra-Lab/sandproof/issues/635#issuecomment-7231590235)

后三个读取器有内部依赖。先验收 `standard-blob`，再处理读取其清单的 `standard-digest`，最后处理同时读取前两份清单的 `standard-save-digest`。

## 复验与登记候选

在证明机干净候选上使用固定工具和现有重锁，给出新的私有输出目录。

```bash
SANDPROOF_ACCEPTANCE_ROLE=formal PYTHONDONTWRITEBYTECODE=1 \
  bash scripts/python-entry.sh verification/experiments/stage1-protocol/coordinator-revocation/check.py \
  --tools "$proof_tools" --packages "$fixed_lake_packages" --lock "$shared_proof_lock" --output "$new_output"
```

`--tools` 下应有原 `aeneas` 与 `lean-mcp`。入口从 Git 解包源树，保留五份 Charon 产物、公开 journal、具体解码器和联合视图的 Lean 生成体、隔离的 Lake 构建、实际文件诊断和审计。联合视图的两份 `*_Template.lean` 只由翻译器输出，实际联合工程使用已登记的五个函数绑定和四个类型绑定。

交主控登记这个形式入口及 `SandboxModel.Lifecycle.Protocol.CoordinatorRevocation` 的九条审计。覆盖记录可登记“在已解码 `Result` 上证明应用撤销选择，全文重放命中给出实际查询和选择，原父函数接线经实际 Charon 核对”，适用版本取通过对应检查的候选。生产协调器是现有原生输入，相关登记与冻结由主控结合 #1061 逐闭包复核。

[公共登记候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/registration-candidate.patch)供主控在包含本包的候选上审阅、试套。[覆盖记录候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/coverage-candidate.patch)注明已实测的源码和边界。登记通过 `scripts/verify-stage1-protocol.sh` 默认使用的 `full` 计划调用同一检查器。其原生前提包括已封口的完整 Linux `functional` 日志中的两个指定测试，以及原 `stage1-inbox-lookup`、`stage1-inbox-state` 和 `stage1-create-transaction-link` 收据。单项命令和缺少封口的日志可用于开发复核。

[默认入口的输入候选](https://github.com/VeriInfra-Lab/sandproof/blob/9d9f575b265570851141f5c7334a285c29405626/verification/experiments/stage1-protocol/coordinator-revocation/inputs-candidate.patch)列出相对 #1061 新增的全部路径以及原 `unload_audits.py` 的更新。它覆盖协调器、录入、BEGIN 所用的生产源码、证明、薄根、原始抽取与物化入口。事务独立清单一并列出这个共享检查文件的候选内容。主控还需核对既有公共工具冻结以及同一候选的原生封口。

登记子任务在分配的四核内继承并核对原协调锁描述符。检查点读取五份指定 LLBC、公开 journal 和具体解码器各自的五份生成产物、真实内核命令的退出状态与日志、物理文件和原服务回执。收敛与 Create 有限计划继续按各自的原任务清单验收。主控合入时需重新校验受影响的公共冻结和完整原生输入。

ning 在同一候选运行普通完整检查，核对现有 `historical_unload_keeps_resumed_route_current_unload_revokes_it` 与新增 `uncertain_commit_selects_broadcast_only_for_access_ending_operations` 两个原生断言组。前者通过原应用和受控端口观察实际通知，后者覆盖不确定提交和普通拒绝的决策边界。完整公共入口和实际网关分别验收。

### 首次 Unload 的分支检查

首次写入返回 Recorded 后，事务先用保存所得的 owner、请求 binding 和来源 incarnation 检查活动分支。原检查返回 Conflict 时，公开 journal 原样返回 Conflict，协调器选择 None。成功通过检查后才在返回的 owner 上提交。已存在的全文重放在分支检查之前返回。对应的逐文件声明为 `PublicReplay.fresh_unload_gate_conflict`。公共广播分类中的 `finishRecording` 包含检查和提交两步；`broadcast_iff_commit` 在本次写入通过检查的条件下将 CommitUncertain 定位到原 commit。形式模型以原分支检查的返回为输入，SQLite 上活动分支如何返回 Conflict 由 #1030 的分支验收覆盖。
