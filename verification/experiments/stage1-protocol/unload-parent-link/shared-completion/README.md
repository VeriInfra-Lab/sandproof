# 首次 Unload 的完成判定、存活与来源读取

本包从已解码的 Unload 意图和父函数已经读到的原生快照开始。在 #1156 的基础上，
`combined` 将 #751 的原生完成判定、#768 的存活判断、#770 的来源行读取、#771
的启动回执读取和 #774 的选项读绑定到同一个 `snapshot.current` 调用字典上。
来源与启动读取使用该父调用传入的同一事务和值为 `input.world` 的 World。

| 定理 | 可用于下游的结论 |
| --- | --- |
| `snapshot_roundtrips`、`binding_roundtrips` | 两套实际生成类型之间的快照和本地绑定双向往返。覆盖快照九个字段、操作状态及其失败原因、五个 lifetime 字段、动作列表顺序、十二种命令的载荷以及每个动作的尝试号。 |
| `one_parent`、`live_checks`、`completion_contract` | 安装顺序保持整个调用字典相等。来自同一快照和绑定的完成及存活结果分别满足两个原合同。存活检查使用 #768 已证明足够的字段视图。 |
| `live_fails_before_readers` | 已完成且历史运行代匹配时，存活条件被拒即返回 `UnresolvedAction`。 |
| `original_source_error` | 存活条件成立后，真实来源读取产生的首个错误按原错误类型映射返回。 |
| `original_startup_error` | 来源进程的 boot 匹配且 PID、启动 ticks 非零时，真实启动读取返回的首个错误经原映射返回。 |
| `completed_work` | 在原 `FirstRead`、最终编码、摘要、动作和克隆等前提下，返回原规格的完整观察工作。并从同一次读取推出完成、存活与 #770 的完整来源记录合同。 |

三个失败定理都给出 `Errors.NoQuestion`。替换任意最终完整 anchor 编码器均得到
同一错误，包括编码器自身发散的情形。原来在此之前执行的读取保留各自的前提。
正确分支同时给出 Create、Resume 和 Pending 三个值见证。`ignore-status` 使用
独立编译抽取的 Rust 错误体，在同一 Pending 见证上得到真并反驳同一 `PortContract`。

## 复现

使用 #1156 的实际父抽取和两份独立 native-readiness 原件，按证明工作流运行。
每个输出目录只用于一个版本。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/shared-completion
for variant in correct ignore-status; do
  python3 "$component/check.py" --variant "$variant" --parent "$parent_capture" \
    --native "$native_captures/$variant" --output "$run/$variant" \
    --packages "$lake_packages" --lean-mcp "$lean_mcp"
done
```

`--native-ir` 支持已迁移的同一原 LLBC，`--aeneas` 指向固定二进制。
`--prepare-only` 只重放原件、核对源码并物化。完整入口对每版的 181 份真实导入
文件执行 Lake、逐文件内核和同服务诊断，核对全部依赖审计、实际服务回执和前后包状态。
每份 `inputs.json` 记录该版实际 Lean 文件、父抽取消费的 38 个 Rust 文件，
以及四个提供方文件中十个按原 Git 提交复核的完整 Rust 函数。#771 的启动实现
使用已合入的五槽版本。根输入、产物和原生回执沿用上游准入。

父模块按 `parent-inputs.json` 从原物化器和已核对的当前捕获重新组装。
两个版本都从对应原始 LLBC 重跑固定 Aeneas 并核对原生成体。跨视图只隔离
七个自动命名的判别器属性，使用同一后端生成原定义和具名实例。原生外部适配器
所用的 `Vec.is_empty` 与共享提供方的声明和实现核对为逐字节相同。
原生生成函数和 `NativeReadiness` 原规格与证明页均保持原始字节。

运行 `python3 "$component/test_inputs.py"` 可复核两项输入拒绝。即使同步改写当前文件摘要，
改变启动读取函数体仍会被拒绝。共享 Vec 判空若返回不同结果也会被拒绝。

主控先应用 #1156 的候选登记，再应用本目录的 `registration.patch`。新增两个
正式 case 复用同次运行中已准入的父捕获及相应变异的原生回执和叶子捕获。
ning 负责固定候选上的公共原生、Stage1 和实机验收。独立 Host 证据、Serde
字节语义、数据库返回行、系统实际事务效果、当前资源与网关事实由原提供方负责。
