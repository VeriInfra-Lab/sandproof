# QEDup 定向验证试点（#1177）

试点固定 [QEDup 源码版本 dffb0fc](https://github.com/ningZhang-cs/qedup/tree/dffb0fc64b53d1f8c001041de94bbc6778acfab7)。从该提交预装 CLI，使用 ning 上已配置的 Rust nightly、Charon/Aeneas 及 Lean/Lake 环境。首次运行保留工具和依赖摘要；`QEDUP_LAKE_PROJECT` 应指向具有匹配 Aeneas 导入的已构建项目。

首个单元对应宿主重开后重新授权前的身份检查。规格要求请求、中心、操作种类、父载体和端口五项都相同。Lean 定理直接引用从 Rust 生成的函数，对应的 Cargo 用例复用已有 32 种布尔组合的 Rust 反例入口。涉及 SQLite、mTLS 和时间的宿主回归单独从 PR 的正式用例清单执行，保留当次派发结果。配置位于 [qedup.toml](../../qedup.toml)。

在本次候选的干净检出中，`base` 使用真实 PR 基线提交。每个运行单独保存 JSON 和退出码。

```sh
qedup affected --base "$base" --json
qedup verify --base "$base" --full --jobs 1 --workers 1 --json
qedup verify --base "$base" --jobs 1 --workers 1 --json
```

从 JSON 逐阶段读回实际执行或复用。退出 1 表示失败，退出 2 表示证据不完整或覆盖变化需要决定。仅在运行环境提供者能独立确认不可变的工具、库及测试条件时设置 `QEDUP_ENVIRONMENT_ID`。保存冷跑、复跑和故意删除父载体比较时的拒绝证据，分别记录实际耗时。已登记单元之外的 Rust、注册 Lean 服务、SQL 事务及实机验收继续按对应入口签收。

守卫回归保留原 32 种输入和精确用例名称，使用独立 Cargo 目标 `qedup_observation_guard`。原 QEDup 输出在独立检出或私有目录保全。如需在独立检出内保留默认 `.qedup/`，可以用该检出的本地 Git 排除配置。
