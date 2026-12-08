# Ready 基础快照的收件首错与当前条目

从已解码的完整请求开始。原来源查询在第一次读取中全文命中一个接纳前关闭、仍是当前版本的 Unload。[来源选择证明](../../before-admission-origin/README.md) 给出同一会话中更早的 Create/Resume。观察器在自己的事务内再次载入收件库，按顺序执行 `authenticated`、`Inbox.find` 和操作分类。[生产读取](../../../../../controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs)

| 第二次实际读取 | 原 `base_snapshot` 的结论 |
| --- | --- |
| 载入成功，但收件库为空 | 返回 `UnsupportedStore`。任意替换后续上下文检查和全文查找，结果相同。 |
| 配置中心或完整节点与来源上下文不符 | 先返回 `Conflict`。任意替换后续查找，结果相同。 |
| 上下文通过，全文查找报错 | 返回该错误，并按提供方的逐构造子表示关系传递载荷。 |
| 上下文通过，全文查找成功但无条目 | 返回 `Conflict`。 |

`loaded_source_first_error` 把第一次查询选出的完整 intent 传给第二次读取的生成函数。后者使用原协议校验和全文查找，已登记的 Inbox 和 intent 往返提供两个生成视图的字段连接。独立上下文的类型在该定理中具体取原协议类型。两次读到的配置及会话历史均可不同。[调用和见证](ReadyOriginBinding.lean.in) · [原读取分支](ReadyReadGates.lean.in)

见证固定同一个 Create。原库上的两个调用均成功。只改配置节点代时，全文查找单独求值仍能命中，真实快照在上下文处返回冲突。清空全部会话后，上下文通过，真实快照在全文查找处返回冲突。两个拒绝结论都以原事务解引用成功、原载入返回对应收件值为条件。

V0 提供字符串、容器和标量操作合同，原收件读取提供解码及验证，SQLite 提供事务及载入结果，V7 提供认证上下文来源。越过快照的后续查询、外层应用锁、真实网关与物理 Ready 继续单列。

## 同一次会话值里的来源和当前条目

第二次载入与来源查询相同的已解码收件值时，`loaded_source_and_current` 把两个位置接到原 `base_snapshot` 的读取条件。全文查找仍命中较早的 Create 或 Resume。按会话当前版本从前向后查找，则命中原 Unload 的完整条目。原收件校验保证前面的版本均严格更小，允许版本编号有空洞。两处 intent 的 Clone 调用接到已证的 Rust 派生实现。[当前条目与实参证明](ReadyCurrentEntry.lean.in)

会话没有本地映射，且 readiness 与计数器读取成功时，原快照把完整来源写入 `view.request`，把完整当前条目意图写入 `view.current_request`，并保留本次读取的 readiness 和计数器。`view.native` 与 `native_revision` 均为 None。对照使用两个候选的第二次收件值。两边都能全文找到同一个 Create，会话当前版本都是 2，原版本查找分别返回 Unload 和 Renew。两次读取的值是否相同仍由事务提供方确定。[原快照字段与读取顺序](../../../../../controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs)

## 有本地映射和原生记录时的返回值

`loaded_snapshot_returns` 从第一次解码校验通过、全文命中且仍为当前的接纳前 Unload 开始。第二次载入同一份收件值且原 `base_snapshot` 成功返回时，所有分支都把较早的完整 Create/Resume 写入 `request`，把当前 Unload 写入 `current_request`。返回的本地映射来自对应会话。readiness 回调收到同一来源、当前条目、会话与实际原生快照，计数器来自同一事务解引用得到的连接。[成功返回与逐项读取](ReadyReturnedSnapshot.lean.in)

| 本地映射与 World 查找 | 成功候选对应的读取 |
| --- | --- |
| 无本地映射 | 历史结果、原生快照和原生修订号均为空。 |
| 有本地映射，World 无对应行 | 以该映射查询历史结果。原生快照和修订号为空。 |
| 有本地映射，World 有对应行 | 原生快照使用同一事务、命名空间、World、映射和找到的行。原修订查询使用该 sandbox 标识转换得到的键及同一连接，返回非负有符号行值，其无符号转换恰为候选修订号。 |

两个见证都带有本地映射，全文命中同一个 Create，当前版本均为 2。给定相同的 World 缺行、历史结果、readiness 和计数器响应，两次真实生成的快照函数都返回成功，完整当前意图分别为 Unload 和 Renew。见证中的外部读取是显式给定的。SQLite 的物理行、事务间读到相同值以及宿主 Ready 的事实由各提供方验收。

## 核对精确输入

在 msra 的干净候选上，使用现有固定工具、依赖目录和共享证明锁。输入是同一候选上原 `unload-parent-link/capture.py` 的 `base-revision` 和 `parent` 完整产物。入口先核对两份归档、LLBC、生成体、命令和日志，再物化原修订版快照与来源提供方，逐页检查完整导入闭包。共享类型采用来源证明的原视图，并用已有的可逆属性隔离清单核对父视图的两处类型模块。[修订版捕获准入](../check_revision_pair.py) · [物化入口](prepare_ready.py)

```sh
pkg=verification/experiments/stage1-protocol/unload-parent-link/ready-origin
bash scripts/python-entry.sh -B "$pkg/check_ready.py" \
  --base "$BASE_REVISION_CAPTURE" --parent "$PARENT_CAPTURE" \
  --lock "$EXISTING_PROOF_LOCK" --output "$NEW_EVIDENCE_DIRECTORY"
```

主控先应用来源选择的登记候选，再应用本目录的登记候选。新增 `ready-origin` 进入原 `stage1-unload-parent-transaction` 的同一次捕获和原生准入，复用该次已经核对的父项目。原生回归与整批验收由 ning 在最终组合提交提供。[前置登记候选](../../before-admission-origin/registration-candidate.patch) · [本批登记候选](registration-candidate.patch)

## Ready 候选的探测材料与操作首错

`successful_base_probe_inputs` 量化任意输入、当前事务和世界，以及该生成视图的任意外部操作返回值。只要原 `base_snapshot` 返回候选，输入操作就必须是 Create 或 Resume。候选的 actions 与 receipts 都是空向量，continuation、source、credential、options 和 ready_fact 都是 None。结论包括已读到 native_revision 的分支。此前 `successful_snapshot` 对全文、当前项和 SQL 行的对应仍使用原来的读取和克隆前提。

`unsupported_after_hit` 接在已有的空库、认证错误、查找错误和未命中引理后。对 Unload、Renew、Destroy，只要认证与全文查找成功，不论返回哪两个索引，原函数都会在读取会话行前返回 UnsupportedInput。这两条定理都在上面的原 `check_ready.py` 导入闭包和审计清单内。

在干净的本提交上，可用以下入口运行四项受控应用与 SQLite 用例。每次传入新的输出目录。运行器从 Git 归档安装仅测试用挂接，并逐名检查编译后的实际断言。一次事务内的正常 Create 在基础快照阶段已读到行修订号，填充后保留该号，同时得到五个动作和五份回执。公开候选入口重读得到相同的完整值。其余断言覆盖单独缺少修订号或凭据，以及查询同一 Unload 在入库前后的首错。

```sh
pkg=verification/experiments/stage1-protocol/unload-parent-link/ready-origin
bash scripts/python-entry.sh -B "$pkg/check_probe.py" "$NEW_NATIVE_DIRECTORY"
```

最后一个可选参数可取 `ignore-revision`、`ignore-credential`、`preseed-receipt`、`early-operation` 或 `allow-unload`，分别在归档副本中改变一个实际 Rust 条件或构造。每版仍运行同样的四项用例，要求准确到达对应断言。正式原生、真实 VM 与网关证据由 ning 验收。`fill_candidate` 任意输入的完整对应及当前 `can_probe` 的独立抽取与形式反例另行核对。

主控组合 #1146 的原生用例时，依次采用原来的两份登记候选、#1146 的 `ready-handoff/source-inputs.patch`，再应用[本次输入清单候选](probe-source-inputs.patch)。最后一份只更新两处对新登记器的内容绑定。该组合的 Ready 根包含 199 个 Lean 文件和 742 个声明审计，公共登记器枚举 687 个模板、2996 个声明。与 #1148 同批集成时须按两包实际声明重算总数及两处内容绑定。
