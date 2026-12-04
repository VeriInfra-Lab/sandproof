# 检查点材料退役寿命

Refs #1185。此单元按 #1201 `752de856637fdd87f5398402bf65dceed37a0306` 的实际候选检查。公共 Delete 和到期只截止新读取。中心依原 Save 同一包络保存许可。宿主在原 `WorldTransaction` 持久写入 cutoff，禁止新的读者及父边；已有读者和写入中的子计划仍可按原身份完成。持久读者未关闭或物理子边未结清时，`retire_checkpoint_materials` 返回 `None`。源目录的原封印、文件身份、同步删除、SQLite `removed=1` 和最后目录同步完成后，原宿主才返回确切回执。

[定理页](../../../SandboxModel/BranchCheckpoint/RetirementLifetime.lean)沿用 `CenterPublication` 的确认条件。它增加了 cutoff 后的逐步不变量，包括已预留子写者在同一父引用下成为已发布子项。已关闭引用可以排空并继续退役。中心对原 permit、认证宿主、实际接管字节、重放摘要及已确认 CAS 的检查各自保留。Redis 回复未知建模为可已写入或未写入，两种都不能返回已退额。这里的进展见证以排空、真实宿主回执和提交成功为条件。

## 定向验收

在宁上用原锁和固定环境。精准候选授权后由已登记的 `ning-pr-checks` 或同一手动锁下的局部入口执行。以下四项原用例仍检查真实 Rust。

- `sandproof-controller-service/lib controller::checkpoint_material::tests::retired_ancestor_remains_pinned_until_last_physical_successor_retires`，实际父链 A→B→C，B 先处于已预留未发布，排空后逆序删除。
- `sandproof-controller-service/lib controller::checkpoint_material::tests::dependency_cutoff_waits_for_writers_readers_and_shared_versions`，原 Deleted 许可、写者和合法读取、SQLite 重开、最后引用解除及原共享依赖截止。
- `sandproof-center-service/test:business_authority checkpoint::retirement_preserves_physical_chain_and_releases_only_confirmed_storage`，真实 Redis，错误字节和材料回执、原确认 CAS 回复丢失、未知期拒绝及恢复后的同键结清。
- `sandproof-center-service/test:business_authority checkpoint::original_host_retirement_receipt_survives_reply_loss_and_settles_center_upper_bound`，真实 Redis/SQLite/材料目录，原合法 reader 关闭门、宿主回执丢失、仍占中心额度及重开后确认。

在同一干净候选运行 `bash scripts/python-entry.sh verification/experiments/checkpoint-retirement-lifetime/source_admission.py .`。脚本按原函数提取 DDL 和持有查询，并用真实 SQLite 核对 reader、已发布子、仅预留子三因素的八种组合。无关读者、已完成读者和已物理退役子边仍保留在测试数据库里。输出涉及的实际源码哈希和所执行 SQL。源码次序检查定位实际事务及外部调用，尚未抽取 `WorldTransaction`、Redis 或文件系统。

Lean 选择 `SandboxModel/BranchCheckpoint/RetirementLifetime.lean`。同一已登记 Lean 环境运行 `bash scripts/stage1-lean-build-dev.sh SandboxModel.BranchCheckpoint.RetirementLifetime`、`lake env lean -DwarningAsError=true SandboxModel/BranchCheckpoint/RetirementLifetime.lean` 及注册服务该页精确源码诊断。定理页使用现存 `#audit_controller_proof` 检查依赖。旧 `CenterPublication` 保持原字节；已通过的精确原件按原环境复用。

错误版在独立私有源码副本 `git apply verification/experiments/checkpoint-retirement-lifetime/delete-releases.patch`。它仅让真实宿主 Deleted 许可跨过持有查询的拒绝分支，Expire 仍维持原行为。使用同一个原 `dependency_cutoff_waits_for_writers_readers_and_shared_versions`，必须实际编译运行并在第一次对 A 执行 Deleted 许可仍应 Held 的断言失败。恢复原源码后原用例通过。保留 diff、测试程序摘要、退出码、断言及收尾。Lean 的 `delete_and_remove_is_a_counterexample` 证明同一错误后态不在合法轨迹中。

共享旧版本和基础材料另有宿主 `retire_checkpoint_material_version` 与 `claim_checkpoint_material_dependency_retirement`，前者查还在运行的捕获和原计划，后者只对已截止的引用版本建立墓碑。对于受管同宿主冷载体副本，#1220 的受保护运维入口连接中心 cutoff、宿主同一物理副本的执行和持久回执，见[部署操作](../../../docs/ARCHITECTURE.md)。该入口的实际 XFS 中断恢复、真实升级后恢复旧 B 和并发 A/B/C KVM 仍需逐项验收。共享模板原件和外部运行时保留原所有者责任。
