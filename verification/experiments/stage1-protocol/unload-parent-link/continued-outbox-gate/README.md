# 恢复 Unload 首次读取 outbox

`ready_records` 使用一个连接加载已解码的来源行，在同一 World 中恢复历史身份。联合抽取让调用方、实际被调的 `work`、行校验和 Full binding 共享生成类型。检查器同时读回独立的行抽取，逐字核对两者的六个生成声明，含取键、请求存取器和最终构造器。[核对入口](check_gate.py)

`Selected` 明确列出到达工作读取的条件。历史身份已恢复，连接已读出来源集合，实际选行循环在该集合中返回索引，取到该行，且行绑定通过调用方比较。既有组件分别提供首项匹配和完整绑定比较的证明。这里保留这些调用的实际返回值。[选首项](../continued-record-selection/README.md) · [绑定比较](../continued-record-binding/README.md)

| 工作读取处的条件 | 调用方在首次 outbox 查询处的行为 |
| --- | --- |
| 满足 `NoWork` | `work` 返回空。调用方转换为 `Err(CorruptStore)`。 |
| 满足 `FirstError(e)` | 调用方原样返回 `Err(e)`。 |
| 实际返回请求且准备 outbox 语句失败 | 用同一连接准备真实 SQL，返回该 SQLite 错误经过原转换接口得到的错误。 |

前两条对任意后续 SQLite 提供者成立。`NoWork` 描述解码值域，历史恢复成功的持久数据库能否到达某个空分支还需结合 World 与选行不变量。SQLite 读写、服务端事务提交、授权及真实 VM 状态仍各自验收。[调用方定理](ReadyWorkGate.lean.in) · [工作返回合同](../continued-work-outcomes/README.md)

原生用例从公开 journal 生成保存的 NoRequest，再独立编译正常 getter、已有的结束类别错误 getter 和还原版。重开同一数据库，在同一连接用只含 id 的 TEMP 表遮住 outbox。正确及还原版构造一次请求，并在准备查询时报告缺少 action_json。错误 getter 在工作守卫返回 CorruptStore，构造次数为零。原有未遮住 outbox 的成功与反例也继续检查。[用例](../continued-work-receipt/guard.rs.in)

产生 SQL 字面量的长度界复用原读者的内核可判定字符串入口。Option 构造器及其回调、格式化与错误字典沿用同一读者的已登记定义。SQLite 准备和错误转换保留各自的调用结果。ArrayT1 的 Params 实现名采用 #1210 的 bindIn 拼写，只变换限定声明与字典中对它的引用。原始抽取字节、结构字段及各项名称检查均保留。[逐符号接线](reader_view.py)

在 ning 的干净检出用 [native.py](../continued-work-receipt/native.py) 对独立提交归档执行原生检查。证明机用同一候选的正常行抽取及原生回执执行下列入口。入口按固定配置重新抽取调用方与被调函数，校验各自的归档和 LLBC，并检查所有物理 Lean 文件和依赖。主控用本目录的[候选登记](registration.patch)接入共享入口。

```sh
pkg=verification/experiments/stage1-protocol/unload-parent-link
python3 "$pkg/continued-outbox-gate/check_gate.py" \
  --original "$row_original" --native "$recovered_receipt_native" \
  --tools "$fixed_aeneas" --packages "$formal_packages" \
  --lean-mcp "$registered_client" --output "$fresh_output"
```
## 返回证据对应的实际读取

`returned_iff` 对任意已解码输入和具体返回证据给出充要条件。先从真实 `ready_records` 的 `Ok(Some(evidence))` 反推全部读取，再由同一组读取重建这个返回。空成功返回也有精确条件。`empty_iff` 证明返回 Ok(None) 当且仅当最初的历史身份读取返回空。工作读取为空或游标扫描无匹配均不能产生这个正常空值。实际来源选择循环保持历史身份、来源集合及记录向量，随后在返回的索引读取该行。调用方在同一 World 上通过绑定比较，取得实际 `work` 构造的问题。[读取反演与反向构造](IssuedOutboxReads.lean.in)

同一连接准备固定 SQL；当前 namespace 和恢复操作键生成操作号，原 `as_str` 提供唯一参数。实际 `query_map` 使用该操作文本、原回调、单元素数组和上一步的 statement，返回游标及借用后的 statement。真实扫描调用从空状态开始，收到这个游标、同一历史身份、来源集合、World、namespace 和工作问题，并成功返回入口交回的整份证据。Option map、Some 及其调用字典复用原读者的定义。循环不变量复用 [#770 的普通返回规则](../../original-source-rows/OriginalRowsInvariant.lean.in)。扫描内部每一行的业务判断、宿主真实性、数据库持久性继续使用原提供者。

正常和还原的 SQLite 用例在同一连接上单独显示 Pause 操作或原 Create 操作的真实 outbox 行。前者返回原证据并两次构造工作问题；后者返回 UnresolvedAction，仅在扫描前构造一次。既有结束类别错误 getter 在两种视图上均提前拒绝，构造零次。另外，在不兼容的 outbox 仍被遮蔽时，去掉快照的当前操作，三个版本均返回空且构造零次。[原生用例](../continued-work-receipt/guard.rs.in)

ning 沿用上节原生入口。主控在 #1222 后应用[本次登记增量](issued-registration.patch)，同一个 `check_gate.py` 检查扩展闭包。
