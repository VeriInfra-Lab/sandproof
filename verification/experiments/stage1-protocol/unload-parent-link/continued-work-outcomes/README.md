# 恢复 Unload 的 work 返回值

入口是 `full::continuation::work(record, world)`。对任意已解码的来源行、World 和生成接口的实例，`completed_iff` 给出每个业务返回的充分必要条件。外层 Aeneas 计算仍可能失败或发散。定理只对外层成功交回 Rust 结果的调用作断言。[完整定理](WorkResult.lean.in)

| Rust 返回 | 同一行和 World 上的条件 |
| --- | --- |
| `Ok(None)` | 行没有 capture，或用行键找到了计划，但计划没有 capture，或该交接读取不到保存的 continuation（返回 `Ok(None)` 的生成计算）。 |
| `Err(e)` | 行有 capture 但计划缺失，得到 `CorruptStore`。若存在保存的 continuation，依下列次序确定错误。 |
| `Ok(Some(q))` | 命中同键计划、交接及保存值，行校验通过，取得结束回执，两个比较守卫都放行，找到 sandbox 记录和 Full。身份、回执、Full、来源 requirement 及两项策略由实际读取、复制和生成构造器确定。 |

有保存值时先传播 `validate_record` 的错误，再传播结束回执 getter 的错误。getter 返回空、回执不等、当前 VM 不等、sandbox 记录缺失、Full 缺失，依次返回 `CorruptStore`。每条首错条件只要求到达该分支的读取及比较。`WorkReads` 保留 Full、requirement 和策略的实际复制结果。回执与 VM 的全文比较复用同归档的 CaptureCaller。World 读取的持久来源、外部资源、材料哈希和实际发送由相应提供者落实。[首错和空返回](WorkOutcomes.lean.in) · [读取关系](../refound-work-key/RefoundRequestPolicy.lean.in) · [身份与比较](../refound-work-key/ReturnedWorkIdentity.lean.in)

两个既有 Rust 变异使用共同的 `StopContract`。提前验证会在缺少保存值的无效行上返回错误。仅比较回执会在当前 VM 缺失时构造请求。后者另有当前 VM 编号不同的反例。原生入口分别编译原版、两种变异和还原版，通过 SQLite 重开和核心 checkpoint 恢复核对请求，也记录失败分支的构造次数。[提前验证](../continued-saved-order/SavedOrderWitness.lean.in) · [仅比较回执](../continued-receipt-only/ReceiptVmWitness.lean.in) · [原生入口](../continued-work-control/native.py)

主控在 #1219 的共享登记之后应用[候选增量](registration.patch)。沿用三个已登记入口。正常连接调用 [check_key.py](../refound-work-key/check_key.py)，两个错误版分别调用 [check_order.py](../continued-saved-order/check_order.py) 和 [check_receipt.py](../continued-receipt-only/check_receipt.py)。两个错误版接收同一提交的原版行抽取与原生回执目录。各入口对完整物理文件闭包执行内核检查、逐项依赖审计及规定服务检查。ning 接普通、共享原生与整套验收。

已选中行进入上层读取后，工作空值转为 CorruptStore、工作首错传播以及下一步准备 outbox SQL 的接线见[同一生成视图的调用方证明](../continued-outbox-gate/README.md)。
