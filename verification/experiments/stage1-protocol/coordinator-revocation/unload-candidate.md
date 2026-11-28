# 复现公开 Unload 验收候选

ning 和 msra 可以从 [#1107](https://github.com/VeriInfra-Lab/sandproof/pull/1107) 已试装的输入生成同一个本地 Git 提交。脚本固定 `integration@1f0f1b7e`、证明、调度器和各登记补丁的原始提交。它在新目录内合并、应用登记并校验整棵 Git 文件树及 Stage1 冻结清单，使用 Stage1 的原归档读取器核对所有实际文件的内容、类型与可执行位，最后以 detached HEAD 留下干净检出。输出目录须尚不存在，失败后的内容可用于诊断。[组装脚本](assemble-unload-candidate.sh)

在持有脚本的检出根目录执行以下命令，并为输出目录选一个新名称。

```bash
script=verification/experiments/stage1-protocol/coordinator-revocation/assemble-unload-candidate.sh
bash "$script" ../unload-proof
```

要同时收取 [#1105 的真实 SQLite/watch 组件用例](https://github.com/VeriInfra-Lab/sandproof/pull/1105)，使用 `bash "$script" --with-watch ../unload-watch`。最后一个可选参数是持有所有固定提交的本地 Git 仓库路径，可供离线复演。默认从项目公开 Git 仓库读取固定对象。

| 两台机器选择的内容 | 输出提交 | Git 文件树 |
| --- | --- | --- |
| #1107 及其已试装登记 | `735eaf9748b2f23e3b30b6a3184a5c47861c8ae1` | `571e7253308ef4c0a2622d74d91e5ac4e8e68a09` |
| 上述候选加 #1105 | `43f185b1fcdf5a6496f7a8bae607e93f666c97c2` | `c32e64f89583a1f704bb6252823f2918574cb899` |

这两个提交由脚本在本地生成。固定的提交元数据用于跨机比对。记录实际验收时间和机器时，使用相应检查器的回执。主控在所选干净候选上应用[证明工作流](../../../../docs/proof-workflow.md)，定向 Rust 用例按 [#1107](https://github.com/VeriInfra-Lab/sandproof/pull/1107) 的命令在同提交的独立检出中添加测试登记。正式原生封口、完整来源准入和网关实机各自记录。

要在首次拒绝后一次列全来源差异，从持有脚本的干净工具检出执行下列命令。可将最后一个参数换成 `../unload-watch`。

```bash
bash scripts/python-entry.sh -B verification/experiments/stage1-protocol/coordinator-revocation/unload_input_impact.py ../unload-proof
```

[只读报告](unload_input_impact.py)使用工具基线的原默认登记范围，核对候选的提交和实际文件，再逐项比较同名来源。`direct` 列出当前已经失配的清单、字段和输入。`dependent_inventory_inputs` 列出采纳清单后需要重审的提供方引用，`provider_first` 给出提供方在前的顺序，`in_root_freeze` 给出根冻结清单内的受影响项。有直接失配时报告退出 1。正式来源准入、组件正反证明和 ning 原生回执各沿用原入口。

如果主控采纳 `inbox-load/inventory.json`，Create 组件还有三处 `providers` 引用须按顺序复核。先在 [create-load-capacity](../create-load-capacity/support.py) 核对 `inbox-load`，再在 [create-high-water](../create-high-water/support.py) 核对新采纳的 `create-load-capacity` 和同一份 `inbox-load`。这两个组件的原生及形式入口均调用各自的 `support.inventory()`。
