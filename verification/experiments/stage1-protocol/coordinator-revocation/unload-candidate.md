# 复现应用协调器的验收候选

ning 和 msra 可从同一组公开 Git 对象构造指定 PR 的验收提交。在持有工具的检出根目录执行下面的命令。每个输出目录都要使用新名称。

```bash
pkg=verification/experiments/stage1-protocol/coordinator-revocation
bash "$pkg/assemble-unload-candidate.sh" --through 1116 ../coordinator-proof
```

加上 `--with-watch` 可包含 [#1105 的 SQLite/watch 组件用例](https://github.com/VeriInfra-Lab/sandproof/pull/1105)。例如，要在另一目录重建同一阶段的 watch 候选，执行 `bash "$pkg/assemble-unload-candidate.sh" --through 1116 --with-watch ../coordinator-watch`。最后一个可选参数可以指定持有全部固定对象的本地 Git 仓库，供离线复演。

| `--through` | 包含的证明 | 证明候选 HEAD | 加 watch 的 HEAD |
| --- | --- | --- | --- |
| [1107](https://github.com/VeriInfra-Lab/sandproof/pull/1107)（默认） | 首次 Unload 按写前会话映射确定唯一撤销目标 | `735eaf97` | `43f185b1` |
| [1110](https://github.com/VeriInfra-Lab/sandproof/pull/1110) | 成功的 Unload 保留连接时必为全文重放 | `d59516f1` | `18264396` |
| [1111](https://github.com/VeriInfra-Lab/sandproof/pull/1111) | 成功的 Unload 仅对当前版本定向撤销 | `8460ede8` | `4724777f` |
| [1112](https://github.com/VeriInfra-Lab/sandproof/pull/1112) | 已收录 Destroy 重放的版本与定向撤销 | `7818bd16d654835a136542d177b7ac51302c8306` | `2d18bd8d06168e55a6035e3ec5d1817bdf15551b` |
| [1113](https://github.com/VeriInfra-Lab/sandproof/pull/1113) | 首次 Destroy 遇到同一沙箱的释放中槽时先拒绝，协调器选择无撤销 | `e2fabe52a483fb2743e2e5d7e024b8b4450ef5e7` | `49b6b976a2e8f7a513ccfccca6a7934bf0c2181c` |
| [1114](https://github.com/VeriInfra-Lab/sandproof/pull/1114) | Destroy 通过释放守卫后的会话准入、Conflict 首拒绝及终止后操作号的边界 | `675afdb2d0c8eebe7445369c10bfc31ba6c62061` | `2115b2c6e131150050932542b787af209d634cda` |
| [1115](https://github.com/VeriInfra-Lab/sandproof/pull/1115) | 无会话 Destroy 的终态录入、保存拒绝与同一父事务的公开提交 | `f944653994f5cb1c192c31d2dff877a764fd01f7` | `c16499adac14b139b0fb3c3666a1041c13609371` |
| [1116](https://github.com/VeriInfra-Lab/sandproof/pull/1116) | 终态会话对 Create 的完整成功条件与 Destroy 后的迟到请求 | `850c49a016b7595cd680422358b396df0fd70fdd` | `4ed7cf621f853a7985df1cae52ff80ae12aeddfb` |

`bash "$pkg/assemble-unload-candidate.sh" --list` 列出各候选的完整提交和文件树。脚本从 `integration@1f0f1b7e` 开始，按选定阶段应用固定提交和登记补丁，逐阶段核对树、父提交生成的提交号和 Stage1 冻结清单。最后，Stage1 原归档读取器核对实际文件的内容、类型和可执行位，留下干净的 detached HEAD。组装失败时保留现场。[组装脚本](assemble-unload-candidate.sh)

主控在选定候选上执行[证明工作流](../../../../docs/proof-workflow.md)。定向 Rust 用例所需的测试登记及命令见表中对应 PR。检查器回执记录实际运行机器和时间。

## 一次运行 #1104 至 #1116 的定向回归

ning 可选择同时包含 [#1109 普通拒绝场景](https://github.com/VeriInfra-Lab/sandproof/pull/1109) 的 #1116 候选。以下两条命令从工具检出目录执行，两个输出目录均须尚未创建。

```bash
pkg=verification/experiments/stage1-protocol/coordinator-revocation
bash "$pkg/assemble-unload-candidate.sh" --through 1116 --with-refusal-watch ../coordinator-combined
bash "$pkg/check-coordinator-watch-candidate.sh" ../coordinator-combined ../coordinator-tests
```

候选提交为 `61ddc7b13c8dc95346b3984d2e8e45041f827684`。其父提交为 #1116 的 watch 候选 `4ed7cf62` 和 #1109 的 `298eaac1`。测试入口从该提交另建检出，依次应用九份既有测试补丁，并核对登记后的完整树。一次 Cargo 编译运行 12 个具名用例，覆盖提交不确定时的双路广播、普通拒绝后两路保持、重试后仅目标撤销，以及历史 Unload、首次和重放 Destroy、终态会话收到 Create。输出目录保留源码身份、测试登记 diff 和同次编译执行日志。设定 `CARGO_TARGET_DIR` 时，入口在其下创建本次专用目录。[定向测试入口](check-coordinator-watch-candidate.sh)

#1117 至 #1120 使用已经包含 #1109 的同一条候选历史。用 `--through` 选择对应阶段，并指定 `--with-refusal-watch`。工具固定每一步的提交、树和冻结输入，同时执行原 SQLite 来源检查。

| 阶段 | 新增范围 | 组装提交 | 同次运行的定向测试数 |
| --- | --- | --- | ---: |
| #1117 | 条目校验来源 | `277eece90bce22efb371c5c3174cdaed13673811` | 12 |
| #1118 | 首次 Destroy 后墓碑的全文重放 | `111ba960395b3e326d6be40a54887e5afe22f934` | 13 |
| #1119 | 另一会话写入后原墓碑的位置和内容 | `70eb4cfbfb07d3f3fd0931f9cf3b707aa0f064b3` | 14 |
| #1120 | 既有会话 Destroy 的保存、提交与回复 | `e92d058de3deca268519742f7d204de35343be76` | 15 |

从工具检出运行以下两条命令。第一份目录保留干净的完整 Git 历史。第二份目录使用独立检出和本次专用编译输出，逐名核对实际通过的测试。#1120 的新增用例覆盖 SQLite 提交结果不确定后，回滚和持久成功两种重开结果。

```bash
bash "$pkg/assemble-unload-candidate.sh" --through 1120 --with-refusal-watch ../v3-1120
bash "$pkg/check-coordinator-watch-candidate.sh" ../v3-1120 ../v3-1120-tests
```

完整 Linux 普通检查、Stage1 原生套件和网关实机仍由 ning 在选定提交按原入口验收。

## 复建 #1120 的来源登记候选

供 ning 做原生验收时，在已有的私有验收工作目录中创建工具和候选检出。原生入口也检查候选的各级父目录。组装脚本以 `umask 077` 新建候选。

从工具检出目录运行。组装脚本先建立 #1120 的干净候选，随后在这份独立检出上应用四个候选提交。四个提交的顺序和身份与证明机试装一致。主控可用它审查 24 份收件及协议组件输入清单和一份根冻结的候选差异。[来源登记候选补丁](existing-destroy-source-review.patch)

```bash
set -euo pipefail
pkg=verification/experiments/stage1-protocol/coordinator-revocation
candidate=../v3-1120-source-review
bash "$pkg/assemble-unload-candidate.sh" --through 1120 --with-refusal-watch "$candidate"
test "$(git -C "$candidate" rev-parse HEAD)" = e92d058de3deca268519742f7d204de35343be76
GIT_COMMITTER_NAME='Sandproof candidate assembly' GIT_COMMITTER_EMAIL='assembly@sandproof.invalid' \
  git -C "$candidate" -c core.hooksPath=/dev/null -c commit.gpgSign=false am \
    --committer-date-is-author-date "$PWD/$pkg/existing-destroy-source-review.patch"
test "$(git -C "$candidate" rev-parse HEAD)" = 40bc2b1d06f84b6b4eec797f46e499a9a0304bb2
(
  cd "$candidate"
  bash scripts/python-entry.sh -B - <<'PY'
import os
from pathlib import Path
from tools.ci_promotion_acceptance import check_stage1_inputs

output = Path("../v3-1120-source-check").resolve()
output.mkdir(mode=0o700)
check_stage1_inputs(Path.cwd(), output, dict(os.environ))
PY
)
```

要在登记候选上运行 #1120 的十五项协调器回归，在工具检出目录执行以下命令。脚本另外建立测试检出，应用相同的十二份测试补丁并核对测试树 `5dc63bbb`，再从新编译的控制器程序逐名检查结果。

```bash
bash "$pkg/check-coordinator-watch-candidate.sh" "$candidate" ../v3-1120-source-tests
```

所有输出目录均须尚不存在。默认来源预检查验 1,106 项冻结、90 组内的 10,944 个引用，并执行四个额外的组件来源检查。原候选和试装候选的有限配置另有冻结差异，`protocol-convergence` 有 225 处，`create-delivery` 有 148 处。当前同提交完整普通检查、正式原生收据和组件形式复验须分别收取。正式验收候选由主控指定。

## 在 ning 复验两个下游 Create 组件

在上一节生成的 `40bc2b1d` 上，两个 Create 组件读取 `inbox-load` 的来源登记时仍会拒绝。下面的补丁供主控单独审查，只更新 `create-load-capacity` 和 `create-high-water` 两份清单里的三处提供方引用。先克隆独立检出，可以保留上节十五项协调器回归使用的提交。[两份 Create 清单的候选补丁](create-consumers-source-review.patch)

在同一工具检出目录执行，使用 ning 既有的私有验收工作目录及已配置的 `SANDPROOF_STAGE1_CREATE_SOURCE_ARCHIVE`。原读取器校验整包和六个文本成员。两个组件的 Rust 驱动各自重新编译，输出写到候选检出之外。[固定来源包及机器分工](../../../../docs/proof-workflow.md)

```bash
set -euo pipefail
umask 077
pkg=verification/experiments/stage1-protocol/coordinator-revocation
parent=../v3-1120-source-review
child=../v3-1120-create-review
test "$(git -C "$parent" rev-parse HEAD)" = 40bc2b1d06f84b6b4eec797f46e499a9a0304bb2
test ! -e "$child"
git clone --quiet --no-local "$parent" "$child"
test "$(git -C "$child" rev-parse HEAD)" = 40bc2b1d06f84b6b4eec797f46e499a9a0304bb2
GIT_COMMITTER_NAME='Sandproof candidate assembly' GIT_COMMITTER_EMAIL='assembly@sandproof.invalid' \
  git -C "$child" -c core.hooksPath=/dev/null -c commit.gpgSign=false am \
    --committer-date-is-author-date "$PWD/$pkg/create-consumers-source-review.patch"
test "$(git -C "$child" rev-parse HEAD)" = a4eb8527e3ca2eb9eef52837ef238a18d03f5e94
(
  cd "$child"
  SANDPROOF_ACCEPTANCE_ROLE=native bash scripts/python-entry.sh -B - <<'PYTHON'
from pathlib import Path
from tools.proof_native_suite import load, trusted_checkout

root = Path.cwd()
trusted_checkout(root)
registered = load("create_sources", root / "verification/experiments/stage1-protocol/registered.py")
registered.prepare_create_sources(root)
PYTHON
  for component in create-load-capacity create-high-water; do
    bash scripts/python-entry.sh -B "verification/experiments/stage1-protocol/$component/native.py" \
      --output "../$component-native"
  done
)
```

每个组件在独立目录保存 `result.json` 和每个版本的实际编译、测试及 Clippy 日志。共七个 Rust 视图。两个原版和两个还原版各通过三项测试。容量错误版触发两项预期断言失败，高水位的错误种子和错误写入分别触发两项和一项。错误种子的 Clippy 日志还应包含登记的两项未使用变量诊断。正式原生与完整普通验收仍由 ning 在主控选定的提交执行。

## 复核来源登记

在持有工具的检出根目录执行以下命令。最后一个参数是待查候选的路径。

```bash
bash scripts/python-entry.sh -B "$pkg/unload_input_impact.py" ../coordinator-proof
```

报告核对候选身份和实际文件，在工具基线原默认登记的范围内比较同名来源。`direct` 列出已失配的清单、字段和输入，`dependent_inventory_inputs` 列出采纳清单后需重审的提供方引用，`provider_first` 给出提供方在前的顺序，`in_root_freeze` 列出根冻结内的受影响项。有直接失配时，命令输出完整 JSON 后退出 1。候选身份或物理输入不合时退出 2。[只读报告](unload_input_impact.py)

#1107 和 #1112 的证明候选及对应的 watch 候选可以导出单项补丁，供主控复核。补丁只更新 `digest-uses/inventory.json` 对 `registered.py` 的一项引用。以下命令以 #1112 为例，输出目录须尚不存在。

```bash
set -e
bash "$pkg/assemble-unload-candidate.sh" --through 1112 ../digest-proof
patch="$PWD/../digest-1112.patch"
bash scripts/python-entry.sh -B "$pkg/unload_input_impact.py" --digest-provider-patch ../digest-proof > "$patch"
git -C ../digest-proof apply --check "$patch"
git -C ../digest-proof apply --index "$patch"
```

要在 #1112 复建实际运行 `digest-uses` 的提交，在同一 shell 中继续。Git 身份和时间用于复现该试验提交。

```bash
(
  cd ../digest-proof
  export GIT_AUTHOR_NAME='Local development check' GIT_AUTHOR_EMAIL='local@localhost'
  export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
  export GIT_AUTHOR_DATE=2026-11-28T22:54:20Z GIT_COMMITTER_DATE=2026-11-28T22:54:20Z
  git -c core.hooksPath=/dev/null -c commit.gpgSign=false commit -qm 'Recheck digest provider on the fixed Unload candidate'
  test "$(git rev-parse HEAD)" = abd7b686bc1109d0ade235ad33657f7f754f11e1
)
```

该提交的正确版检查了 21 份 Lean 文件、35 项审计。`input-empty` 和 `tail-zero` 两个真实 Rust 错误版分别检查了 20 份文件、29 和 28 项审计，均在同一完整合同上到达反例。#1112 的 watch 候选与证明候选有四个测试相关文件不同。四次抽取各自编译的 185 份 Rust 输入及本组件提供方、模板和驱动均相同。watch 候选仅试装并检查了来源登记。

上述两个阶段试装补丁后，默认登记的下一处拒绝都是 `inbox-entry-validation` 对生产协调器 `lifecycle_intent.rs` 的来源登记。其余阶段导出补丁时退出 2。完整来源准入仍由主控协调，正式原生和网关实机验收交给 ning。

如果主控采纳 `inbox-load/inventory.json`，Create 组件还有三处 `providers` 引用须按顺序复核。先在 [create-load-capacity](../create-load-capacity/support.py) 核对 `inbox-load`，再在 [create-high-water](../create-high-water/support.py) 核对新采纳的 `create-load-capacity` 和同一份 `inbox-load`。这两个组件的原生及形式入口均调用各自的 `support.inventory()`。
