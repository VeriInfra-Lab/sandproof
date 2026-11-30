# 失败 Pause 的原执行恢复身份

首次 Unload 已取得原生快照后，若原执行尚未完成，父调用会查找可继续的历史工作。当前操作号用于读取失败 Pause 的计划和账本，本地绑定中的操作号用于读取原执行计划。两者可以不同。原生见证通过公开 journal 路径创建这段历史，重开 SQLite 后仍能读回同一工作身份。[任务 #635](https://github.com/VeriInfra-Lab/sandproof/issues/635)

## 定理和范围

| 定理 | 结论 |
| --- | --- |
| `success_iff`、`none_iff` | 对任意生成的 World、绑定、原生快照和目标身份，精确刻画真实 `historical_identity` 的有值返回和空值返回。 |
| `Eligible`、`Recorded` | 九项前置条件包括当前操作存在、所有者一致、Running、非终态、无不确定动作、Pause、失败状态、同一 epoch 和当前 VM 存在。两份计划按各自的键读取。Pause 计划的 epoch、代和已保存 continuation 的 VM，以及原执行计划的代和 VM，必须与候选身份吻合。账本比较整个操作，含 ID、epoch、种类以及状态内的失败原因。 |
| `activation_iff`、`logical_contents`、`effect_contents` | 按激活命令的 sandbox、epoch、代、VM 查逻辑效果，从行中取当前尝试号，缺行时取 0。只有该次尝试的 `Acknowledged(Succeeded(_))` 支持成功。实际有限表循环按首个匹配键读取。 |
| `unrecoverable_reader`、`incomplete_unrecoverable` | #1160 安装的原读取器与父调用共用 World、绑定、原生快照和连接。历史条件不成立时，读取器在 continuation 的 SQL 查询前返回空值。父调用已到达原生快照、原执行未完成且事务成功取到连接时，首错为 `UnresolvedAction`，跳过最终来源观察请求的构造。 |
| `recovered`、`recovered_with_rows` | 完整生成 World 上的正常见证含两个不同操作号。保持这两份计划不变，任意改变账本行和激活状态，仍能精确判定同一身份是否返回。 |

`HistoricalWrong` 对同一个 `SuccessContract` 和同一个有值见证检查错误版。错误版只在真实 Rust 的 Pause 条件后加上当前操作号必须等于本地操作号的限制。对原执行和 Pause 号不同的见证，该限制会拒绝恢复。

本包从已解码值和已选择的父快照开始。正常、非空身份之后的 continuation SQL 游标、工作和动作解码仍由 #773 等切片提供。V1/V2 提供当前意图与耐久发送，V4/V5 提供本地接受和结果，V6 提供真实 VM、文件和激活动作的事实，V7 提供认证上下文。World 内已确认的激活记录只描述该 World 的返回值。业务来源、事务快照与真实网关仍依赖相应提供方。协调器锁内撤销的证明在 [#1128](https://github.com/VeriInfra-Lab/sandproof/pull/1128)。

## 原始输入与复现

基线为 #1160 的 `de0bef0b5aa7c50aaa26a494fcee836ad96d9676`。正常生成体与 source-origin 历史库存逐字节一致，库存的 283 个工程输入逐项校验。两版都从归档源码、同一透明根 `validate_execution_origin` 和固定 Charon/Aeneas 开始。检查器检验 IR 中嵌入的完整 continuation.rs、函数签名、Rust 业务函数透明性和目标平台。在正常版中复用 #751、#773、#1160 的原生完成门、历史读取器与父调用；两个版本使用相同的生成类型、字段规格和有值见证。手写 Lean 直接调用选定版本的原生成体。

下列独立复核使用现有共享证明锁、新输出目录和原工具安装。父套件已持锁时直接调用组件。每版生成的 `inputs.json` 是该版物理导入闭包，`physical/checked.json` 由逐文件内核、同服务诊断和审计读回产生。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/historical-identity
python3 "$component/test_inputs.py"
flock "$proof_lock" python3 "$component/check.py" --variant correct \
  --parent "$parent_capture" --native "$original_native_capture" \
  --output "$run/correct" --tools "$aeneas_root" --packages "$lake_packages" --lean-mcp "$lean_mcp"
flock "$proof_lock" python3 "$component/check.py" --variant same-operation \
  --output "$run/same-operation" --tools "$aeneas_root" --packages "$lake_packages" --lean-mcp "$lean_mcp"
```

### 错误版的生成位置

错误版在真实 Pause 守卫后插入一行操作号比较。原 Aeneas 输出中的账本闭包位置从第 56 行移到第 57 行，历史读取器的结束位置从第 59 行移到第 60 行。检查器逐字节比较正常生成体，只允许错误版的类型文件出现这处闭包位置移动。函数文件还须保留读者签名和相邻全部声明，并在该读者体内出现比较两个操作号后提前返回空值的分支。源映射须指回本次抽取的本地 Rust 闭包及透明函数。

Lean 直接读取各自真实生成的类型和函数文件。`HistoricalWrong.distinct_refused` 对任意 World、同一组两个不同操作号的输入证明错误读者返回空值。`HistoricalWrong.wrong` 再用原有的具体 World、计划和激活见证排除同一个 `SuccessContract`。两版形式入口及 ning 的原生探针沿用上文。

## 交给 ning 和主控

主控按 #1156、#1157、#1158、#1159、#1160、本包的顺序应用组件内的登记候选。补丁给原 `stage1-unload-parent-transaction` 增加 `historical-identity-correct` 和 `historical-identity-same-operation`。ning 复用统一原生归档和 Cargo 目标，运行正常、错误、恢复三版同一个 Rust 测试。该测试在重开的真实 SQLite journal 中核对 Pause 号与来源号、恢复身份及读取工作，再逐项改变九个原生条件。错误版须编译成功并在同一身份断言处失败；恢复版须再次返回原工作。公共登记、普通与实机验收由 ning 在组合提交上取证。

本切片当前的开发实测范围与仍待执行的验收项见 PR 正文。复核时保留各版原始回执和失败记录。

后续组合已接入 #1168 的登记候选时，主控再应用[历史身份检查器登记修订](capture-registration.patch)。
