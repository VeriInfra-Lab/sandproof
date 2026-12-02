# 首次 Unload 分支与材料检查顺序

`StandardRecord::check_before_commit` 只为新 Unload 建立两个闭包。两者使用同一
`WorldTransaction`、原 operation binding 及 source incarnation。实际
`unload_guards::branch_then_material` 在旧分支检查成功后才调用材料检查。
旧分支错误原样返回。旧分支通过后，新材料 SQL 的结果原样返回。
原已记录请求仍在上述检查之前全文重放。

`extract.rs` 从独立取证目录同名的真实生产源导入 `unload_guards.rs`。
正确取证源逐字节匹配生产文件。反例仅在私有取证目录把生产函数中的
`branch()?; material()` 调换为 `material()?; branch()`。两个视图用已登记的
Charon `b104e24f`、Aeneas `505b6ca3` 和原提取前端生成。保持 `--preset=aeneas`、
`--error-on-warnings`、`--sysroot default`、`--start-from crate::run_guards`、
`--include crate`，Lean 后端保持 `-abort-on-error -warnings-as-errors -split-files -emit-json`。
逐项比较两套生成源码，将跟踪的 `lakefile.toml`、模块和原 `SandboxModel/ProofAuditCommand.lean`
物化到专用 Lean 项目，核对原工具/包版本，再通过 `scripts/stage1-lean-build-dev.sh UnloadMaterialGuard.Audit`、
`lake env lean -DwarningAsError=true UnloadMaterialGuard/Audit.lean` 与注册 Lean 服务验收。
保留实际 LLBC、原生成输出、正反例日志及依赖审计。

真实 SQLite 用例 `first_unload_preserves_branch_guard_then_exact_material_sql_error`
在活分支与材料配置行缺失并存时观察原 `Conflict`。关闭原分支后，同一 Unload
收到 SQLite 原 `QueryReturnedNoRows`。两次错误后，同一连接恢复 autocommit，
独立只读连接观察 inbox 的原内容、摘要及容量均未变化。修复配置后接受，同一原键
在配置再次损坏时仍按原记录重放。在只交换生产函数调用顺序的错误版上，同一用例
必须编译后因 SQLite 原错盖过 `Conflict` 而失败。复原字节后重跑同一断言。

机器结论以实际两条回调的结果为条件。事务类型、原 binding 和同一来源在真实调用点
核对。新增材料检查内部的 SQLite 表扫描、证据解码、持久读者与物理责任，以及公开
BEGIN／回滚／路由的完整实现对应分别沿原登记验收。局部生成入口保持独立。
