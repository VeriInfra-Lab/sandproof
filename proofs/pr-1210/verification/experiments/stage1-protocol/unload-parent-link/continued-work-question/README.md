# Unload 恢复计划与来源工作请求

本组件接在 #1164 的 `6ddf88b91261038e9a61687a3105833e5c18592f` 上。调用方绑定的本地操作号和已失败 Pause 的操作号可以不同。构造新问题时，identity 取恢复出的 Pause 键。

## 已证明的接口

- `RecoveredRecord.first_key` 对任意已加载向量给出首条匹配记录的实际 Rust 取键结果。`retained_plan` 在同一个 World 上取该键的 operation plan、capture 与 saved continuation，并将 epoch、generation 和 VM 接回同一恢复结果。`mismatch_after_recovery` 将首条记录的本地绑定不符接到读取器的 `CorruptStore`。
- `RecoveredQuestion.Contract` 使用上述恢复、实际取键和计划查找结果。它要求构造的请求携带完整 identity、该记录的 Full、该行的六字段来源要求、保存的完整结束回执、指定沙箱行的网络和文件策略。表示关系逐字段涵盖资源类型、进程身份、回执的三个分支及两份 32 字节绑定，以及所有网络策略变体。字节相等仅描述值。
- `constructor` 对 #1018 正常 Rust 构造证明这条性质。正常见证和 `swapped_refutes` 共用一个 World、一次真实历史恢复、同一首条记录和两份相异的回执绑定。前者构造完整问题，后者在实际交换绑定的 Rust 构造上得到矛盾。行和来源集合中未被读取的内容保留为参数。
- 沙箱行是这批构造定理的显式输入。用真实 `work` 的控制流证明所有先行验证、缺失或失败时的返回以及该政策行确实来自同一次查询，属于下一段连接。SQLite、事务、授权上下文和部署验收分别由其提供者负责。

## 固定输入与复核

`check_plan.py` 核对 #1164 正常输入的 239 文件闭包，以及 #1161 同一恢复计划的 34 文件闭包。`check_constructor.py` 使用 #1018 的原验证器（提交 `2bb7a92f5dc61704d906dc81c3425219901fa4ee`）读回实际 Charon/Aeneas 命令、源归档、原始 LLBC、生成体和工具版本。两种构造均核对当前检出的 50 个仓内 Rust 输入，以及对应原始项目的物理闭包（正常 211 文件，错误 212 文件）。共用的 190 个文件只应用已有的类型属性隔离和判别函数导入，再要求内容逐字一致。

在 ning 的源码归档执行原生探针。它从公开 journal 接受 Unload，关闭并保存原始 SQLite 输入。四次独立编译均在同一登记路径重开相同数据库内容。正常版和恢复源码后的版本均校验全部六个返回字段。本地操作号替换版必须返回一个问题，且 identity 仅 operation 不同。交换绑定版必须返回两份相异、恰好交换的 32 字节值，携带完全相同的结束状态。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-question
python3 "$component/test_inputs.py"
python3 "$component/native.py" --archive-source "$clean_archived_source" \
  --include-accessor --output "$run/native"
```

在证明机上使用原 #1164 完成输出和原 #1018 证据。三个输入变量分别指向正常实际抽取、交换绑定实际抽取，以及包含 `original-project`、`swap-receipt-bindings-project` 的原已检查工程目录。旧验证器按原始命令中的绝对路径核对抽取。以下命令在已持有的共享证明锁内执行，各输出目录须独立。

```sh
python3 "$component/check_plan.py" --binding-original "$binding_original" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/plan"
for variant in original swap-receipt-bindings
do
  args=()
  if [[ "$variant" == swap-receipt-bindings ]]; then
    args=(--accessor-wrong "$SANDPROOF_SOURCE_END_ACCESSOR_SWAPPED")
  fi
  python3 "$component/check_constructor.py" --variant "$variant" \
    --binding-original "$binding_original" --accessor-original "$SANDPROOF_SOURCE_END_ACCESSOR_ORIGINAL" \
    --accessor-project "$SANDPROOF_SOURCE_END_ACCESSOR_PROJECTS/$variant-project" \
    --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/$variant" "${args[@]}"
done
for variant in original local-key
do
  python3 "$component/capture_work.py" --variant "$variant" --tools "$aeneas_root" --output "$run/work-$variant"
done
python3 "$component/replay_pair.py" --original "$run/work-original" --local-key "$run/work-local-key" \
  --native "$run/native" --tools "$aeneas_root" --output "$run/work-replay"
```

`registration.patch` 是交主控的登记候选，依赖 #1164 的登记候选。它把原生九条命令、两个完整调用方抽取及其重放、三个 Lean 根的全部逐文件检查接入原协议组件。登记器读回 ning 原始编译与测试日志，核对编译命令、同一可执行文件、实际退出码、源码以及精确断言。局部检查和 ning 的整套回执分别记录。
