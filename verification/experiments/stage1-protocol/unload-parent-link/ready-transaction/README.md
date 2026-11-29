# Ready 候选读取事务

固定 Charon 直接从 Rust 的 `ControllerJournal::lifecycle_ready_candidate` 抽取。固定 Aeneas 将该方法和它直接调用的 `base_snapshot` 放入同一个文件。物化器逐段核对已有基础读取的所有生成声明，并将七个新增的 trait 声明与原 Unload 调用方比对。三个新增结构及完整父方法按生成原文接入 Lean。基础读取、操作和已有证明沿用 #1150 的实际类型。外部 lease 只作为字段传递。

`transaction_order` 对任意已解码 intent、认证上下文、时钟和外部调用结果展开原父方法。负时钟最先返回。不满足继续条件时，返回对应的 Rust 错误；SQL 错误按原转换包装。两个身份检查之间依次验证收件箱、读取基础快照、填充同一个事务的候选。最后一次身份检查通过后才提交。

`success_iff` 给出成功的充分必要条件，返回值等于填充调用交回的完整候选。`successful_fill_input` 把传给这次填充的值接到 #1150 的定理，得到原请求必须是 Create 或 Resume，以及基础候选的七个空字段。`base_first_error` 和 `fill_first_error` 分别在同一前缀成功后传播首错。`final_identity_error` 描述填充后续段的拒绝，`commit_error` 描述 SQL 提交拒绝。

形式接口 `JournalCalls` 逐项传入 World 读取、开启事务、身份检查、收件箱校验、填充和提交。相同参数的两次身份检查在这个值语义中取相同结果。连接级 SQLite 观察器可以单独拒绝第三次 `PRAGMA data_version`（包括 `world()` 内的一次），或拒绝提交，并核对 rollback、精确错误和连接已离开事务。SQL 隔离、任意输入的填充内容、真实授权、主机资源和网关行为各需提供方证据。

## 成功读取的来源

从一次父调用成功返回即可找到它实际使用的 World、事务、连接、收件箱、会话和条目。全文查找返回的第一个下标用于选会话。哪一份 intent 是当前请求，由该会话按自身当前版本从前往后扫描决定。`first_selected` 给出充分必要条件：返回的完整条目版本匹配，之前的所有条目版本均不同。`first_missing` 给出扫描返回空的充分必要条件。已载入并认证、全文查找命中、会话索引成功时，对于 Create 或 Resume，若没有当前版本，基础读取返回 `CorruptStore`。

`actual_parent_rows` 从真实父调用的成功返回恢复上述读取前缀。基础快照保留所请求的完整 intent 和选出的当前完整 intent，原 Rust Clone 的值方程同时适用于这两项。填充使用这一个基础快照、事务、命名空间、World 和时钟。快照内的本地映射、历史结果、native 修订号、读取水位和就绪值对应同一组读取；已有 native 行时包含原 SQL 查询和非负修订号。这些字段结论作用于传给填充的基础快照。收件读取、认证和查找均记录对应调用的返回值；独立认证来源和数据库耐久性仍由各自提供方承担。

`duplicate_version_witness` 将两个版本都为 2、操作不同的完整条目交换顺序，实际扫描返回值随之变化。这个见证检查原始切片上的辅助函数。有效数据库的正例则先持久写入 Create 和后来的 Unload，按 Create 全文命中历史条目，再从真实父调用取回 Unload 作为当前请求。

## 复验

在干净候选上，沿用项目的固定工具目录、包目录和共享证明锁。下列入口先生成同一提交的原 base 和 parent，然后重新抽取 outer，检查完整导入闭包中的真实文件和声明。每个输出目录均为新目录。

```sh
link=verification/experiments/stage1-protocol/unload-parent-link
pkg="$link/ready-transaction"
head=$(git rev-parse HEAD)
for mode in base-revision parent; do
  bash scripts/python-entry.sh -B "$link/capture.py" --mode "$mode" \
    --source-commit "$head" --lock "$FORMAL_LOCK" --output "$RUN/$mode" || exit 1
done
bash scripts/python-entry.sh -B "$pkg/check_outer.py" --base "$RUN/base-revision" \
  --parent "$RUN/parent" --lock "$FORMAL_LOCK" --output "$RUN/checked"
```

ning 可以从同一提交运行下面的定向原生入口。实际测试使用 SQLite 和已打开的受控应用。五个错误版各修改一个 Rust 决定，保留相同的六项测试；检查器要求编译成功、逐名运行，并在预定的断言位置失败。

```sh
pkg=verification/experiments/stage1-protocol/unload-parent-link/ready-transaction
for variant in correct return-base omit-final-identity ignore-commit use-hit-entry use-last-version; do
  bash scripts/python-entry.sh -B "$pkg/check_native.py" "$RUN/$variant" "$variant" || exit 1
done
```

主控在 #1150 已核对的公共登记组合上应用 [registration-candidate.patch](registration-candidate.patch)。该候选将既有 Ready 任务的 Lean 根接到父调用，加入外层原件回读、九个审计和四个原生变体。继续应用 [selection-registration.patch](selection-registration.patch) 接入成功选择证明及两项新增原生变体。合并同批其他证明时应根据实际工作树重算登记总数及冻结输入。单独运行本目录的定向检查只覆盖本包。
