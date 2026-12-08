# Unload 回执与来源记录的 VM

本批承接 #1166 的 `0a3e5a86e2260e0ab14112ad77ff03ae87ad5920`。两个 Lean 文件从已解码的来源记录开始，使用 #1018 的真实结束回执 getter、#1166 的完整回执比较，以及既有来源记录视图中的 `Option<VmId>` 比较。工作请求的直接 Rust 调用另有两个 SQLite 原生用例。

## 形式结论

`ReceiptVm.no_seal_same_getter` 在 `Representable` 域内覆盖任意记录及原有的编码、摘要返回值。若存有 `NeverReleased { seal: None }`，只改 `work.anchor.native.current_vm` 会保留 getter 的整个返回值，包括先前的错误。带 seal 的两个分支在 End 校验成功后需要核对 VM。若缺 VM，getter 在读取 seal 时返回 `CorruptStore`，后面的两次编码绑定均到不了。两个具体见证分别使用原有的无 seal 和 `NoRequest` 输入。

`ReceiptVm.no_receipt_decides_vm` 对同一条无 seal 且 getter 成功的记录证明，即使同时读到计划和记录两份完整回执，任何只以这两份回执为参数的布尔函数都无法对每个候选 VM 给出正确的匹配结果。证明在同一源记录上分别放入计划 VM 和空 VM，调用原 getter 取得相同回执，而实际可选 VM 比较的结果分别为真和假。`unsealed_witness` 还覆盖存在但编号不同的 VM。见 [getter 证明](RecoveredReceiptVm.lean.in) 和 [比较及反例](RecoveredVmComparison.lean.in)。

取回执使用 #1018 模型的逐次 JSON 编码、摘要等提供者。两次编码可以独立失败。所比较的摘要是给定的 32 字节值。调用方 `work` 的透明抽取、两个外层错误版对同一完整调用者合同的形式反例、真实 SQLite 的解码映射及宿主 VM 事实仍各自跟踪。

## ning 原生验收

在干净的固定候选源码归档上执行以下入口。四个实际编译的版本各运行两个完全相同的读取器，共四次编译、两次正常建库和八次读取。每个读取器都在原路径重开自己的已关闭 SQLite 起始映像。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-control
python3 "$component/test_control.py"
python3 "$component/native.py" --archive-source "$fresh_archived_source" --output "$run/native"
```

| 实际 Rust | 取计划和首错 | 回执相等后的 VM 比较 |
| --- | --- | --- |
| 正常及恢复版 | 通过 | 通过 |
| 将记录校验提前到取 saved 之前 | 同一断言退出 101 | 通过 |
| 仅比较回执，去掉 VM 条件 | 通过 | 同一断言退出 101 |

首错样例复用 #1165 的原 Pause 计划及真正的 SQLite 来源行。直接调用时，无 capture 键返回 `Ok(None)`，无计划返回 `CorruptStore`。当计划存在但缺 saved 且行独立校验也失败时，正常顺序先返回 `Ok(None)`，三条提前返回路径构造次数均为零。顺序错误版在第三行返回 `CorruptStore`。同一未改行仍构造一次。另取有 seal 的 `NoRequest` 行，去除 VM 后检查实际 getter 和工作入口的拒绝。

无 seal 样例使用公开 journal 完成 Freeze，在 Seal 分发前准备原 continuation 并重开数据库。保持真实计划不动，在内存中只改所选行的 VM。原行、缺 VM 的行、VM 编号不同的行均通过真实 `full::validate_record` 并取得与计划相等的完整回执。原版的请求构造次数为 1、0、0；只比回执的错误版为 1、1、1。这些内存反例检验直接调用的输入，外层恢复入口的可达性仍需相应证据。

## 证明机验收

同一批次先取得 #1166 正常项目的完整原始物理回执、父批抽取和原生记录。在共享证明锁内执行下列入口。`check_control.py` 复读父批原始服务回执、比较器产物、getter 输入和本批原生记录，重建 273 个文件的实际导入闭包，执行全项目构建、每份文件的内核检查及已注册服务读取。单文件开发构建和定向诊断的结果单列。

```sh
python3 "$component/check_control.py" --receipt-provider "$run/recovered-receipt" \
  --accessor-original "$SANDPROOF_SOURCE_END_ACCESSOR_ORIGINAL" \
  --native "$run/native" --output "$run/recovered-control" \
  --packages "$packages" --lean-mcp "$lean_mcp"
```

公共登记候选在 [registration.patch](registration.patch)。应用顺序为先 #1166、再本包，由主控在同一候选上运行统一入口。
