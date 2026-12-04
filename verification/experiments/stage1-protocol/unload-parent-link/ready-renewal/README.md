# 当前 Renew 下原 Create 的 Ready 基础快照

这两项 SQLite 用例从已有的续期测试夹具运行原 `base_snapshot`。每次读取都要求返回的完整来源为原 Create、完整当前意图为后来登记的 Renew。分类器还要判断续期是否已经应用，以及保存的截止时间是否等于所选 sandbox 的原生 lifetime。此处检查的 `Pending(NoLocalMapping)` 是基础快照的中间结果。后续宿主观察和最终 Ready 分别验收。[原快照分类器](../../../../../controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs) · [原续期事务](../../../../../controller-service/src/controller/lifecycle_inbox/renewal.rs)

| 收件与原生行 | 原快照的结果 |
| --- | --- |
| 原 Create 已运行，当前 Renew 已登记但尚未应用。保留原生快照，在事务内移除对应 lifetime 行，使应用截止时间及原生截止时间均为空 | `NotCurrent` |
| 原 Create 已运行，当前 Renew 已成功应用，其截止时间与所选原生行相同 | `Pending(NoLocalMapping)` |
| 同一事务内只把所选 sandbox 的原生截止时间减 1 | `NotCurrent` |
| 把该行恢复到原值 | 整份基础观察值再次等于最初结果 |

ning 在本 PR 的独立干净测试工作树中执行。两个用例复用原有的 Create、启动、续期申请和 SQLite 操作。两个用例都把对原生行的改动限制在回滚事务里。[完整断言](tests.rs.in) · [测试挂接](native-candidate.patch)

```bash
pkg=verification/experiments/stage1-protocol/unload-parent-link/ready-renewal
git apply --check "$pkg/native-candidate.patch"
git apply "$pkg/native-candidate.patch"
suite=controller::lifecycle_inbox::renewal::tests
cargo test --locked --offline -p sandproof-controller-service --lib -- --exact \
  "${suite}::ready_requires_an_applied_renewal_when_both_deadlines_are_absent" \
  "${suite}::ready_compares_the_applied_renewal_with_the_selected_native_lifetime" \
  --test-threads=1
```

两个开发对照使用相同夹具和断言。在各自独立的源码副本上运行上述两项用例，去掉 `applied_deadline.is_some()` 的对照会把两个空值当作匹配；只比较两个截止时间是否存在的对照会把一毫秒差异当作匹配。两者应分别在对应的 `NotCurrent` 断言处被拒绝。对任意输入的分类器性质、Resume 的续期及真实宿主状态继续由相应证明或实机验收覆盖。
