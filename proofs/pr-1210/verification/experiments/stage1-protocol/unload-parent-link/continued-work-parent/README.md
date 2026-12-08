# Unload 已恢复记录的实际 work 调用

从解码后的来源行及 World 开始，检查 `source_work::full::continuation::work`。本组件接在 #1170 上，复用 #1165 的两份实际父调用抽取、#1167 的原生构造计数和 #1168 的类型及值提供方。正常版与本地操作号替换版的工作声明分别由固定 Aeneas 的原始输出物化，两边各有独立的 Lean 工程。

## 首错和构造参数

| 同一行、同一 World 上的观察 | 正常父调用的结果 |
| --- | --- |
| 无 capture 键 | `Ok(None)` |
| 有键但无计划 | `CorruptStore` |
| 计划无 capture，或 capture 无 saved continuation | `Ok(None)`，即使随后调用记录校验会拒绝 |
| 已从历史中恢复且选中首条匹配行，记录校验拒绝 | 原样返回校验错误 |
| 校验通过，结束回执 getter 拒绝或返回空值 | 分别返回原错误或 `CorruptStore` |
| 回执比较不等 | `CorruptStore`，先于 VM 比较 |
| 回执比较相等，行中的 VM 缺失或与 saved.vm 不等 | `CorruptStore`，先于沙箱查询 |
| 回执及 VM 都匹配，但 World 中查不到该沙箱 | `CorruptStore` |
| 先行调用均成功 | 构造器收到恢复键、计划的 epoch 和 generation、saved.vm、该行的 Full 副本、来源要求副本、getter 实际读出的回执，以及同一沙箱行的网络策略副本与文件策略 |

`before_validation` 对任意后续调用结果成立。`first_record_validation_error` 和 `first_record_receipt_error` 从真实历史恢复及首行选择得到同一 World 上的计划。`refusal_after_read` 覆盖表中的两次比较与缺沙箱。提前返回定理均量化于任意构造器。实际调用声明在这些路径直接返回，#1167 的原生探针对具体路径另计构造次数。#1168 的 `RetainedFull.no_late_missing_full` 给出取到同一行的键后可读其完整 Full 的条件和结果。

`ConstructorCall` 逐参数规定实际调用和构造返回值的传播，允许构造器失败或发散。`constructs_with_recovered_key` 对任意满足该路径前提的输入成立。`first_constructs` 将同一 World 上的真实历史恢复、计划查找、沙箱查找与首条匹配记录接到构造器，传入完整的恢复 identity 和该行的 Full。正常及错误工程的 `LocalCase.expected` 复用一个合同和同一个首行见证，构造器使用 #1018 原实现。正常调用构造 Pause 的操作号，错误 Rust 把它换成本地绑定的操作号。键的其他字段和两个策略保持在相同输入上。`local_operation_refutes` 直接驳回原合同。这个构造见证给前置的 validate 和 getter 提供成功结果。SQLite 探针另从真实 journal 重开并读取工作请求。

## 表示和依赖

- `RecordKeyActual` 与父生成体中的取键声明逐字比对，`SourceEndAccessorView` 与父生成体中的构造声明也逐字比对。World、计划与沙箱查询用既有生成视图，Full 读取及 clone 使用 #1168 的同一批表示。函数项的调用仅要求在传入原 `CaptureHandoff::original_continuation` 时返回原函数的结果，这个逐符号条件由 `Later.onOriginal` 显式携带。
- `Later` 列出记录校验、回执读取和比较、来源要求读取和复制、策略复制、请求构造的精确类型。拒绝路径量化于这些调用。成功路径列出各步返回的条件。`LocalCase` 将完整回执送入已抽取的 #1166 比较器，并将构造参数映射到 #1018 的类型。把实际 getter 和校验器的所有输入从同一解码行无条件接到这些参数，仍需单独证明。
- #1167 的提前校验和省略 VM 两版已在原生探针到达对应断言，本组件的形式错误版是 #1165 的本地操作号替换。数据库提交、JSON 字节、认证、实际 VM 和节点验收分别由原提供方负责。

## 复核

`--payload` 接收 #1168 正常完成输出，含 `project`、`result.json`、`physical/checked.json` 和原注册服务日志。`--captures` 指向 #1165 的 `recovered-work-captures`，其中 `original`、`local-key` 须保留实际源码、编译器命令、日志、LLBC 和生成体。两个 native 参数分别取原 #1165、#1167 的已封存输出。组合登记复用原生运行。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-parent
python3 "$component/test_inputs.py"
flock "$proof_lock" python3 "$component/check_parent.py" \
  --payload "$recovered_payload" --captures "$recovered_work_captures" \
  --native "$recovered_work_native" --control-native "$recovered_control_native" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --tools "$aeneas_root" \
  --output "$run/work-parent"
```

入口复读 #1168 的 288 文件回执、#1165 两端原始 Charon 命令和编译输入、固定 Aeneas 的重译，以及两份原生回执。两个工程仅安装各自的实际父声明，检查完整导入闭包、内核、注册服务与审计。主控按顺序应用 #1170 的 `capture-registration.patch` 和本目录的 `registration.patch`。局部构建及定向服务结果、上游依赖全量回执和 ning 的正式验收各自登记。
