# 已校验收件箱中的 Unload 执行来源

从已解码的 `Inbox` 和完整的 `AcceptedLifecycleIntent` 开始。若原 `Inbox.validate_using` 接受，`Inbox.find` 对一个 Unload 返回位置 `(s,e)`，则这两个索引读到同一会话里的原条目，条目的完整 intent 等于查询值。原 `Inbox.state s e` 返回该会话和条目算出的工作状态。该会话的整个条目列表中有最后一个 Create 或 Resume，选择器规格返回它的完整 Entry。[收件校验](../inbox-validation/README.md) · [执行来源选择](../inbox-origin-selection/README.md)

这个结论对任意满足前提的收件箱成立。它使用原始校验对每个会话执行的 lineage 检查，由全文查找取出的同一会话也通过该检查。正例中 Create 后接 Unload，选择结果保留完整 Create。反例中单独一条 Unload 的封套合法，但 lineage 返回 `CorruptStore`，选择结果为空。

| 定理 | 结论或见证 |
| --- | --- |
| `validated_unload_has_last_origin` | 任意 lineage 合法且含 Unload 的会话都有最后一个 Create 或 Resume |
| `selector_returns_last_origin` | 满足已有 `FullOriginContract` 的选择函数返回相同的完整 Entry |
| `create_unload_selects_create` | 原 Create、Unload 正例 |
| `unload_alone_needs_lineage` | 单条 Unload 的封套通过、历史拒绝 |
| `validated_lookup_has_origin` | 将原收件校验、全文查找、状态读取和来源选择连接到同一收件值和索引 |

沿用 V0 字符串字节检查的 `FullGraphicContract` 和配置的 `Representable` 前提。退役、终局、续约与 Unload 使用原生成函数的编码参数。接纳前关闭、当前且非终态、复制所选 intent、同一事务中的两次身份检查及提交成功，需在 `ControllerJournal::lifecycle_unload_before_admission_origin` 的调用处另证。从观察请求到实际 VM 状态由执行侧提供。认证上下文的外部来源由 V7 提供。[依赖合同](../../../../docs/formal/dependencies.md) · [原查询](../../../../controller-service/src/controller/lifecycle_inbox/unload_resolution.rs)

## 复现

在仓库根运行。各输出目录须是新目录。第一条从仓库内的既有事务视图和四页证明来源重建本地导入闭包，输出逐文件摘要。

```sh
pkg=verification/experiments/stage1-protocol/before-admission-origin
bash scripts/python-entry.sh "$pkg/formal.py" --prepare-only --output "$PREPARED"
```

在证明机已有的正式运行环境中设置 `SANDPROOF_ACCEPTANCE_ROLE=formal`、`SANDPROOF_FORMAL_PACKAGES` 和 `SANDPROOF_PROOF_TOOL_ROOT`。下一条在已有共享锁下使用独立的 Lake 构建目录，逐文件执行内核、规定服务及依赖审计。成功后生成 `checked.json`，失败的原始日志留在输出目录。

```sh
bash scripts/python-entry.sh "$pkg/formal.py" --lock "$PROOF_LOCK" --output "$EVIDENCE"
```

公共登记候选把这两页接入原 `v3-transaction-source` 的事务项目，在原抽取一致性核对后扩展其构建根和物理页检查，复用同一批次及原生凭据。主控组合时需连同输入清单、总审计和覆盖记录一起验收。覆盖记录候选范围为“已解码收件校验成功且全文匹配 Unload 时，同一会话存在最后一个完整执行来源”。原查询的四个 SQLite 回归用例单独交 ning。[登记候选](registration-candidate.patch) · [原生测试 PR](https://github.com/VeriInfra-Lab/sandproof/pull/1134)
