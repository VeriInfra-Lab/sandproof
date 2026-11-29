# 首次 Unload 从 World 记录到完成判定

给定已解码的 Unload 和已选中的会话，协调控制器从同一事务与 World 读取本地绑定、
sandbox 记录和操作账本。这里把 #772 的原生快照与 base 读取接入 #1157 使用的同一个
`snapshot.current` 调用字典。完成判定直接使用 #751 的生成方法和原规格。

| 定理 | 结论 |
| --- | --- |
| `owner_contract`、`different_record_owner_rejects` | 使用实际生成的 TenantId 等价比较。owner 不同，原生读取在事务解引用、lifetime 和 uncertain actions 之前返回CorruptStore。 |
| `record_read` | owner 匹配时，从同一记录投影 owner、phase、terminal、epoch、generation、VM 和完整当前操作，并带上这次读取返回的 lifetime 与动作序列。 |
| `base_and_readers_share_parent`、`returned_record` | 当前生成的 base 返回同一个本地绑定、原生投影、映射后的账本结果及非负修订号。更新 base 端口与安装 #1157 的完成、存活、来源、启动和选项读取可交换，整个父调用字典相等。 |
| `corrupt_record_skips_question` | 对同一个父前缀，owner 不同或匹配后 lifetime 读取失败，均在账本、修订及最终观察编码之前返回CorruptStore。 |
| `record_contract` | 对任意记录、lifetime、动作和本地绑定，父调用在投影上的完成判定与原 `CompletedOriginal` 等价。 |
| `completed_record_without_history` | 父前缀选择同一 World、本地绑定、来源意图及认证上下文后，若投影满足完成规格而历史结果为空，原父函数对任意最终 anchor 编码器均返回 UnresolvedAction。 |
| `witness_projections`、`record_examples`、`wrong_record_refutes_contract` | 三条完整记录在原生成类型内构造。正常版接受成功 Create 和 Resume，拒绝 Pending。真实 Rust 变异 `ignore-status` 接受同一 Pending，直接反驳同一 `RecordContract`。 |

`returned_record` 的输入包括实际 World 的两次查找结果、事务解引用、lifetime 与
uncertain actions 返回值，以及上游 `BaseInput.Reads` 和 `BaseInput.Revision`
列出的授权、收件箱查找、克隆、readiness、高水位与修订读取等前提。
父前缀使用 `Errors.Selected` 的查找、当前、非终态、主机和绑定条件。账本结果仍经具名提供方映射。原生到 base 的错误视图逐构造子保留本路径返回的 CorruptStore。完整记录见证位于值层，SQLite 中记录是否存在、
事务效果、Serde、实际授权、主机或 VM、网关与 ning 的整套验收须各取原回执。

## 复现

对两个版本使用同次原始 base 和 parent 捕获、对应的 native-readiness 捕获及固定依赖。
每次运行使用新的输出目录和独立 Lake build。完整入口、重锁与两机分工见仓库证明工作流。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/record-completion
python3 "$component/test_inputs.py"
for variant in correct ignore-status; do
  python3 "$component/check.py" --variant "$variant" \
    --base "$base_capture" --parent "$parent_capture" --native "$native_captures/$variant" \
    --output "$run/$variant" --packages "$lake_packages" --lean-mcp "$lean_mcp"
done
```

`--native-ir` 可指定已迁移的原 LLBC，`--aeneas` 可指定固定二进制。
`--prepare-only` 重放和物化原件。完整运行还对每版 226 个真实 Lean 输入执行根构建、
逐文件内核检查、同服务诊断及依赖审计，前后核对包状态和精确文件闭包。
正确版有 588 条审计，错误版有 568 条。输入回归分别更换原生投影的 generation
字段，以及同时改写共享输入和对应摘要，两种输入均应被拒。

检查器校验同一 Git 来源、Charon/Aeneas 命令与日志、base 和 parent 的原始 LLBC、
生成目录及两者的 ReadyCandidate 字段。它逐字节比较原归档、LLBC 中有内容的条目及
候选源码，本批原件分别覆盖 32 个 base 和 38 个 parent Rust 输入。#772 原生生产方
的 Funs、Types 锁定在提交 `9ce0d22b`，检查器重做表示参数与判别器属性的既有视图，
并逐字节比较完整 Rust `native_snapshot` 函数。消费方使用两次独立 Rust 捕获的真实
LLBC，分别重跑固定 Aeneas，再复核 #1157 的表示及原证明。两组闭包中同名文件必须字节相同。

主控依次应用 #1156、#1157 和本目录的 `registration.patch`，在组合候选复核共享清单。
新增 `record-completion-correct` 和 `record-completion-ignore-status` 复用同次
原生和抽取输入。ning 负责统一的原生、Stage1 和实机验收。
