# 恢复 Unload 后构造的完整请求

在 #1173 的同一条解码来源行和 #1171 的实际 `work` 父调用上，接入 `SourceWork::requirement`、`SourceObservationRequirement::clone`、`NetworkPolicy::clone` 及 `OriginalContinueWorkRequest::from_ended_source`。四个函数均复核 #1018 固定抽取的完整声明。读取和复制复用已有的 Lean 合同，两个生成视图之间使用 #1173 的逐字段双射。

`GetterConstruction.first_answer` 从同一 World 成功恢复的身份及按顺序首个匹配的行开始。行属于 getter 的可表示域、行校验成功、getter 的完整回执与保存值相等、当前 VM 相符，且在恢复键下读到沙箱时，父调用返回成功并携带如下完整请求。

| 字段 | 来源 |
| --- | --- |
| identity | 恢复键及对应计划的 epoch、generation 和保存的 VM |
| full | 选中行的捕获材料 |
| source | 该行的 `work.requirement` 完整读取并复制后的值 |
| end_receipt | 从同一行的真实 getter 读取且比较通过的完整回执 |
| network_policy | 同一 World 中由恢复键读出的沙箱策略，含原顺序、地址与协议 |
| file_policy | 同一沙箱的文件策略引用 |

`Example.normal` 与 `changed_refutes` 使用同一 `Example.Contract`、同一 `noRequestSaved` 和同一 World。正常父调用返回操作号 2，来自捕获记录。#1165 的实际错误父调用将构造器的操作号换为本地锚点的 3。`changed_identity` 给出错误版返回的完整值，`changed_refutes` 从该值投影出不等的操作号。这个错误版也成功构造请求，因此必须核对返回内容。

行校验器的真实执行及其全套首错仍单列。getter 中的编码与摘要端口沿用 #1018 的逐符号条件，函数项调用沿用 #1171 的合同。本结论从解码值开始；SQLite 提交、实际认证与网关、VM 运行事实由各自提供方验收。

## 复核

严格入口先读 #1173 的正常工程和 #1171 的错误工程的完整注册服务回执，再核对 #1018 原始 LLBC、生成体和四条具体声明。错误父体直接取自 #1171，检查器确认全部差异仅在最后一个操作号；为让两个父函数在同一工程可引用，检查器只更换错误视图的外层命名空间，再逐字检查体内声明。两个独立工程都逐文件执行内核、注册服务与审计，并复读 #1165 的同源正常、错误和还原原生探针。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-fields
python3 "$component/test_inputs.py"
flock "$proof_lock" python3 "$component/check_fields.py" \
  --getter "$recovered_getter_row" --parent "$recovered_parent_work" \
  --accessor "$SANDPROOF_SOURCE_END_ACCESSOR_ORIGINAL" --native "$recovered_work_native" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/recovered-question-fields"
```

主控在 #1173 的登记候选后应用本包 `registration.patch`。开发侧独立构建和新增文件服务检查、既有依赖全文件读回及 ning 正式验收分别记录。
