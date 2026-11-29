# Ready 基础快照的就绪分类

固定 Charon/Aeneas 在同一份输出中保留 `base_snapshot`、它直接调用的 `base_snapshot_readiness`，以及分类器查询的 `Session::current_execution_origin`。原选择循环的入口、循环体和循环函数共用同一 Rust 定义编号。抽取检查核对三个 Lean 声明的名称、角色、来源和两条实际调用边。原基础读取的共有声明逐项比对；新增闭包、寿命结构、分类器和原父函数来自原生成文件。

`classifier_contract` 给出任意已解码输入的完整值对应。会话有拒绝原因时返回它；否则有三种情况返回 `Pending(NoLocalMapping)`。

- 两个完整 intent 相等，包括操作及其参数。
- 当前操作为 Renew，原 Create 或 Resume 的目标代等于 Renew 的代，记录中存在已应用的期限，而且 native 寿命的期限与它相等。
- 条目已保存 Unload 解析，且同一会话从后往前选出的最后一个 Create 或 Resume 的完整 intent 等于所请求的 intent。

其余输入返回 `NotCurrent`。`source_origin` 将分类器实际调用的逆序扫描接到现有的 `OriginSelection.selection` 规格。`same_reader` 证明，在相同的其余读取接口上，安装实际分类器的既有基础读取与本次透明父读取给出相同结果。`successful_fill_decision` 从一次父调用成功反推出传给同一填充步骤的基础候选及其就绪值，并保留所请求和当前的完整 intent。

输入、历史和 native 行从已解码值开始。比较复用原 Rust 全文相等、IncarnationId 相等、Option 及 Vec 合同。收件装载、身份、事务与填充沿用 #1152 的具名接口。独立认证来源、SQL 隔离和任意填充后的字段仍由相应模块提供。

## 可复验的分类输入

`ReadyClassifierWitnesses` 复用现有完整 Create、Unload 和 Renew 值以及同一会话历史。它在原分类器上逐项证明以下结果。

| 已解码输入 | 原分类结果 |
| --- | --- |
| 完整请求相等，保存容量拒绝 | 返回容量拒绝 |
| 同一完整请求，未保存拒绝 | `Pending(NoLocalMapping)` |
| 同一代的 Renew，已应用期限与 native 期限均为 100 | `Pending(NoLocalMapping)` |
| 将已应用期限改为 99，或同时缺少两个期限 | `NotCurrent` |
| 已解析的 Unload，历史原 Create 完整匹配 | `Pending(NoLocalMapping)` |
| 同一接受版本，仅把请求键的序号改为 99 | `NotCurrent` |
| 较早 Create 完整匹配，后来又出现另一个键的 Create | `NotCurrent` |

`witness_current_rows` 逐组调用 #1152 的真实版本扫描，证明它从所给会话选出的正是分类器使用的条目。续期时，条目上已应用的期限也与该次历史一致。最后一组用两个同接受版本的 Create 检查逆序扫描，属于已解码输入域。

`Conforms` 直接使用 `classifier_contract` 的同一个 `decision`。`conforms_source` 证明原程序满足它。`rejects_wrong_result` 给出三个足以推翻该合同的具体返回。对任一错误版，还须从它自己的生成体取得相应返回，才能取得该版的形式反例。续期见证对任意给定的原生快照设置期限，宿主仍负责提供实际快照。会话历史从已解码值开始。

## 复验

在证明机的干净候选上使用工作流规定的工具、依赖和锁，每个输出子目录必须尚未创建。前两步生成 base 与 parent；最后一步生成外层事务读取和分类器，再检查整个 `ReadyClassifierWitnesses` 根。

```sh
link=verification/experiments/stage1-protocol/unload-parent-link
head=$(git rev-parse HEAD)
for mode in base-revision parent; do
  bash scripts/python-entry.sh -B "$link/capture.py" --mode "$mode" \
    --source-commit "$head" --lock "$FORMAL_LOCK" --output "$RUN/$mode" || exit 1
done
bash scripts/python-entry.sh -B "$link/ready-classifier/check_classifier.py" \
  --base "$RUN/base-revision" --parent "$RUN/parent" --lock "$FORMAL_LOCK" --output "$RUN/checked"
```

ning 可以从同一候选执行下列定向原生检查。每个变体搭建真实运行过的 Create，持久写入 Unload 并重开 SQLite；之后调用原 Rust 分类器，分别改变拒绝原因、续期字段或解析历史。直接修改内存中的输入是为了检验分类器的完整输入域，数据库装载并未证明这些组合都会由实际事务产生。

```sh
pkg=verification/experiments/stage1-protocol/unload-parent-link/ready-classifier
for variant in correct prefer-equality different-deadline version-only-origin; do
  bash scripts/python-entry.sh -B "$pkg/check_classifier_native.py" "$RUN/$variant" "$variant" || exit 1
done
```

主控在 #1152 的公共登记组合上先应用 [#1153 分类器登记](classifier-registration.patch)，再应用[见证登记增量](classifier-witness-registration.patch)，然后按最终集成树统一复验。已经登记 #1153 的组合只需应用第二份补丁。
