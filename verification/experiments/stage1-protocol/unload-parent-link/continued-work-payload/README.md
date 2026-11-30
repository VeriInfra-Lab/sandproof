# 恢复 Unload 后的问题载荷

给 V3 的输入是已解码的 `World`、历史 Pause 的成功恢复结果，以及来源行有序集合中的首条匹配行。本包承接 #1167，复用 #1165 的计划和构造器、#1166 的完整回执比较、#1020 的 Full 读取器及原 CaptureCaller 的沙箱查询。

## 值定理

[主定理](RecoveredQuestionPayload.lean.in)对任意满足这些前提的输入和任意通过真实比较的已观察结束回执成立。它从恢复身份的同一 World 取计划，并从首条匹配行的同一个 capture 取键、读取及克隆完整 Full。键存在时，后段的 Full 读取必然成功，即使 capture 没有 worker。见 [Full 与键的关系](RetainedFullConnection.lean.in)。

按该键查沙箱会选中 World 表中首条同键记录。找得到时，真实构造器接收观察到的完整回执，结果精确包含身份（键、epoch、generation、saved VM）、Full、来源要求、完整结束回执、该沙箱的网络策略及文件策略。找不到时，组合中的第一个 `Option::ok_or` 返回 `CorruptStore`。[沙箱表的表示关系](RecoveredSandboxLookup.lean.in)保持行序，两种策略均从实际选中行读取。[同一合同的反例](RecoveredPayloadWrong.lean.in)复用 #1018 交换两个绑定的真实构造器与 #1165 的历史 Pause，在同一已恢复 World 保留沙箱，给出具体不相等的绑定。

这些定理从恢复、选行和回执比较的给定结果开始。表示参数、字符串比较、表查询、克隆和回执编码等沿用上述提供者的逐符号合同。摘要是解码后的值。已证明部分供调用方直接复用。外层 `work` 的真实调用顺序、VM 守卫接线、其余首错及所有提前返回的零构造结论仍要与调用者的抽取连接。SQLite 解码、持久收件、宿主及实机事实另行验收。

## ning 原生复跑

从本提交创建干净的源码归档并解包到 `fresh_archived_source`，将 `run` 指向独立的已有目录。以下脚本取自同一个归档。五次编译共用一个实际建库步骤，每次用对应的可执行文件在原路径重开相同的 SQLite 起始映像。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-work-payload
python3 "$fresh_archived_source/$component/test_payload.py"
python3 "$fresh_archived_source/$component/native.py" --archive-source "$fresh_archived_source" --output "$run/native"
```

| 实际 Rust 版本 | 同一个读取器的预期结果 |
| --- | --- |
| 正常及恢复版 | 通过。无 worker 的有效行构造一次。去掉 capture 返回 `Ok(None)`，缺沙箱返回 `CorruptStore`，两者构造次数均为零。 |
| Full getter 额外要求 worker | 退出 101。无 worker 的有效行返回 `CorruptStore`，构造零次。 |
| 只翻转文件策略摘要的最低位 | 退出 101。已构造一次，文件策略摘要与同一行的预期值相差该位。 |
| 构造器交换两个回执绑定 | 退出 101。两个不同绑定正好交换位置。 |

缺沙箱由重开后的 World 副本删除对应沙箱行得到，仍保留同一计划并通过记录校验。原生计数观察真实构造表达式。删除沙箱和去掉 capture 两个输入用于测试直接调用边界。外层系统能否产生这些状态另行跟踪。

## 证明机入口

在共享重锁内，用 #1165 正常和交换版的完整物理回执、#1166 的原比较器捕获和 #1020 的正常捕获及证明项目执行下列命令。`SANDPROOF_RECORD_PROJECTIONS_PROJECT` 应指向以 `SourceRecordProjectionsProof` 为根的 211 文件项目。检查器还会复读原生过程记录，重建并检查本项目全部 288 个实际 Lean 输入。

```sh
python3 "$component/check_payload.py" \
  --question-original "$run/recovered-work-constructor-original" \
  --question-wrong "$run/recovered-work-constructor-swap-receipt-bindings" \
  --comparison "$run/recovered-receipt/comparison" \
  --projections-capture "$SANDPROOF_RECORD_KEY_CAPTURE" \
  --projections-project "$SANDPROOF_RECORD_PROJECTIONS_PROJECT" \
  --native "$run/native" --output "$run/recovered-payload" \
  --packages "$packages" --lean-mcp "$lean_mcp"
```

主控在 #1167 的登记候选之上应用[公共登记候选](registration.patch)，统一运行协议入口。worker 错误 getter 及文件策略错误调用者已有原生反例，对其实际抽取的形式反例待接。
