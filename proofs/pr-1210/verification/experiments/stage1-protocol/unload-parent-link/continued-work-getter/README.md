# 恢复 Unload 时在同一条记录上读取 End 回执

#1171 的实际 Rust `source_work::full::continuation::work` 在校验后以同一 `record` 调用 `SourceWorkRecord::capture_work_end_receipt`。本包将该调用接到 #1018 的实际 getter，并复用 #1166 的完整回执比较器。起点是已解码的来源记录及 World。

## 输入及结果

| 定理 | 范围 |
| --- | --- |
| `GetterRow.row_round_trip`、`getter_round_trip` | 两个生成视图中的任意完整来源记录都能逐字段往返。捕获材料连同已存 End、观察、恢复和退役材料直接沿用具体类型。锚点中的当前请求、执行来源、凭证、原动作与回执保留原值和顺序。原生快照的操作、生命周期及所有未决命令都有双向映射。 |
| `GetterParent.reads` | getter 的参数由父调用的同一条记录计算。保留外层 Aeneas 结果、内层 journal 错误、缺失值和完整回执。回执含两个绑定和全部 End 变体及 seal 字段。 |
| `first_errors`、`first_guards` | 同一 World 恢复身份并选中首条匹配行后，行校验拒绝优先。校验成功后传播 getter 的 journal 错误。缺回执、回执全文不匹配、VM 不符、缺沙箱依次返回 `CorruptStore`，结论量化于后续构造调用。 |
| `first_construction` | 在具名的校验、沙箱读取、要求读取和复制条件下，实际父调用将恢复身份、首行的 Full、已读回执与同一沙箱行的策略送至构造器。 |
| `Case.normal`、`mistagged_refusal`、`mistagged_refutes` | 用原 `noRequestSaved`、一份具有对应计划和沙箱的 World，以及相同的校验成功、复制和真实构造器接线检查同一个完整输出合同。正常版构造出含 `NoRequest` 的完整请求。真实 Rust 错标版在该行读到相同绑定和 seal，却返回 `Returned`，导致父调用返回 `CorruptStore`。 |

`GetterRecordValues` 固定实际行使用的外部类型。`GetterNativeValues` 连接两套原生快照生成类型。`WorkParentGetterTransport` 在 getter 和保存的回执表示之间转换。`GetterParent.calls` 只实例化 #1171 的两个符号，即行上的 getter 和完整回执比较。正式定理没有独立挑选的第二条行、行相等前提或可任意替换的比较结果。

行校验器、编码和摘要端口、其余指定的读取和复制仍各有提供方。一般结论在 #1018 声明的 `Representable` 域内。具体见证验证一组解码值。SQLite 字节解码与持久接受、认证来源以及 VM 和网关的运行事实仍由各自提供方与 ning 验收。

## 验收入口

从 #1171 的 `recovered-parent-work` 和 #1166 的 `recovered-receipt` 输出读取逐文件注册服务回执。检查器固定父工程的 293 个输入和两版 getter 工程的 273、280 个输入，核对 271 个共同文件字节相同，再用 #1018 的原校验器复读编译输入、LLBC 和生成声明。两份新工程有独立源码与构建目录，分别有 299、306 个物理输入。错标工程同时引用正常规格和错误 getter 的独立声明。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-getter
python3 "$component/test_inputs.py"
flock "$proof_lock" python3 "$component/check_getter.py" \
  --parent "$recovered_parent_work" --getters "$recovered_receipt" \
  --native "$recovered_receipt_native" \
  --accessor-original "$SANDPROOF_SOURCE_END_ACCESSOR_ORIGINAL" \
  --accessor-wrong "$SANDPROOF_SOURCE_END_ACCESSOR_MISTAGGED" \
  --accessor-wrong-project "$SANDPROOF_SOURCE_END_ACCESSOR_PROJECTS/receipt-no-request-as-returned-project" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/recovered-getter-row"
```

`registration.patch` 供主控在 #1171 的登记之后应用，将两版纳入现有 V3 入口，复读 #1166 同源原生探针的正常、错标、还原三组结果。ning 的整套验收需要完整上游回执和各自工程的全文件注册服务检查。
