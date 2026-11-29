# Ready 候选读取事务

固定 Charon 直接从 Rust 的 `ControllerJournal::lifecycle_ready_candidate` 抽取。固定 Aeneas 将该方法和它直接调用的 `base_snapshot` 放入同一个文件。物化器逐段核对已有基础读取的所有生成声明，并将七个新增的 trait 声明与原 Unload 调用方比对。三个新增结构及完整父方法按生成原文接入 Lean。基础读取、操作和已有证明沿用 #1150 的实际类型。外部 lease 只作为字段传递。

`transaction_order` 对任意已解码 intent、认证上下文、时钟和外部调用结果展开原父方法。负时钟最先返回。不满足继续条件时，返回对应的 Rust 错误；SQL 错误按原转换包装。两个身份检查之间依次验证收件箱、读取基础快照、填充同一个事务的候选。最后一次身份检查通过后才提交。

`success_iff` 给出成功的充分必要条件，返回值等于填充调用交回的完整候选。`successful_fill_input` 把传给这次填充的值接到 #1150 的定理，得到原请求必须是 Create 或 Resume，以及基础候选的七个空字段。`base_first_error` 和 `fill_first_error` 分别在同一前缀成功后传播首错。`final_identity_error` 描述填充后续段的拒绝，`commit_error` 描述 SQL 提交拒绝。

形式接口 `JournalCalls` 逐项传入 World 读取、开启事务、身份检查、收件箱校验、填充和提交。相同参数的两次身份检查在这个值语义中取相同结果。连接级 SQLite 观察器可以单独拒绝第三次 `PRAGMA data_version`（包括 `world()` 内的一次），或拒绝提交，并核对 rollback、精确错误和连接已离开事务。SQL 隔离、任意输入的填充内容、真实授权、主机资源和网关行为各需提供方证据。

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

ning 可以从同一提交运行下面的定向原生入口。实际测试使用 SQLite 和已打开的受控应用。三个错误版各修改原 Rust 方法中的一个决定，保留相同的四项断言；检查器要求编译成功、逐名运行，并在预定的断言位置失败。

```sh
pkg=verification/experiments/stage1-protocol/unload-parent-link/ready-transaction
for variant in correct return-base omit-final-identity ignore-commit; do
  bash scripts/python-entry.sh -B "$pkg/check_native.py" "$RUN/$variant" "$variant" || exit 1
done
```

主控在 #1150 已核对的公共登记组合上应用 [registration-candidate.patch](registration-candidate.patch)。该候选将既有 Ready 任务的 Lean 根接到父调用，加入外层原件回读、九个审计和四个原生变体。合并同批其他证明时应根据实际工作树重算登记总数及冻结输入。单独运行本目录的定向检查只覆盖本包。
