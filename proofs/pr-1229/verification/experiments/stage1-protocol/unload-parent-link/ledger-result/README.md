# 首次 Unload 的账本结果与父调用首错

本包从已解码并已选中来源的 Unload 开始。它将 #772 的 `original_result` 读数交给同一个
`base_snapshot` 和 `snapshot.current`，沿用 #1158 的真实事务、World、认证上下文、来源意图和本地绑定。

| Rust 位置 | 定理和适用条件 |
| --- | --- |
| 找到详细操作行 | `row_results_roundtrip` 和 `returned_ledger` 保留 Running 的 generation、Paused 的完整 RestoreSource、Failed 的 reason、Destroyed，以及整个 Option。父调用看到 `Running g` 当且仅当原行含有 `Running g`。 |
| 操作行缺失 | `fallback_at_port` 以同一 World 和绑定中的 tenant、sandbox、operation 查询。`missing_row_query_event` 证明 QueryOperation 返回事件携带的可选结果。Rust 在此处只按事件构造子取值，actor、key 和 status 的有效性由查询提供方建立。 |
| 回退查询拒绝 | `missing_row_query_rejection` 覆盖每个 Reject。ResultExpired、SandboxNotFound、OperationUnavailable 返回空值。其他拒绝及非 QueryOperation 事件产生 CorruptStore。 |
| 回退到达父调用 | 给定已完成的前缀、同一沙箱记录、owner、事务解引用、lifetime 和 uncertain actions 读数，`fallback_reaches_parent` 证明 CorruptStore 在 readiness、修订号、高水位和最终观察编码之前返回。成功时，在其余读数成功的条件下交回同一原生快照、绑定、可选历史结果和非负修订号。`completed_fallback_absent` 证明完成门命中且历史为空时对任意最终编码器返回 UnresolvedAction。 |
| Pending 首错 | 正确和真实 Rust `ignore-status` 错误版使用同一个 `PendingContract`。同一条完整生成记录在正确版上进入 continuation，在错误版上跳过。对于 `PendingInputs` 指定的空历史和返回 Conflict 的 continuation 端口，两版的父调用依次返回 Conflict 和 UnresolvedAction，均跳过最终观察编码。错误版可直接在值层反驳合同的完成门断言。 |

`query_witnesses` 使用核对 key 和查询参数的输入，在实际生成的 reader 上得到 Running(7)，排除 Running(8)，并覆盖三种缺失、Unauthorized 和其他事件。该见证刻画 reader 对给定查询响应的处理。实际 core 查询的授权、保留窗口及产生何种事件由 V1 提供。原 Rust 的详细行查找优先于回退查询；输入行的来源属于 World 提供方。

`PendingInputs` 的 Conflict 用于区分两次端口调用的先后。实际 Rust 的 `historical_identity` 在该 Create/Pending 记录上会提前结束，`continued_ready_records` 随之返回空值。此处的 Conflict 见证只覆盖端口替换时的控制流。仓库已有的 SQLite 回归从真实退役、重开和到期路径观察保留结果，使用独立的正确和错误版二进制均可复跑。完整 Rust `OperationResult::eq`、认证、数据库事务的物理效果、主机和网关仍由各自的证明或 ning 验收覆盖。

## 复现

使用同一份 base 和 parent 原捕获，以及各版本对应的 native-readiness 原捕获。检查器比对 #772 提交 `9ce0d22b` 的 Rust 完整函数与 ledger 生成体，复核 #1158 的 32 个 base 和 38 个 parent Rust 输入，分别重放固定 Aeneas，并比较重叠文件的内容。集合由独立工程的实际导入得到，正确版 233 个文件、602 条审计，错误版 232 个文件、583 条审计。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/ledger-result
python3 "$component/test_inputs.py"
for variant in correct ignore-status; do
  python3 "$component/check.py" --variant "$variant" \
    --base "$base_capture" --parent "$parent_capture" --native "$native_captures/$variant" \
    --output "$run/$variant" --packages "$lake_packages" --lean-mcp "$lean_mcp"
done
```

`--native-ir` 可指定迁移后的原 LLBC。`--prepare-only` 用于复核输入闭包。完整运行构建根、逐文件检查内核与同服务诊断，最后读回依赖审计。两版分别使用新输出目录与独立 build，正式检查遵守共享重锁。

主控按 #1156、#1157、#1158 及本包的顺序应用登记补丁。当前 `registration.patch` 给统一驱动增加两个完整物理检查 case，并把已有的 `retired_create_history_survives_reopen_only_for_the_original_request_until_expiry` 纳入正常与恢复版的原生验收。ning 负责组合候选的普通、原生与实机验收。
