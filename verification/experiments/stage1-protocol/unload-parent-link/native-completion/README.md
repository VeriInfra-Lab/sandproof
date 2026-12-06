# Unload 来源观察的原操作完成判定

`source_work::snapshot::current` 在读到 `base_snapshot(...).view.native` 后，对这行值和当前会话的 `local` 调用 `NativeCreateSnapshot::has_completed_original_execution`。这里将父抽取中的该调用绑定到原 Rust 方法的独立 Aeneas 生成体。初始业务基线为 `e373bed48a1610903cb7787b1c6f92ff0b99104c`。父输入来自已解码的 Unload 和原 `NativeRead` 前缀，沿用 #768 之后的同一父调用、事务、命名空间和 World。

| 定理 | 已检查的结果 |
| --- | --- |
| `snapshot_roundtrips`、`binding_roundtrips` | 原父视图和叶子视图的九个快照字段、三个本地绑定字段均双向往返，包含 lifetime、可选 VM、完整操作和 uncertain_actions。 |
| `installed_contract`、`installed_examples` | 对任意这两类值，原父端口决定 #751 的 `CompletedOriginal`。原 Create、Resume 见证返回真，仅把状态改为 Pending 的见证返回假。 |
| `completed_without_history` | 当原操作已完成且历史运行结果缺失时，父调用返回 `UnresolvedAction`。 |
| `incomplete_continued_error`、`incomplete_without_continuation` | 当原操作未完成时，用同一事务的连接、World、本地绑定及快照读取续接记录。读取错误原样返回，成功读取空行返回 `UnresolvedAction`。 |
| `pending_returns_true`、`wrong_refutes_port`、`pending_without_history` | 真正的 Rust `ignore-status` 版本在同一个 Pending 输入上返回真，推翻同一个 `PortContract`。父调用若读到该行且缺历史结果，会提前走已完成分支。 |

后三条父调用拒绝路径使用原 `ParentErrors.NoQuestion`，对最终观察封套编码函数的**任意**替换都返回所述错误。反例在端口上给出完整的具体值。父路径定理另要求读到相应快照，未建立该行在任意真实数据库中的可达性。

## 输入与复验

在证明机使用本库已固定的 Charon、Aeneas、Lean 和同服务客户端。复用 `unload-parent-link/capture.py --mode parent` 的完整输出，以及 `native-readiness/formal.py` 的 `correct` 和 `ignore-status` 两份独立输出。每个输出目录均使用新路径。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/native-completion
for variant in correct ignore-status; do
  python3 "$component/check.py" --variant "$variant" --parent "$parent_capture" \
    --native "$native_captures/$variant" --output "$run/$variant" \
    --packages "$lake_packages" --lean-mcp "$lean_mcp"
done
```

`--native-ir` 可指向迁移保留的同一原始 LLBC，`--aeneas` 可指向同一固定二进制。`--prepare-only` 只核对和组装输入。每版重新准入父原件、38 个仓库 Rust 源文件及叶子的真实变异源码，从原叶子 LLBC 重跑固定 Aeneas，并逐文件与冻结的原生成体核对。老叶子抽取没有消费已变化的 readiness 测试与 snapshot 模块。对 admission 文件的既有改绑同时核对唯一消费的 Lifetime 类型及完整声明。各版 `inputs.json` 列出精确导入闭包。完整命令在独立 Lake 工程依次执行构建、20 份真实文件的内核与服务检查、标准公理审计及依赖前后核对。

以下回归将正确与错误的 LLBC 互换，同时修改准备记录以匹配换入的 IR。两次均须在重新翻译后被拒绝。

```sh
python3 "$component/test_inputs.py" --correct "$native_captures/correct" \
  --wrong "$native_captures/ignore-status" --aeneas "$fixed_aeneas"
```

## 验收与范围

`registration.patch` 供主控合入公共登记，将两个新视图接入全量 Stage1 的现有 Unload 父任务，共用其父抽取和 ning 的 `stage1-protocol-native-readiness` 原生回执。该回执覆盖原版、真实错误版及恢复版；须比较实际受测 Rust 与形式变体。候选补丁附有公共冻结清单的增量。主控验收各清单原有差异及跨批次合并。定向检查可直接运行上面的两版命令。

父类型字典中八种共享字段类型取自原叶子的生成类型，其余父端口保留原提供者。Vec 判空沿用 #751 的逐符号合同。SQL 是否读到了该行、不同模块的其他字典实例、整个 Ready 判定、授权、VM/文件实际状态、JSON/TLS 接入及耐久结果仍在各自提供者的范围内。
