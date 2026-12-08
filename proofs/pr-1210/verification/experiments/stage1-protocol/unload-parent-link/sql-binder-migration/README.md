# Unload 证明提供者的 SQL 参数绑定名称

这里给出两个提供者的组装器补丁，用于消除 #1193、#1209 共用输入上的四处 Lean `nameCheck` 告警。待上游采用。变更只涉及证明视图中绑定函数的 Lean 名。真实 Rust、原始 Charon/Aeneas 输出、SQL 文本、`@[rust_fun]` 查找字符串和 trait 字典的字段名沿用原件。

| 补丁与适用提交 | 组装时的变化 |
| --- | --- |
| [SQL 组合写入器补丁](row-composition.patch)，[#984 的组装器](https://github.com/VeriInfra-Lab/sandproof/commit/c887260527b5071fd78a68f3f8d84698fd0c9bd2) | 在正常及 `greatest-vacancy` 原始抽取通过现有准入后，为 `Tuple`、`ArrayT1`、`ArrayT4` 的 Lean 实现使用 `bindIn`，同步三个字典右侧与 SELECT、UPDATE 的展开证明。移除该库的 `weak.linter.style.nameCheck = false` 配置。 |
| [continued reader 补丁](ready-reader.patch)，[#1209 的消费入口](https://github.com/VeriInfra-Lab/sandproof/commit/819d77fb8bed3f4764a7462ffa91e48b5eb2786a) | #773 读取器的单参数适配器与字典右侧使用同一新名。独立组装器和 `continued-history/sources.py` 使用同一函数，依旧核对冻结清单、原始抽取和 `ready_records` 函数体。 |

## 复验

在上述两个提交的独立工作树分别运行 `git apply --check` 和 `git apply`。分别保留未应用和应用补丁的项目目录。在证明机按[证明工作流](../../../../../docs/proof-workflow.md)使用固定工具、独立构建目录和共享重锁。

1. 在 #984 工作树用 `unload-parent-link/source_row_sql_composition.py` 分别对 `core`、`greatest-vacancy` 运行 `--mode MODE --output DIR --tools AENEAS --lock LOCK`。再用同处的 `prepare_source_row_sql_composition.py` 运行 `--mode MODE --capture DIR --reference CORE --output PROJECT --lake-packages PACKAGES --lean-mcp MCP`。两版均在读取原始归档、编译回执、IR 和生成文件后组装。错误版使用真实 Rust 中的最大空槽选择。
2. 在 #1209 工作树用 `unload-continued-observation/materialize.py PROJECT` 组装读取器，运行 `unload-parent-link/continued-history/test_inputs.py`。将同目录 `sources.reader_files()` 的结果与独立组装的 21 份 Lean 文件逐份比对。
3. 用本目录的检查器比较每个根的原始及候选项目。它重新解析 Lake 本地导入闭包，核对变化文件与每个名字的出现次数，并把改名还原后逐字节比对原文。两个 #1209 根还需要同一归档的正常与 `local-key` 联合项目。[闭包比较](compare_views.py) · [联合入口与依赖](../continued-validated-question/README.md)

```sh
python3 compare_views.py SourceRowSqlComposition "$original_sql" "$candidate_sql"
python3 compare_views.py SourceRowSqlCompositionWrong "$original_greatest" "$candidate_greatest"
python3 compare_views.py ContinuedDriverCaller "$original_reader" "$candidate_reader"
python3 compare_views.py ValidatedQuestion "$original_joint" "$candidate_joint"
python3 compare_views.py ValidatedQuestionWrong "$original_joint" "$candidate_joint"
```

读取器闭包有 21 份输入，其中 2 份变化。SQL 正反闭包各有 22 份，其中各 3 份变化。联合正常根有 336 份，错误根有 338 份，各有 5 份变化，共涉及 14 处具名引用或声明。每个候选项目还须按原合同构建、对实际文件运行严格服务检查并核对依赖审计。

## 主控采用顺序

先验收两个提供者的正常和错误版，再沿导入顺序更新受影响的中间提供者及 #1193 的 `MatchedActionProof`（311 份）。在对应准确输入上重跑 #1209 的 `ValidatedQuestion` 和 `ValidatedQuestionWrong`。公共冻结、`stage1-protocol` 登记、覆盖记录以及 ning 的共享原生与整套验收随采用批次更新。#1208 已列出的事务源码差异继续由各自提供者核对。
