# Ready 基础快照的 SQLite 回归

沿原 `base_snapshot` 入口在同一事务内运行两个用例。原有用例校验实际 REAL 修订列和损坏的分配器游标同时出现时的首错。成功用例只更新当前本地映射所指 sandbox 的整数修订列，保持传入的 World、意图、上下文及公开观察值相同。第二次读取的完整候选必须不同。恢复原修订值后，完整候选必须再次相等，两项用例均回滚事务。[首错用例](native-revision-tests.rs.in) · [成功用例](native-revision-success.rs.in)

ning 在选定候选的独立干净工作树中采用测试挂接补丁，再从工程根目录运行。补丁只让既有 readiness 单测模块包含此夹具。[测试挂接候选](native-revision-candidate.patch)

```sh
pkg=verification/experiments/stage1-protocol/unload-base-provenance
git apply --check "$pkg/native-revision-candidate.patch"
git apply "$pkg/native-revision-candidate.patch"
suite=controller::lifecycle_inbox::readiness::tests
cargo test --locked --offline -p sandproof-controller-service --lib -- --exact \
  "${suite}::proof_base_snapshot_revision_error_precedes_allocator_cursor" \
  "${suite}::proof_selected_row_revision_changes_the_returned_candidate" --test-threads=1
```

开发对照可在另一份隔离源上将成功转换出的修订值截到 1，保留原查询、类型检查及错误传播。两个版本使用上面相同的用例与断言，成功路径用例应在完整候选差异处拒绝该实现。两次正整数变化的用例提供有限物理证据，任意非负行值与同一事务的对应另见 [#1144](https://github.com/VeriInfra-Lab/sandproof/pull/1144)。
