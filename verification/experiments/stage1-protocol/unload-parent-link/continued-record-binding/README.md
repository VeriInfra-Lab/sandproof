# Unload 首条匹配记录的本地绑定

本包接在 #1163 的 `61395f24c38e6457e4cf578937391504a1d0941f` 上。给定已恢复的历史身份和同一连接加载的记录向量，#1163 用完整来源键选择第一条匹配记录。这里检查该记录的 `work.anchor.local` 与调用方的本地绑定。

| 定理 | 对实际调用的结论 |
| --- | --- |
| `reflects`、`compares_binding` | 两个生成类型间的投影保留 sandbox、owner 和 operation。实际比较器返回真当且仅当三个字段全部相等。 |
| `mismatch_precedes_work` | 对任意输入向量，只要存在首条匹配且本地绑定有任一字段不同，`ready_records` 返回 `CorruptStore`，独立于后续工作读取及 outbox 的结果。 |
| `matching_preserves_error` | 绑定相等且工作读取返回错误时，原调用返回同一错误。 |
| `rejects_changed_operation`、`ignores_local_operation` | 正反版用同一 `FirstBindingReject`、同一单条记录及同一替换 operation。忽略 operation 的版本继续读取工作，见证以 `UnresolvedAction` 区分这两条分支。 |

`RecordBindingPort` 接入 #766 的 `SourceData.local_eq`。检查器逐项核对该包的 43 个输入，并比对 #766 与 #1011 两个抽取中完整的 Rust 派生比较器。父工程须对应 #1163 正常根的 237 个物理源文件。身份恢复和来源加载的返回值是显式前提，工作错误以独立读取结果为前提。授权上下文来源、SQLite 耐久性、网关撤销和真实 VM 状态由各自的提供者验收。

## 独立形式检查

`selection_original` 指向 #1163 原版检查的输出目录，包含 `project`、`caller/actual.llbc`、`caller/generated` 和 `caller/result.json`。工具、包及服务端与前一批相同。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-record-binding
python3 "$component/test_inputs.py"
for variant in original ignore-operation
do
  flock "$proof_lock" python3 "$component/check.py" --variant "$variant" \
    --selection "$selection_original" --tools "$aeneas_root" --packages "$lake_packages" \
    --lean-mcp "$lean_mcp" --output "$run/$variant"
done
```

原版重译 #1163 的实际 LLBC。错误版从当前 Git 提交另取源码归档，仅在真实 Rust 调用处把留存 operation 替换为调用方 operation，再运行固定 Charon/Aeneas。两端核对透明函数及循环映射。每个变体有独立的 Lean 导入、构建和逐文件服务检查。`--prepare-only` 只准备输入。公共登记候选在 `registration.patch`，接在 #1163 登记候选之后。

## ning 的原生检查

在同提交的干净源码归档中运行下列入口。见证重开实际 SQLite 日志，核实合法工作的完整 identity。它只改调用方 operation，并核实恢复的历史身份和持久记录均保持原值。在保存点内暂时使 outbox 查询不可用。原版在本地绑定处返回 `CorruptStore`，忽略 operation 的错误版越过检查，实际返回 `Sqlite` 并触发同一条断言。恢复原版后再验证回滚和完整 identity。

```sh
python3 "$component/native.py" --archive-source "$clean_archived_source" --output "$run/native"
```

中央登记将原生三次编译的源码与形式两端逐项比对。节点实机和完整业务验收仍归 ning。

### 固定抽取的操作号声明顺序

`ignore-operation` 在原调用处首次直接读本地 operation。该变体的原始外部类型模板依次列出 OperationId、SandboxId、TenantId。正常模板的顺序是 SandboxId、TenantId、OperationId。检查器从固定的正常模板取三段完整声明，按错误生成体的实际顺序逐字比较，随后检查其余模板内容。该模板只作为抽取证据。Lean 工程沿用原有表示和 PartialEq 提供方。

`ready_records` 的允许差异是比较左参数中单个 operation 的替换，右参数仍是完整的本地绑定。形式反例读到后续 work 的 `UnresolvedAction`；SQLite 原生见证在同一处越过绑定检查后读到 `Sqlite`。两个见证都要求正常调用先返回 `CorruptStore`。本次公共输入及覆盖记录增量在 `capture-registration.patch`，接在历史身份组件的同名候选之后。
