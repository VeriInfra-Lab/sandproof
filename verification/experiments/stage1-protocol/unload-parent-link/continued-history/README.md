# 首次 Unload 对不完整的非 Pause 操作在查询 SQLite 前返回

正常 Rust 的 `snapshot::current` 已取得原生快照后，若当前操作存在、种类为非 Pause，且完整的原操作完成条件为假，父调用会取得该事务的连接并调用 `continued_ready_records`。真实 `historical_identity` 在查询 SQLite 前返回空值。父调用随即返回 `UnresolvedAction`，跳过最终来源观察编码。定理允许任意历史结果、World、命名空间及最终编码函数。[#635](https://github.com/VeriInfra-Lab/sandproof/issues/635)

## 定理与表示

| 声明 | 可使用的结论 |
| --- | --- |
| `history_without_current`、`history_non_pause` | 对原 Rust 的 `historical_identity`，没有当前操作或当前操作为非 Pause，均返回 `none`。 |
| `no_history_skips_sql`、`non_pause_skips_sql` | 将真实身份提供方装入 #773 的 `ready_records` 后，无历史身份的分支在准备 SQL 前返回 `Ok(None)`。其余 SQLite、游标和解码操作均可任取。 |
| `native_both_ways`、`observed_current` | #751 的原生快照和 source-origin 快照完整双向往返。保留九个字段，包括每项不确定动作的顺序、attempt、命令及嵌套载荷。 |
| `non_pause_returns_none`、`incomplete_non_pause` | 父调用、读取器与身份函数共用同一 World，读取器取得父调用解引用所得的同一 SQLite 连接。达到 `Errors.NativeRead` 且事务解引用成功后，真实完成门决定是否进入上述分支。 |
| `pending_correct`、`pending_wrong`、`pending_wrong_without_history` | 对同一 Pending Create、同一绑定及同一个 `PendingContract`，正常版先返回假，再走空 continuation。忽略状态版返回真，跳过该读取；历史也为空时两版的最终错误相同。合同同时观察完成门和父返回。 |

入口将 `input.world`、本地绑定、原生快照和命名空间传递给真实读取器。World 使用 source-origin 的完整生成类型，连接使用 #770 的 SQLite session 类型。主机和 Serde 字典、非空工作的动作与错误映射由调用方提供，空值分支对这些映射的选择没有要求。事务解引用失败、Pause 的成功路径、选出这份基础快照的全过程及外部持久状态分别依赖其他切片。此处从已解码的选定父调用开始。应用协调器的锁内撤销选择沿用 #1128 / #1130。

## 来源和检查

`check.py` 复用 #1156 的真实父调用和 #751 的原始、忽略状态两份编译抽取，重新运行固定 Aeneas。检查器逐项核对 source-origin 正常版库存中的 283 个 Rust 工程输入和原生成体。它验证 #773 对应的完整 `continuation.rs`，并逐字节比较原抽取与安装视图中整个 `ready_records` 声明。两个视图的重复 discriminant 登记通过可逆属性清单隔离。生成的业务函数使用上游原文。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-history
python3 "$component/test_inputs.py"
for variant in correct ignore-status; do
  python3 "$component/check.py" --variant "$variant" --parent "$parent_capture" \
    --native "$native_captures/$variant" --output "$run/$variant" \
    --packages "$lake_packages" --lean-mcp "$lean_mcp"
done
```

`--native-ir` 可指定已迁移的原 LLBC。每版使用新输出及独立 build。`--prepare-only` 输出精确物理导入清单。正常、错误版各有 51 个文件，分别含 74、60 项依赖审计。完整入口执行 Lake 内核检查、同服务逐文件检查及原诊断读回。

## 交给 ning 和主控

按 #1156、#1157、#1158、#1159、本包依次应用组件内的 `registration.patch`。补丁将两个完整形式 case 和两个原生探针接入已有 `stage1-unload-parent-transaction`。普通、原生及实机验收使用同一组合候选。复用原生父套件现有归档与 Cargo 缓存。

原生探针先在真实 SQLite 连接安装拒绝操作的 authorizer。它调用原读取器，断言返回空值且回调计数为零，再用 `SELECT 1` 确认 authorizer 生效。正常、忽略状态、恢复三版都新编译服务测试二进制并运行同一断言。错误版须在最后的 Pending 完成门断言处退出 101。形式入口核对探针的源码摘要与独立原抽取的实际 Rust 输入。完整协议字节、真实网关和数据库持久效果由相应提供方验收。

第二个探针只通过公开 journal API 准备输入。Create 已接受并分配本地绑定，原生操作仍为 Starting/Pending。在首次派发前接受 Unload，关闭及重开 SQLite 后，探针核对当前条目、原始 intent、已建立的主机 epoch 和完整绑定。真实父调用和公开准备入口都返回 UnresolvedAction，再次重开时 World 保持相等，且没有观察工作。该用例在三版二进制中均应通过。Starting 已足以使完成门为假，前一个 Running/Pending 见证专门区分状态检查是否被遗漏。
