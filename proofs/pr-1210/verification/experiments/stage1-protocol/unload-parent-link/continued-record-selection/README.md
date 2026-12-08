# Unload 恢复后选择来源记录

`ready_records` 先恢复历史身份，再从调用方给出的同一连接加载来源记录。本包研究加载返回
`Some(sources)` 后的记录遍历。固定基线为 #1162 的 `61eea199fe3fcbfbbba4019378a55778d7af7386`。

- #773 的原始循环按顺序调用 `full::key`，并用实际的 `Option<OperationKey>` 比较器比对历史键。
  `UnloadHistory.RecordKey.first_matching_fields` 对任意长度、重复键、空记录向量及无 capture
  的记录给出 `List.findIdx` 的结果。
- 取键使用 #1020 正常原生成体中的完整 `full::key` 定义。安装时逐字节核对 #1011 已证明的同名函数体。
  对两个抽取中的记录，表示关系只要求来源 sandbox、capture 的有无和其中的 operation 一致。
  `agrees_with_saved_question` 将 #1011 的结果按 sandbox 与 operation 两个字段映射到调用方的键类型。
- 遍历耗尽时，原 `ready_records` 返回 `CorruptStore`。存在首条匹配记录、其完整本地绑定比较成功、
  且工作读取返回错误时，原调用返回该错误。历史身份恢复、codec 的加载结果、本地绑定比较及 work 读取
  作为具名输入。SQLite 的读写耐久性、后续 outbox 扫描和观察请求编码分别由原组件提供。
- 原生回归重开已经实际接受 Unload 的日志，在同一事务中保留首条匹配记录。原版返回先前工作的
  完整 identity。清空记录后返回 `CorruptStore`，回滚后逐条核对原有记录。错误版仅将初始下标从 0 改为 1。
  Lean 单条见证在 work 边界给定 `UnresolvedAction`，用这两个可区分的错误观察调用是否到达首条记录。

## 复核入口

证明机复用 #1020 **已完成的正常抽取**及其正式检查所得的正常工程。原验收器检查固定工具、源归档、
分阶段包裹代码及全部生成文件，再比较 49 个本地 Rust 文件与本次 checkout。读入的 #1011 证明
依赖共 190 个物理源文件。保留 #1162 原有的 19 个枚举登记隔离项，另为 10 个冲突实例使用固定 Aeneas
生成的判别定义和限定名称；隔离器会逐字节反向还原类型输入。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-record-selection
python3 "$component/test_inputs.py"
for variant in original skip-first
do
  flock "$proof_lock" python3 "$component/check.py" --variant "$variant" \
    --key-actual "$SANDPROOF_RECORD_KEY_CAPTURE" --key-project "$SANDPROOF_RECORD_KEY_PROJECT" \
    --tools "$aeneas_root" --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/$variant"
done
```

每次运行从当前 Git 提交归档独立 Rust 输入，按 #773 配置调用 Charon 和 Aeneas，在独立 Lake 工程中
构建并用约定的服务逐文件检查。原版与错误版导入同一 `FirstWorkError` 和首条见证。
`--prepare-only` 仅生成核验输入。中央验收的组件登记、必需审计、两端 Rust 对照及覆盖记录见同目录
`registration.patch`，应用基线为 #1162 的公共登记候选。

ning 在私有的同提交 Git 源归档上运行原生入口。该命令依次真实编译原版、错误版和还原版，
核对同一 SQLite 断言后还原源码。

```sh
python3 "$component/native.py" --archive-source "$clean_archived_source" --output "$run/native"
```
