# 智能体开发入口

先读 [开发指南](CONTRIBUTING.md)；所有分支、提交、测试、PR 和文档维护规则以它为准，不在这里复制。

- 当前范围与分工：[项目蓝图](docs/project-blueprint.md)。
- 跨模块行为：[模块合同](docs/module-contracts.md)。
- 验收场景：[Stage1 验收清单](docs/testing-plan.md)。
- **v0.3 核心验证冻结期规则**：优先收敛“暂停/卸载→重启恢复不丢数据”最小验证内核（V1–V5 + V9，见 [证明覆盖](docs/proof-coverage.md#current-status)）；冻结期内不新增产品或 DeltaBox 功能（仅允许为可抽取性做保行为微拆分）。新证明与按需迁移的旧切片渐进接入 `qedup` v1.0。
- `ning` 磁盘与工作区治理：复用 `/data2/sandproof/slots/{slot-1,slot-2}` 与 `/data2/sandproof/cache/shared-target`，不新建散落大目录。
- 证明开发：完整阅读[证明工作流](docs/proof-workflow.md)，使用已注册的 sandbox-lean 或该文档指定的同一服务客户端。
- 任务 PR 由负责的 agent 在正文填写开发指南规定的定向清单，执行基础检查和受影响的测试与证明。晋升前执行同一候选的完整验收。修改已证明 Rust 时更新[覆盖记录](docs/proof-coverage.md)的适用版本和缺口。
- 在证明机开发单个 Lean 模块时使用[增量编译入口](docs/ci.md#lean-模块增量编译)。整批证明仍走正式验收入口。
- 手动测试、证明及资源收尾遵循[Stage1 手动分阶段验收](docs/ci.md#stage1-手动分阶段验收)，通过统一入口分配 CPU、登记运行目录和核对可复用证据。
- 不清理 .lake、不修改证明工具版本来掩盖问题；不以占位证明、自定义公理或关闭内核检查获得通过。
- 对用户区分工具已安装、已实测、局部证明通过、整套验收通过；不把纯控制核心说成已部署系统。
