# 恢复 Unload 时所选动作的所属操作与尝试号

本包复用 [Seal 回执证明](../continued-seal-owner/README.md)选中的来源行和同一个已解码 World。在该见证中，历史 Pause 的操作号为 2，Seal 的当前尝试号为 3。

## 已核对的调用

[字段证明](ActionOwnerFields.lean.in)在 SourceOrigin 的原类型上使用当前二十根 CaptureCaller 中的三个完整生成声明。组装器按映射中的定义号和源码跨度核对 LLBC，并检查提供方导入的完整函数模块。操作键比较复用 `SourceOrigin.WitnessSupport.native_key_eq`，逻辑效果查询复用已有的有序表定理和 `seal_read`。

- `compares_operation` 对任意效果来源和任意操作键刻画派生比较器的完整布尔结果。Operation 来源需要沙箱和操作号均相等。Maintenance 来源返回 false。
- `seal_sandbox` 说明任意 Seal 动作经实际 `EffectId::command` 和 `Command::sandbox` 读回其命令和沙箱。
- `selected_owner_attempt` 对任意候选键和尝试号成立。在这份同 World 的见证中，查到的行同时通过真实所属操作比较并具有候选尝试号，当且仅当候选键等于恢复出来的 Pause 键，候选尝试号等于选中 Seal 的尝试号。

完整 `full::matches_action` 对所有输入的返回值、其闭包与这些调用的接线、整行 `validate_record` 的首错仍待正常与错误两份父体抽取。当前子调用证明从已解码值开始。

## 同一 SQLite 样例的真实错误版本

原准备器建立已接受 Unload 的 SQLite 输入。三个实际构建在同一路径重开同一份映像，读同一行与 World。测试先验证原动作匹配，再保留身份和整个逻辑命令，仅把动作尝试号加一。原程序与还原程序拒绝这次匹配。移除当前尝试号比较的错误 Rust 会接受，从而在同一个拒绝断言上退出 101。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-action-match
python3 "$component/test_inputs.py"
python3 "$component/native.py" --archive-source "$fresh_archived_source" --output "$run/native"
```

## 形式入口

在证明机共享锁内运行。字段入口需要 #1176 的完整 `comparison`，以及实际消费该生成体的 Seal 证明完整回执。正式入口会重建并逐文件核对 308 个仓内输入。

```sh
python3 "$component/check_owner_fields.py" \
  --seals "$recovered_seal_owner" --caller "$recovered_receipt_guard/comparison" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/action-owner"
python3 "$component/capture_action.py" --variant original --tools "$aeneas_root" --output "$run/action-original"
python3 "$component/capture_action.py" --variant ignore-current-attempt --tools "$aeneas_root" --output "$run/action-wrong"
```

正式原生与整套回执交 ning。V4 补偿转换、认证上下文、持久收件和实际宿主事实沿各自入口验收。
