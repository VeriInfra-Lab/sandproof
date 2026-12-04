# Ready 来源、事务故障与行修订的组合验收

主控和 ning 可从同一组公开提交重建两份干净的 Git 工作树。证明树采用两份形式登记补丁，以及根冻结的三行和摘要登记的一行候选。原生树从证明树提交派生，再装上三个测试挂接补丁。两边的请求、快照读取和 SQLite 修订转换使用相同的生产实现。[重建入口](prepare.py) · [供主控审阅的四行差异](source-inputs.patch)

| 输入 | 精确提交 |
| --- | --- |
| integration 基线 | `e373bed48a1610903cb7787b1c6f92ff0b99104c` |
| [#1144 的 Ready 返回证明](https://github.com/VeriInfra-Lab/sandproof/pull/1144) | `02b54b1f6403ea750986ae87303ff4066f70f060` |
| [#1139 的查询与协调器故障测试](https://github.com/VeriInfra-Lab/sandproof/pull/1139) | `255ccb41b5ff5e31bfc9e2dc34ec05fd9b143a92` |
| [#1145 的 SQLite 行修订回归](https://github.com/VeriInfra-Lab/sandproof/pull/1145) | `8e446e50c642e1a8098ed5e1c336d2094897c5c3` |

在本 PR 的完整 Git 检出中执行。选一个有空间的现成目录作为 `WORK`。两个输出目录均须尚未创建。入口只从上表的精确提交取内容，可在三份对象均已存在时离线运行。

```bash
git fetch https://github.com/VeriInfra-Lab/sandproof.git \
  refs/pull/1139/head:refs/ready-handoff/1139 \
  refs/pull/1144/head:refs/ready-handoff/1144 \
  refs/pull/1145/head:refs/ready-handoff/1145
pkg=verification/experiments/stage1-protocol/ready-handoff
bash scripts/python-entry.sh -B "$pkg/prepare.py" "$WORK/ready-pair"
bash scripts/python-entry.sh -B "$pkg/check_native.py" \
  "$WORK/ready-pair/native" "$WORK/ready-sqlite"
```

`prepare.py` 先核对各提交的基线关系，再逐个应用补丁，检查两棵完整 Git 树，并打印各自可复现的提交与树标识。证明树中退出观察器的测试源与 integration 逐字节相同。安装原生夹具后，该文件会多出一个测试模块引用。把这个版本用于形式准入，会触发 `exit-observations/inventory.json` 对该源文件的拒绝。

原生入口启用 `rusqlite/hooks`，在独立目录构建。它按完整用例名执行 15 项，检查每项恰好通过一次并保存编译和测试日志。四项覆盖接纳前来源查询，三项覆盖事务故障和协调器停止，另外八项覆盖 Ready、历史回执和修订读取。证明树用作输入会在构建前退出。[15 项测试清单](check_native.py)

在证明树可用以下命令复核原登记器自测、摘要组件源码准入和默认入口。定义在本机的 `WORK` 应为绝对路径。最后一条保留原始首错，退出码可直接交给主控。

```bash
cd "$WORK/ready-pair/formal"
export PYTHONPATH="$PWD"
bash scripts/python-entry.sh -B -m unittest discover \
  -s verification/experiments/stage1-protocol -p test_registered.py
bash scripts/python-entry.sh -B -c \
  'from pathlib import Path; from tools.proof_native_suite import load; load("digest_source", Path.cwd()/"verification/experiments/stage1-protocol/digest-uses/support.py").inventory()'
mkdir "$WORK/ready-default"
bash scripts/python-entry.sh -B -c \
  'from pathlib import Path; import os, sys; from tools.ci_promotion_acceptance import check_stage1_inputs; check_stage1_inputs(Path.cwd(), Path(sys.argv[1]), dict(os.environ))' \
  "$WORK/ready-default"
```

该基线的默认准入在 `lifetime-row/inventory.json` 登记的 `docs/proof-workflow.md` 处失败。两份登记候选让新的证明树通过根冻结与摘要组件的源码准入后，也到达这个原有首错。摘要组件的实际抽取和 Lean 三视图仍由 msra 执行。ning 在主控最终选定的提交验收原生与整套入口。[摘要组件与两种 Rust 错例](../digest-uses/README.md) · [证明工作流](../../../../docs/proof-workflow.md)
