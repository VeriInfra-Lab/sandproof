# 恢复 Unload 问题与 Seal 所属操作

`SealOwner.Contract` 把两个值放在同一个断言里。第一个值是实际 Unload 父调用返回的完整问题，第二个值是从同一 World 查询出来的逻辑效果。查询键取自这次选中行的捕获动作。断言要求效果的来源为问题所带沙箱和操作的 `EffectOrigin::Operation`，当前尝试号等于该动作的尝试号。

正常和错误父调用复用 [#1174 的两个实际视图](../continued-work-fields/README.md)，只替换实际 `work` 函数。见证中失败的 Pause 属于操作 2，本地创建锚点属于操作 3。两个版本都成功构造问题。正常版返回操作 2，对应 Seal 的当前尝试号 3。错误版返回操作 3，在同一所选行、World 和合同下无法把该问题交给 Seal 的所属操作。这个结论适用于已解码值和这里明确构造的存储内容。

## 生成视图和查找

原 CaptureCaller 视图的[命令比较](../../../../../SandboxModel/Lifecycle/PausePublication/Commands.lean)与[有序查询](../../../../../SandboxModel/Lifecycle/PausePublication/Queries.lean)已有证明。本包把原 `World::logical_effect` 的整条生成声明放到历史恢复所用的 SourceOrigin 类型中。检查器逐项核对固定 Rust、实际 LLBC 中声明的透明性和跨度、Aeneas 映射及完整函数体。两个视图的 Store 分属不同 Lean 类型。新证明在 SourceOrigin 自己的 Store、比较字典和 Seal 字段上复用 V0 的有限循环定理，无需假定两个 World 整体相等。

`SourceSealLookup.contents` 对任意有序逻辑效果表和任意 Seal 查询给出第一条完整匹配记录，包括重复键或缺失的情形。比较覆盖沙箱、epoch、generation、VM、工作区、快照及 manifest 摘要。具体见证在同一 World 中恢复 Pause 身份、选中第一条来源行，并从动作读回 Seal。把摘要 8 换成任一不同值时，该见证的实际查询返回空。摘要在这里是已解码的值。

行校验器成功是 `SealOwner.constructs` 的具名前提，正常和错误见证都向该端口提供成功结果。材料预留和尝试号均按这条见证设置。完整 `full::validate_record`、`matches_action` 的父调用和首错、实际编码字节数、SQLite 持久事实、认证和 VM 状态仍由相应提供方交付。

## 复查

在 #1174 的主控登记候选后应用本目录的 `registration.patch`。独立入口读取 #1174 两个工程的完整物理回执，以及 #1166 的完整 `comparison` 抽取。它在两个独立的 Lake 工程里运行内核、注册服务与依赖审计。同一实际错误 Rust 的编译、抽取及原生对照沿用 #1165 和 #1174 的原入口。原生对照使用实际持久行，本页使用显式构造的解码见证。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-seal-owner
python3 "$component/test_inputs.py"
flock "$proof_lock" python3 "$component/check_seal.py" \
  --fields "$recovered_question_fields" --caller "$recovered_receipt_guard/comparison" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/recovered-seal-owner"
```

检查器读取 [V3 二十根抽取的完整回执](../continued-work-receipt/README.md)。它核对映射中的实际定义编号、LLBC 源码跨度、生成声明以及两棵工程导入的完整函数模块。输入漂移、上游回执不完整或逐页诊断失败都会阻止正式入口通过。
