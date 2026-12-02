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
