# Unload 恢复时的结束回执比较

基线为 #1165 的 `a2f7ae7deb0a236e58d4fa9cbca446523ff90c52`。真实 `full::continuation::work` 在 `validate_record` 成功、取得结束回执后，先比较计划保存的回执和行上读出的回执，再比较 VM，之后才查沙箱并构造请求。

## 值证明与提供者

- `RecoveredEndEquality` 对实际派生的 `CaptureWorkEndReceipt` 比较器证明 `eq` 和 `ne` 的返回值。它检查两份 32 字节绑定、三个结束分支和完整 seal，包括 `NeverReleased` 的可选 seal。数组使用 V3 的固定字节比较，Option 使用本次提取绑定的字典。摘要在此处是已经提供的值。
- `RecoveredReceiptGuard` 连接 #1165 的原计划回执表示、#1018 读出的完整回执以及比较器的生成类型。`round_trip` 保证转换保留所有字段。`Contract` 在 #1018 的 `Representable` 域内，对每个可成功读出的预期值给出实际比较的布尔结果。`on_first` 从同一 World 的历史恢复和首条匹配得到保存的 continuation，并在输入向量的同一位置读取解码记录。两个生成视图之间的前提是顺序对应，且保留实际取键所读的 sandbox 和 capture operation。
- 正常和错误 getter 用同一个有 seal 的 `NoRequest` 记录、同一份保存的回执以及同一比较性质。`original_preserves_end` 得到比较结果 false。`mistagged_comparison` 在 #1018 的真实错误 getter 得到 true，`wrong_refutes` 据此反驳同一份合同。两份绑定和 seal 相同，区分点是 `NoRequest` 与 `Returned` 的类别。
- #1018 提供解码后的读取、错误语义及其已登记的编码端口，#1165 提供已恢复计划与选中行的键。两个视图来自同一持久查询、完整 `work` 控制流和全部失败前缀仍需与实际调用方抽取连接。调用点的原生计数针对以下特定样例。

## 原生验收

原生探针沿用 #1165 的公开 journal 操作。正常程序先生成已接受 Unload 的 SQLite 输入。三个重新编译的程序在原登记路径重新打开相同内容，验证同一行与计划，通过行验证，并核对 VM、两份绑定和 seal。测试归档在唯一的 `work` 构造表达式外加线程局部计数器。它接收已构造的问题，计数后原值返回。构造器、查询和拒绝分支沿用原实现。

| 程序 | 直接调用 work | 经 continued_ready_records |
| --- | --- | --- |
| 正常与恢复源码 | 返回原问题，构造 1 次 | 返回原问题，构造 2 次 |
| 把 NoRequest 读为 Returned | CorruptStore，构造 0 次 | CorruptStore，构造 0 次 |

正常样例在匹配 outbox 动作时经 `action_record` 再调用一次 `work`。错误程序的共同成功断言需退出 101，并报告上述两组完整观测。编译失败、其它错误或带有构造的拒绝都不能提供这份反例。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-receipt
python3 "$component/test_guard.py"
python3 "$component/native.py" --archive-source "$fresh_archived_source" --output "$run/native"
```

## 形式验收

在证明机的原共享锁内运行以下命令。`question_original` 是 #1165 已完成的正常构造输出，`native` 使用 ning 的同批原始七份编译和测试记录。三个 accessor 输入分别指向 #1018 的正常实际抽取、误读结束类别的实际抽取，以及该错误版的旧已检查项目。旧验证器按原命令路径重建并核对证据。

```sh
python3 "$component/check_guard.py" \
  --question-original "$question_original" --native "$run/native" \
  --accessor-original "$SANDPROOF_SOURCE_END_ACCESSOR_ORIGINAL" \
  --accessor-wrong "$SANDPROOF_SOURCE_END_ACCESSOR_MISTAGGED" \
  --accessor-wrong-project "$SANDPROOF_SOURCE_END_ACCESSOR_PROJECTS/receipt-no-request-as-returned-project" \
  --tools "$aeneas_root" --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/formal"
```

入口核对 #1165 正常根的 270 个文件、#1018 错误 getter 的 217 个文件、原 Charon/Aeneas 和 Rust 变异，并对两棵新工程的物理闭包进行逐文件检查。比较器另用仓库原 `regenerate.sh caller` 的二十个根在本次源码归档上抽取，核对归档和 LLBC 中的 19 份本地 Rust、生成选项与全部四个 Aeneas 输出。V3 生成子进程隔离 V4 的可选捕获环境变量，沿原命令运行固定工具。下游从本次抽取读取完整 Types、Funs 和函数映射，外部声明的已审适配仍按原版内容校验。组合时只给 26 个会重名的枚举实例加限定名，仍用固定 Aeneas 生成原判别值。生成工程时核对原类型、隔离结果和反向恢复，保留业务函数体。当前映射有 222 条函数记录，涉及 192 个不同的 Rust 名称。原 V4 冻结为 218 条、190 个名称。新增的 Store 与撤销函数及修改后的补偿转换由 V4 独立复验。本包消费结束回执比较、沙箱查询和 Seal 查询。

`registration.patch` 是基于 #1165 登记候选的公共改动，交主控合并。它把两棵证明根、原生失败断言及七份日志接到原协议入口。

主控在 #1175 的候选之上应用 [V3 当前输入清单补丁](current-caller-registration.patch)。ning 可先单独复核生成，再运行上面的正式入口。

```sh
flock "$proof_lock" python3 "$component/caller_capture.py" --tools "$aeneas_root" --output "$run/current-caller"
```
