# Unload 恢复计划与来源工作请求

本组件基于 #1164 的 `6ddf88b91261038e9a61687a3105833e5c18592f`。同一事务区分调用方绑定的本地操作号和已失败 Pause 的操作号。恢复得到的 identity 取后者。

## 已连接的 Lean 根

`RecoveredRecordPlan` 复用 #1161 的 `Historical.success_iff` 和 #1164 的真实记录读取器。两个提供者的 31 个公共源文件逐字一致。

- `first_key` 说明在任意已加载向量中，首条匹配记录的实际 Rust 取键结果是恢复身份的完整键。
- `retained_plan` 在同一个 World 上给出这个键对应的 operation plan、capture 和 saved continuation。计划 epoch、generation 与保存的 VM 分别等于恢复 identity 的对应字段。
- `mismatch_after_recovery` 把原历史恢复函数安装到调用方，利用同一次恢复将首条记录的本地绑定不符接到真实读取器的 `CorruptStore`。历史身份的来源和读取器不再分别假设两次成功。

`check_plan.py` 要求 #1164 正常变体的输出目录，逐项核对 239 文件的父输入和 34 文件的历史提供者，再在独立工程中检查新根。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-question
python3 "$component/test_inputs.py"
flock "$proof_lock" python3 "$component/check_plan.py" --binding-original "$binding_original" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/plan"
```

## 工作请求的观测与抽取

原生探针通过公开 journal 接受 Unload，关闭数据库后保存一份原始输入。三次重新编译的程序在原登记路径、同一数据库文件上重新打开逐字相同的起始内容。正常读取校验返回的 identity、Full、source、End 回执、网络策略和文件策略。错误版仅在 `full::continuation::work` 的返回构造处将 Pause 键的 operation 换成本地 operation。验收要求错误版实际返回一份问题，五个 identity 数值中只有 operation 不同，两次正确程序均通过完整字段断言。

```sh
python3 "$component/native.py" --archive-source "$clean_archived_source" --output "$run/native"
for variant in original local-key
do
  flock "$proof_lock" python3 "$component/capture_work.py" --variant "$variant" \
    --tools "$aeneas_root" --output "$run/$variant"
done
flock "$proof_lock" python3 "$component/replay_pair.py" --original "$run/original" \
  --local-key "$run/local-key" --native "$run/native" --tools "$aeneas_root" --output "$run/replay"
```

`capture_work.py` 单独抽取实际 Rust `work`，验证 Charon 与 Aeneas 对同一完整函数的映射。`RecoveredRecordPlan` 的定理止于真实选中记录与恢复计划，以及绑定不符的读取错误。工作构造调用与 #1018 六字段合同的连接、相同性质的错误版 Lean 反例和 ning 签收仍待验。
