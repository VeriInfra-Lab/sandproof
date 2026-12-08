# 恢复 Unload 的来源行与 native 快照使用同一沙箱

`selected_work_key` 连接两个真实 Rust 调用。对同一事务，第二次读取收件并按执行来源的完整 intent 找到会话，得到调用方绑定。若 `base_snapshot` 成功返回 native，且传给 `work` 的已捕获来源行通过 `ready_records` 使用的三字段绑定比较，则 `full::key(row)` 返回的沙箱号就是该绑定的沙箱号。两个调用在同一个 World 使用同一个 `sandbox_record`，读取同一条记录。该记录生成了返回的完整 native。键里的操作号取自捕获行；恢复 Pause 时它可以与绑定里的执行操作号不同。[连接定理](RefoundWorkKey.lean.in)

**输入从哪里来**

- `session_read_of_refind` 接收两次读取证明 `BaseSecondInbox.actual_second_base_load_supplies_local` 的第二次加载、查找、向量位置和绑定结果，并接上事务解引用。`refound_native_record` 从实际生成的 `base_snapshot` 成功路径反推这次读取。入口无需假定候选的返回绑定等于调用方绑定。[第二次读取](../../unload-base-provenance/proof-inputs/BaseSecondInbox.lean.in) · [读取反演](../revision-call/NativeSandboxOrigin.lean.in)
- #1164 检查首条匹配行的绑定，沙箱、所有者或操作号不同时，在调用 `work` 前拒绝。本包取同一 Rust 派生比较器的成功结果作为交界。`different_operation_rejects_binding` 证明只改操作号就无法通过比较。比较器视图逐声明取自 #766 原生成体，复用原 `local_eq` 及其依赖，并校验该包 43 项输入。[首行绑定](../continued-record-binding/README.md) · [比较器取材](comparison.py)
- `work` 的键投影复用 #1208 联合抽取的 `key_present`。两个视图共享 World、沙箱记录类型和查询函数。查询结果到真实存储的对应由 World 提供者负责。[键的原证明](../continued-row-validation/RowValidationSpec.lean.in)

在经过上述读取和绑定比较的分支，#1213 直接调用 `work` 时允许给定的“沙箱查询返回空”不可能发生。该结论保留两个入口前提：同一快照的会话重找结果，以及所选行的完整绑定比较成功。SQLite 持久恢复能否在其他路径留下计划且缺失沙箱，仍由恢复路径证明。

**候选复验**

ning 复用同一提交的 `continued-work-control/native.py`。重开 SQLite 后，原生用例真实重找执行来源，核对其与 Unload 同会话、不同条目。它从原 `work` 返回的请求取出键，验证捕获操作号与绑定操作号不同，并检查两个沙箱号索引到同一个 World 记录。[原生用例](../continued-work-control/prefix.rs.in)

形式检查复用同一提交的 revision 形式项目、base 捕获及 #1208 的正常行捕获。下面的 `revision_project` 是含当前 `source_commit` 和 `source_tree` 的注册项目，`row_capture` 是正常的 `recovered-row-capture-original`。各输入保留原始日志、归档、LLBC 和生成目录。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/refound-work-key
flock "$proof_lock" python3 "$component/check_key.py" \
  --base "$base_capture" --revision "$revision_project" --row "$row_capture" \
  --tools "$aeneas_root" --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$new_output"
```

主控在 #1214 登记后应用[公共登记增量](registration.patch)，沿 `verify-stage1-protocol.sh` 的父调用事务入口复用同批捕获，并校验新增根的物理文件和审计。[输入闭包](inputs.json)

**从请求结果反推策略来源**

`returned_policy` 从真实 `work(row, world) = Ok(Some(q))` 反演请求构造。实际键等于 `q.identity.key`，查到的记录直接给出文件策略，记录的网络策略传给的那次克隆返回了 `q.network_policy`。这条定理量化全部生成调用的返回值，包括可能失败的依赖。[返回值反演](RefoundRequestPolicy.lean.in)

`refound_request_policies` 将反演接到 `selected_work_key`。在上文同一事务、执行来源重找、绑定比较及捕获行的前提下，若返回 native 和请求，则生成 native 的记录、请求键查得的记录是同一条，两项策略都等于该记录的字段。网络策略克隆使用已有 restore-work 的真实派生实现与精确性定理，覆盖 DenyAll、全部静态端点和 IPv4 出入列表。取材时核对原包 Rust 输入、生成体、克隆字典、字符串正常值合同及 Vec 引理。[克隆提供者](policy_clone.py) · [原证明](../../restore-work/RestoreWorkCloning.lean.in)

原生对照将重开 SQLite 后的 World 交给核心 checkpoint 的 capture 和 restore，再调用真实 `work` 核对请求键及两项策略。另从可恢复的空 checkpoint 依次加入同一 Pause 的计划、该计划及账本，两次都要求 restore 返回 `InvalidReference`。这些具体输入交给 World 提供者复用。所有可接受 checkpoint 的计划、账本和沙箱之间的普遍关系，以及服务级事件重放后的可达状态，仍由该提供者证明。[原生入口](../continued-work-control/prefix.rs.in)

沿用上面的 `check_key.py` 命令检查两个根。主控在 #1215 的登记后应用[策略证明登记增量](policy-registration.patch)。普通验收、共享原生封口和整套登记结果由 ning 汇总。

**返回请求的身份及结束回执**

`returned_identity` 只取解码行、World 和真实 `work` 成功返回的请求。由此可取回捕获、按该行键查到的计划、计划中的交接和已保存的 continuation。请求身份中的键、epoch、generation 和 VM 分别等于实际行键、计划 epoch、计划 generation 和保存的 VM。行验证已返回成功，行的结束回执读取返回请求所带回执，且该值与保存回执全文相等。行上当前 VM 必为请求中的 VM。`current_vm_excludes_question` 因而能排除一个 VM 不符的请求返回，包括缺少当前 VM 的所有请求。[定理](ReturnedWorkIdentity.lean.in)

`returned_reads` 从生成控制流逐步反推每个读取和两个实际守卫。策略定理复用同一份反演。结束回执和 VM 的值等式来自同提交 CaptureCaller 的原生派生比较器。回执复用 #1166 的数组、seal、结束类别及整份回执等式定理，保留两份 32 字节绑定的全部字节。VM 比较核对完整编号。此处保留 World 查询、交接读取和结束回执读取的实际返回值；持久表来源、实际 VM 存在及哈希计算仍由各自提供者负责。[读取反演](RefoundRequestPolicy.lean.in) · [比较器输入](return_comparison.py) · [原回执证明](../continued-work-receipt/RecoveredEndEquality.lean.in)

同批已抽取 CaptureCaller 时，给上面的 `check_key.py` 增加 `--comparison "$recovered_receipt/comparison"`，入口核对源码归档、LLBC、生成体和输入。独立运行时省略该参数会调用原 CaptureCaller 抽取入口。SQLite 原生对照在核心 checkpoint 恢复后读取同一键的计划及保存的 continuation，核对真实请求的全部身份字段、完整回执和当前 VM。主控在 #1218 的策略增量之后应用[本次登记增量](identity-registration.patch)。

work 三类业务返回的双向定理及两个原变异的共同首错合同见[返回值与首错](../continued-work-outcomes/README.md)。
