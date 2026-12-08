# 已校验收件箱中的 Unload 执行来源

从已解码的 `Inbox` 和完整的 `AcceptedLifecycleIntent` 开始。若原 `Inbox.validate_using` 接受，`Inbox.find` 对一个 Unload 返回位置 `(s,e)`，则这两个索引读到同一会话里的原条目，条目的完整 intent 等于查询值。原 `Inbox.state s e` 返回该会话和条目算出的工作状态。该会话的整个条目列表中有最后一个 Create 或 Resume，选择器规格返回它的完整 Entry。[收件校验](../inbox-validation/README.md) · [执行来源选择](../inbox-origin-selection/README.md)

这个结论对任意满足前提的收件箱成立。它使用原始校验对每个会话执行的 lineage 检查，由全文查找取出的同一会话也通过该检查。正例中 Create 后接 Unload，选择结果保留完整 Create。反例中单独一条 Unload 的封套合法，但 lineage 返回 `CorruptStore`，选择结果为空。

| 定理 | 结论或见证 |
| --- | --- |
| `validated_unload_has_last_origin` | 任意 lineage 合法且含 Unload 的会话都有最后一个 Create 或 Resume |
| `selector_returns_last_origin` | 满足已有 `FullOriginContract` 的选择函数返回相同的完整 Entry |
| `create_unload_selects_create` | 原 Create、Unload 正例 |
| `current_entry_is_last` | 原校验接受时，当前版本的条目是会话末项，之前所有条目的接受版本都严格更小 |
| `loaded_current_origin_precedes` | 全文命中接纳前关闭的 Unload 且原状态仍为当前时，选择器取该条目之前最后一个 Create 或 Resume，复制所得完整 intent 的接受版本严格早于该 Unload |
| `current_and_historical_versions` | 同一个 Unload 作为当前请求时选到版本 1 的 Create，成为历史请求后仍能全文命中，此时选择器取到版本 3 的 Resume |
| `checked_entry_kind`、`stored_envelope_and_key` | 原收件校验对每条成员记录执行原条目校验。完整封套对库中配置的中心与节点有效，完整操作键在全部会话中恰好出现一次 |
| `find_unique_entry` | 在给定会话和条目位置，唯一完整键排除了较早的冲突；原全文查找返回原会话下标和实际条目偏移 |
| `loaded_observation_origin` | 对通过原上下文检查的当前 Unload，选择器返回的完整来源在同一次读出的会话中能再次全文命中，且条目下标更小。在任意另读出的收件值上，同一来源和上下文的 `authenticated` 结果恰等于该库的中心、完整节点匹配结果 |
| `observation_origin_witnesses` | 同一 Create 在原值上通过上下文检查与查找；清空会话后通过上下文检查但查找为空；只改库的节点代则上下文拒绝，而单独执行全文查找仍命中 |
| `unload_alone_needs_lineage` | 单条 Unload 的封套通过、历史拒绝 |
| `validated_lookup_has_origin` | 将原收件校验、全文查找、状态读取和来源选择连接到同一收件值和索引 |
| `loaded_lookup_selects_execution` | 原 `load_using` 读出收件箱且全文命中 Unload 时，原 `current_execution_origin` 返回该会话最后一个 Create 或 Resume，派生的 `Clone` 返回其完整 intent |
| `concrete_create_witness`、`concrete_unload_alone` | 真实选择函数分别返回原 Create 和空值。孤立 Unload 的封套合法，执行历史校验拒绝 |
| `checked_session`、`full_lookup_reads` | 分别取回该会话在解码上下文下的成功校验，以及全文命中位置的完整条目 |
| `checked_entry_resolution` | 已校验收件箱内的每一条实际存储条目都通过了原 Unload resolution 校验 |
| `before_admission_fields` | 有接纳前记录且条目校验成功时，操作为 Unload，编码成功且至多 4096 字节，本地操作为空，保存的快照和可选结果满足原字段检查 |
| `loaded_before_admission_origin` | 对任意全文命中的请求，从同一位置的 `BeforeAdmission` 记录推出请求为 Unload，并确定原来源选择及其完整 intent 的复制结果 |
| `before_admission_witnesses` | 原接纳前 Unload 尚无结果时通过。相同记录改配 Create 或已附着的本地操作时拒绝，保存 Paused 的原反例也拒绝 |
| `stale_unload_can_select_later_resume` | 在执行历史合法的非终态会话里，原查找仍命中旧 Unload；原状态给出 `current = false`，选择函数已返回随后尚未绑定本地操作的完整 Resume |

读回定理从原生成函数 `load_using` 的成功结果推出解码和收件校验成功。在同一份收件箱上连接全文查找、状态、真实选择和复制。V0 提供 `FullGraphicContract`。读取及编解码使用 `InboxLoadEffects` 的逐操作结果，`DecodedStringsRepresentable` 只约束成功解码所得配置。退役、终局、续约与 Unload 使用原生成函数的编码参数。原查询如何使用接纳前关闭、当前且非终态三个条件，如何在同一事务的两次身份检查之间计算候选值并仅在提交成功后返回，仍需在调用处证明。V7 提供认证上下文来源，执行侧提供实际 Ready 观察。[依赖合同](../../../../docs/formal/dependencies.md) · [原查询](../../../../controller-service/src/controller/lifecycle_inbox/unload_resolution.rs)

保存的快照需为 Running、非终态、已登记 VM、无不确定动作且有 lifetime。可选历史结果若存在则通过原时间字段检查。这些都是解码值上的事实；实际 VM 状态和当前 Ready 仍由执行侧观察。

给观察器的输入定理从原 `load_using` 的成功结果和原查询的上下文检查出发。来源的索引、唯一完整键和再次全文命中都属于这次读取。`base_snapshot` 在自己的事务内另读收件值并先执行 `authenticated`，随后才全文查找。定理对该次读取的任意收件值给出上下文检查结果。第二次查找是否命中取决于第二次读取的条目，事务接线、调用方首错、独立认证及实际探测分别验收。[观察器读取](../../../../controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs) · [原父调用及 revision 读取](../unload-parent-link/README.md)

选择函数复用首次 Unload 已登记的抽取。物化时核对生成文件标出的三份完整 Rust 源码、五个值类型的构造子及所有字段；还原既有视图的导入和命名空间后，整个函数文件与原抽取逐字节相同。原选择证明和算术支撑页直接进入同一工程。新增定理只引用这一份 Session、Entry 和 intent 类型。[原抽取及视图](../unload-base-provenance/README.md) · [原选择合同](../inbox-origin-selection/README.md)

## 当前 Unload 与终态会话

原收件校验要求终态会话在最大接受版本处含有 Destroy。条目版本严格递增，因此处于当前版本的条目就是该 Destroy。`loaded_terminal_current_is_destroy` 从原 `load_using` 成功、完整 intent 命中、同一位置的 `Inbox.state` 返回值出发，对任意同时为 current 和 terminal 的结果给出这个操作种类。版本允许有空洞。[版本扫描与终态字段](CurrentUnloadOrigin.lean.in)

若同一条目保存了 BeforeAdmission，条目校验推出请求为 Unload。`loaded_before_admission_state_guard` 因此证明真实状态上的 `current && !terminal` 恰等于 `current`。查询仍须检查保存的 resolution、读取来源、复查事务身份和提交。`closed_unload_then_destroy` 给出两个具体收件值，其中同一个带标记的完整 Unload 都由原查找命中同一位置；当前标志从真变假，终态标志从假变真。[原状态和来源查询](../../../../controller-service/src/controller/lifecycle_inbox/unload_resolution.rs)

ning 可在本 PR 的独立干净工作树运行 SQLite 见证。先用真实收件入口保存 BeforeAdmission，再登记 Destroy、重开库，并核对同一索引和原条目所有字段。原查询先返回完整 Create，后返回 None。错误对照复用已登记的 `always-current` 单处 Rust 改动，在同一个历史 Unload 断言处检验。证明端的读取器、数据库实测和后续宿主观察各有各的范围。[见证](terminal-native.rs.in) · [测试挂接](terminal-native-candidate.patch) · [原错误版定义](../inbox-state/prepare.py)

```sh
pkg=verification/experiments/stage1-protocol/before-admission-origin
git apply --check "$pkg/terminal-native-candidate.patch"
git apply "$pkg/terminal-native-candidate.patch"
cargo test --locked --offline -p sandproof-controller-service --lib -- --exact \
  controller::lifecycle_inbox::source_work::tests::before_admission_unload_becomes_historical_when_destroy_is_current
```

## 复现

在仓库根运行。各输出目录须是新目录。第一条从仓库内的既有事务视图、原组件和本包证明页重建本地导入闭包，输出逐文件摘要。

```sh
pkg=verification/experiments/stage1-protocol/before-admission-origin
bash scripts/python-entry.sh "$pkg/formal.py" --prepare-only --output "$PREPARED"
```

在证明机已有的正式运行环境中设置 `SANDPROOF_ACCEPTANCE_ROLE=formal`、`SANDPROOF_FORMAL_PACKAGES` 和 `SANDPROOF_PROOF_TOOL_ROOT`。下一条在已有共享锁下使用独立的 Lake 构建目录，逐文件执行内核、规定服务及依赖审计。成功后生成 `checked.json`，失败的原始日志留在输出目录。

```sh
bash scripts/python-entry.sh "$pkg/formal.py" --lock "$PROOF_LOCK" --output "$EVIDENCE"
```

公共登记候选把读回及其导入的证明接入原 `v3-transaction-source` 事务项目，在原抽取一致性核对后扩展构建根和物理页检查，复用同一批次及原生凭据。主控组合时需连同输入清单、总审计和覆盖记录一起验收。覆盖记录候选范围为“参数化收件读取成功，全文命中已保存 BeforeAdmission 的位置时，请求必为 Unload。若同位置的 `Inbox.state` 返回 `current = true`，该 Unload 是会话末项，原选择器返回它之前最后一个 Create 或 Resume，复制保留完整 intent，其接受版本严格小于 Unload 的接受版本。通过原上下文检查时，来源在同一会话中再次全文命中且下标更早；另一次读取上的来源封套检查恰取决于配置的中心和完整节点”。来源查询和 SQLite 事务故障的原生复验由 ning 执行。[登记候选](registration-candidate.patch) · [查询测试](https://github.com/VeriInfra-Lab/sandproof/pull/1134) · [事务故障测试](https://github.com/VeriInfra-Lab/sandproof/pull/1139)
