# 恢复 Unload 时，完整回执相等后仍须检查当前 VM

这里检查已解码来源行上的真实 `full::continuation::work`。#1167 已证明无 seal 时，单独改变当前 VM 可以保持 getter 的完整输出。这里沿 #1208 的联合抽取继续到两个父调用的返回值，使用同一套类型、同一个 World、同一个行校验器、同一个 `from_ended_source` 构造器。错误版只删除 Rust 条件中的 `Some(saved.vm) != record.work.anchor.native.current_vm`。

| 来源行的当前 VM | 正常版及还原版 | 仅比较回执的错误版 |
| --- | --- | --- |
| 与 saved 一致 | 返回完整请求，构造 1 次 | 返回同一请求，构造 1 次 |
| 缺失 | `Err(CorruptStore)`，构造 0 次 | 返回同一请求，构造 1 次 |
| 有值且编号不同 | `Err(CorruptStore)`，构造 0 次 | 返回同一请求，构造 1 次 |

[父调用定理](ReceiptVmProof.lean.in)对任意表示和逐符号调用参数成立。`EqualReceipt` 给出键、计划、保存值、校验成功和完整回执的 getter 与比较结果。`original`、`missing`、`different` 在 VM 比较处拒绝，证明不要求后面的 sandbox 查询、克隆或构造成功。`constructs` 在 `Tail` 的逐调用成功条件下证明错误版返回请求。`matching` 证明正常版在同样条件下返回相同请求。`question` 固定身份中的 key、epoch、generation 和 **saved VM**，以及 Full、来源要求、完整回执、网络策略、文件策略。

[见证](ReceiptVmWitness.lean.in)在同一个实例中代入三种当前 VM，证出上述结果并反驳同一个 `Contract`。正常和错误函数分别取自自己的实际生成文件，错误版失去的两个比较字典及其外部签名逐项核对。实际校验器会对 Unload 绑定、计划、预留量及撤销资格求值。VM 和回执复用 #1167 source-origin 视图中的原类型声明。回执比较覆盖两个 32 字节字段和带可选 seal 的完整结束值。

[见证输入](native_values.py)从两版原生读者都使用的已保存 SQLite 镜像中提取 `PrepareOriginalContinue` 及唯一在用来源行。它核对键、代、VM、无 seal 结束值及两份绑定，向 Lean 传入数字和定长字节数组。两条负例只改已读行的当前 VM。其余抽象字段共用同一表示。World 查找、逐字段比较、Full 合法性、字节预留、结束行校验和 getter 在联合视图中是具名接口。一般定理显式量化这些调用；见证为其提供固定输入，#1167 的真实 SQLite 读者另行执行这些生产实现并计数。此切片覆盖直接调用的已解码值，外层可达性、持久接受、文件或 VM 的实机事实仍由各提供者验收。

## 两版何时返回不同结果

`value_difference_iff` 量化任意当前 VM，以及沙箱查询、Full 读取和克隆等全部后续调用的结果。前提是两版对同一行和 World 均取到 saved、通过行校验，且 getter 返回完整的 saved 回执并通过比较，且原 VM 比较器按编号判等。此时，两版的返回值不同 **当且仅当** 同时满足以下两项。

- 当前 VM 缺失，或编号与 saved 不同。
- 错误版的后续结果有别于 `Err(CorruptStore)`。

VM 匹配时，`same_result` 直接给出两版整个调用结果相等，后续失败也在等式内。`different_results_iff` 提供使用实际比较布尔值的版本，`missing_sandbox` 给出缩短版在沙箱查询为空时的首错。

`Witness.absent_sandbox` 沿用上表的 SQLite 来源行参数和计划，只在解码值见证里把沙箱查询结果切换为 `None`。任意当前 VM 下，两版均返回 `Err(CorruptStore)`。VM 缺失或不匹配时，正常版在 VM 检查处返回，错误版走到沙箱查询才返回。此见证描述父调用在给定查询结果下的行为；原生对照继续使用存有沙箱的 SQLite 镜像。持久状态能否产生缺沙箱而留计划的组合由恢复路径验收。

## 复验

ning 在候选提交的源码归档上运行 #1167 的原生入口。若同批已运行，复用两套 SQLite 镜像、全部日志及回执目录。

```sh
parent=verification/experiments/stage1-protocol/unload-parent-link
python3 "$source/$parent/continued-work-control/native.py" --archive-source "$source" --output "$run/native"
```

证明机使用同一提交、共享重锁及独立的 Lake 构建目录。已有同提交的 #1208 正常联合抽取时直接复用。

```sh
python3 "$parent/continued-receipt-only/test_receipt.py"
flock "$proof_lock" python3 "$parent/continued-row-validation/capture_row.py" \
  --variant original --tools "$aeneas_root" --output "$run/original"
flock "$proof_lock" python3 "$parent/continued-receipt-only/check_receipt.py" \
  --original "$run/original" --native "$run/native" --tools "$aeneas_root" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/receipt-only"
```

[检查器](check_receipt.py)复读两版编译输入、原生回执和镜像，重抽错误父调用，构建 `ReceiptVmWitness` 并检查全部物理文件及定理依赖。[公共登记候选](registration.patch)接在 #1211 的登记之后，[差异定理的登记增量](difference-registration.patch)接在 #1212 登记之后，复用同一物理检查根和原生对照。由主控协调统一入口，普通及整套验收交 ning。
