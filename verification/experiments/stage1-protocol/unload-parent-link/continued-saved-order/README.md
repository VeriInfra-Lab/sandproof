# 恢复 Unload 时，先取 saved，再校验来源行

`full::continuation::work` 从已解码的来源行和同一个 World 读取计划。已有计划且读不到保存的 continuation 时，正常父调用返回 `Ok(None)`。这覆盖了计划没有捕获，以及有 handoff 但其中没有 saved 两种情形。#1167 的 `validate-before-saved` Rust 错误版只把 `validate_record(record, world)?` 提前到读取 saved 之前。当同一行的校验结果是 `CorruptStore`，错误版返回该错误。

[同一个合同和首错定理](SavedOrderProof.lean.in)把父函数作为参数。正常证明直接应用 #1208 的 `missing_plan_capture` 和 `missing_saved`。错误证明对任意行校验首错给出父调用的实际返回，再取缺 saved、校验失败的行反驳该合同。零材料预留定理在 Full 绑定成功、键比较成功且真实预留端口返回非零量的条件下导出拒绝。#1167 的 SQLite 读者在重开的 World 上另行检查实际行校验与父调用。[原始读者](../continued-work-control/prefix.rs.in)

[闭合的解码值反例](SavedOrderWitness.lean.in)给出一份存在 handoff、没有 saved 的计划，同一份 Destroy 记录在真实 Full 绑定和行校验处分别产生 `Conflict` 和 `CorruptStore`。两个父调用分别得到 `Ok(None)` 和 `Err(CorruptStore)`。例子给外部叶类型取 Unit、提供一次成功计划查询和实际 handoff 字段投影，其余未到达的外部调用均返回失败。全称证明对这些提供者保持参数化。这里证明的是解码值与返回值；构造次数由原生探针观测，SQLite 解码、耐久提交、授权、网关和 VM 的实际状态另行验收。

## 从同一候选复跑

在 ning 从候选提交的干净 Git 归档运行 [#1167 原生驱动](../continued-work-control/native.py)。驱动实际编译正常、两种错误及还原版，运行两套 SQLite 读者。首错错误版须在构建成功后命中原断言。缺 saved 且行损坏时，正常与还原均观察到无请求、构造零次；错误版观察到 `CorruptStore`、构造零次。

```sh
parent=verification/experiments/stage1-protocol/unload-parent-link
python3 "$source/$parent/continued-work-control/native.py" --archive-source "$source" --output "$run/native"
```

在同一提交的证明机 Git 工作树，按[证明工作流](../../../../../docs/proof-workflow.md)使用固定 Charon/Aeneas、独立构建目录和共享重锁，复用同批 #1208 的正常联合抽取与 ning 的原生回执。已有同提交的正常抽取时，直接传其原目录。检查会复核原始命令、生成输入和编译版本。

```sh
python3 "$parent/continued-saved-order/test_order.py"
flock "$proof_lock" python3 "$parent/continued-row-validation/capture_row.py" \
  --variant original --tools "$aeneas_root" --output "$run/original"
flock "$proof_lock" python3 "$parent/continued-saved-order/check_order.py" \
  --original "$run/original" --native "$run/native" --tools "$aeneas_root" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/saved-order"
```

[检查器](check_order.py)从正常版已核验的同一归档应用 #1167 原变异，重新运行两个固定工具，复核两版 LLBC 的本地 Rust 输入和生成声明映射。两版复用相同的类型、库适配、真实校验器及 #1208 的正常定理。只有最后一个 `work` 声明的函数体发生变化，错误声明完整装入嵌套命名空间，原始生成文件逐字保留。联合证明根为 `SavedOrderWitness`。公共登记和覆盖改动见[以 #1208 登记为基线的候选补丁](registration.patch)，由主控合并。本组件的局部入口无需 #1193 的 matcher 回执。
