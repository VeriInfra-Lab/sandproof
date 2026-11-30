# Unload 恢复后来源元数据读取的首错

本切片从已解码的 Unload 开始。在 `snapshot::current` 已取得基础快照、原操作尚未完成、事务已给出连接，且失败 Pause 的历史可恢复时，实际的 `ready_records` 会在该连接上调用 `codec::load`。本切片把这次调用的两个 SQL 错误接回父调用。基线为 [#1161](https://github.com/VeriInfra-Lab/sandproof/pull/1161) 的 `834fcd8908a03f4a8bf6c740c7f08d846603de8b`。来源读取的两个生成体来自 [#984](https://github.com/VeriInfra-Lab/sandproof/pull/984) 的 `c887260527b5071fd78a68f3f8d84698fd0c9bd2`。

| 条件 | 可复核的结论 |
| --- | --- |
| 首次版本 SELECT 的 prepare 返回错误 `e` | `Parent.Sql.version_error` 证明父调用返回同一个 `Sqlite e`。 |
| 当前版本、表存在性查询和两个 DDL 校验均已通过，计数查询成功，接着读取长度与预留量返回 SQL 错误 | `SqlPrefix.numbers_error` 与 `Parent.Sql.numbers_error` 证明，在任意计数下读取器和父调用都保留原始 SQL 错误，单行计数检查排在其后。 |
| 合法恢复历史中存在原工作记录，元数据表缺少 id=1 行 | `case_missing_row` 和 `wrong_reader` 在同一 World、绑定、快照和连接见证上分别证明正常结果和 `NumbersContract` 的反例。错误 Rust 提前检查 count，`early_count_error` 证明错误父调用返回 `CorruptStore`。 |

两个正常父定理的结论均为既有的 `Errors.NoQuestion`。对任意最终观察请求编码器，父调用都在此处返回所述错误。成功路径、容量读取、配置解码、收件持久性、实际网关与崩溃恢复由后续证明及验收覆盖。

## 表示和输入

`HistorySqlConnection` 把同一事务连接的 `current.single` 投影到来源读取器的 rusqlite 视图。它保留 SQL、规范语句、参数、列数、物件标记、五种原始列值和原始错误。可选行使用的 `QueryReturnedNoRows` 判别由 rusqlite 提供。在这里，连接表示描述一次读取可观察到的结果。真实事务的有效性与快照一致性由 SQLite 接口提供者负责。来源历史与激活账本取自 #1161 的真实 World 查询。认证、发送、本地接受、文件和 VM 的来源沿用 V7、V1/V2、V4/V5、V6 各自的合同。

`provider-inputs.json` 固定 #1161 正常工程的 73 个物理输入、#984 每版的 61 个物理输入，以及两版实际 LLBC 留下的 12 个仓库内 Rust 文件。检查器从精确 Git 对象运行 #984 的原始准备入口，核对原归档、实际分拆过的 Rust、LLBC、生成函数和 #983 的 58 文件审计。两版另用固定 Aeneas 重放全部生成输出，逐文件比较。组合视图在 `SandproofSourceRowSqlSelect/Types.lean` 中隔离 19 个名字冲突的判别实例属性，沿用已有可逆变换。生成函数正文保持原样。

## 复核

先取得 #1161 正常工程、#984 两版原始抽取、#983 正常工程及其正式机审计目录。检查器需要仓库中存在上述 #984 Git 对象。已提供的目录只读使用，每版创建新的工程和独立 Lake 构建。运行以下命令时沿用证明工作流中的固定工具、服务及共享重锁。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-source-sql
python3 "$component/test_inputs.py"
for variant in original early-count-guard
do
    flock "$proof_lock" python3 "$component/check.py" --variant "$variant" \
        --history "$historical_identity_correct/project" \
        --actual "$SANDPROOF_SOURCE_LOAD_ERRORS_CAPTURES/$variant" \
        --config "$SANDPROOF_SOURCE_CONFIG_PROJECT" --config-audit "$SANDPROOF_SOURCE_CONFIG_AUDIT" \
        --aeneas "$aeneas_root/bin/aeneas" --packages "$lake_packages" --lean-mcp "$lean_mcp" \
        --output "$run/$variant"
done
```

`inputs.json` 给出当次逐文件闭包。正常根为 132 个文件、305 个审计声明，错误根为 131 个文件、294 个审计声明。正式入口重建根，逐文件调用规定服务并读回诊断和审计，完成后在 `physical/checked.json` 和 `result.json` 记录结果。`--prepare-only` 只物化输入。

## ning 与主控交接

`registration.patch` 接在 #1161 的登记候选之后，为 `stage1-unload-parent-transaction` 增加两个形式目标及共用的原生测试。主控组合提交时登记新增的三个来源输入目录。ning 在统一普通套件上编译并执行同一测试的正常、错误与恢复版。测试首先从重开的 journal 找到此前接受的确切工作，在一次临时事务中移除元数据单行，保留来源记录。正常读取器和父调用都应返回 `QueryReturnedNoRows`，错误版必须在两者都返回 `CorruptStore` 时命中同一断言。恢复版还会回滚测试改动，重新读到原工作身份。组合提交、整套普通检查和实机验收由 ning 回签。
