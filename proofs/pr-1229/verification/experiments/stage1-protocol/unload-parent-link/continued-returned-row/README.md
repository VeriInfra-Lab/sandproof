# 恢复 Unload 回执的逐行来源

入口是 `full::continuation::ready_records`。当它返回三元组 `(q′, action, raw)`，可以从本次查询发出的同一游标出发，沿有限个实际 `next` 和成功回调，走到一条此前尚无匹配的行。该行的第一列解码为 `action`，第二列就是完整的 `raw`。实际工作请求的 `clone` 调用返回 `q′`。[入口定理](ReturnedCursorRow.lean.in)

单行的充要条件列在 `Matched`。命令比较接受，逻辑效果存在且当前尝试号相等，`action_record` 在同一 sources、World 与命名空间返回记录。第二列解码的回执对同一动作校验成功，结果为 `ObservedSuccess`，主机校验及来源比较均接受。其余输入相同，原本成功的一行在已存在匹配时精确返回 `CorruptStore`。[单行定理](ReturnedRow.lean.in)

## 适用输入

固定工具联合抽出实际 reader、work、完整行校验、scan、continued_row 和闭包。检查器将 reader 的 11 个声明与同提交 #1223 视图逐字比对，复核共享工作根，并将扫描及识别的 6 个声明与 #773 原生成体逐字比对。`ContinuedDriverActual` 导出本次生成函数，#773 的循环等价定理和 #1223 的入口定理在同一组类型上重新检查。V0 的五个多态 Option 定义取自已登记文件的原声明，单列导入以避免两个 WorkOutcome 生成同名实例。[检查器](check_rows.py)

输入从 SQL 迭代器返回的列值开始。SQLite 对真实数据库的读取由原提供者承担。Serde 解码、命令及来源比较、主机事实、动作行所有权和 clone 保留逐符号调用结果。实际哈希、VM、JSON 编解码正确性、日志持久化及 #1193 的动作匹配器整合分别验收。原生见证沿用 #773 的真实 SQLite 用例，涵盖尾部空白字节、重复有效行及后续列错误的先后。[原生用例](../../unload-continued-observation/native-tests.rs.in)

## 验收

在固定工具和共享证明锁下，先按 #1223 生成同一提交的 ready 视图，再在本目录运行 `python3 check_rows.py --ready <ready-work-outbox/capture> --tools <固定工具> --packages <固定依赖> --lean-mcp <规定服务> --output <新目录>`。检查器重新抽取并核对源码归档、LLBC、原生映射、四个生成模块，执行全部物理文件的 Lake、规定服务和依赖审计。候选公共登记接在 #1223 的增量后，主控统一应用。ning 负责普通、共享原生和整套验收。

## 游标怎样结束

`Opened` 记录从恢复历史身份到签发查询为止的实际调用，保留原连接、World、工作问题和游标。给定这些读取，`reader_iff` 对任意正常返回给出充要条件。从空状态出发，游标先经过有限个实际成功回调，随后读到末尾，或在当前输入上由原 `continued_row` 首次返回错误。首错保留已有匹配，入口返回同一错误，后续行无需读取。读到末尾时，已有匹配返回整份证据，始终无匹配返回 `UnresolvedAction`。[扫描与入口定理](CursorOutcomes.lean.in)

`reader_error_iff` 区分空游标末尾与单行拒绝，这两条路径可以给出同名错误。`reader_duplicate` 接上单行的重复拒绝定理，先有匹配、再读到另一条本可接受的行，入口即返回 `CorruptStore`。查询签发前的失败按原 work 与 reader 前缀合同验收。发散和外部效果保留在 Aeneas Result 中。

原生对照在重开的同一 SQLite 日志连接上读取两组行。每组含两份原 Pause 回执行与同一条格式错误的动作。交换第二份回执行与坏行的次序，首错分别为 Json 和 CorruptStore，完整工作问题的构造次数分别为 2 和 3。[原生见证](../continued-work-receipt/guard.rs.in)

## 当前协议回执与返回行

`returned_identity` 从同一个已签发游标的实际返回推出三件事：动作的 `protocol_version` 为 1，第二列解码的回执与返回动作在全部九个身份字段上相等，已观察成功的证据经实际 `ResourceEvidence::resource` 返回该动作的完整资源。这里的 1 是 `WorkAction` 的协议版本；生命周期请求封套有自己的版本字段。[回执定理](CurrentReceipt.lean.in)

`validates_iff` 对任意解码后的动作和回执给出双向合同。动作版本、回执版本、完整身份依次检查。前三项通过后，成功观察、失败中的 partial 和未知结果的 last_observation 使用同一资源比较；缺少观察时直接接受。回调产生的效果或发散按原 Aeneas Result 保留。实际资源是否存在、证据是否来自主机、反序列化、事务持久性继续由各自提供者负责。

固定工具从同一 reader 入手，展开依赖 crate 的 12 个真实方法与闭包。旧 V0 生成体中 14 个函数、字典或常量声明与本次生成内容逐字相同；旧资源枚举含四种，当前含五种。新证明直接检查当前生成类型的 25 种比较组合与标识符相等性。String 与 Option 调用绑定到已有 V0 定义。Charon 对依赖 crate 记录源位置，归档的 Rust 和编译输入逐文件核对。[检查器](check_rows.py)

复现时先运行本页原游标检查，再用同一组参数和新的输出目录运行 `check_rows.py --receipt`。原生见证从重开的 SQLite 日志读取真实动作，再在内存中改变资源类型、观察和版本。五种资源的 25 对、三种首错以及四个部分或末次观察分支均检查实际返回值与 getter 次数。[Rust 见证](../continued-work-receipt/receipt-cases.rs.in)

## 返回请求中的来源进程

对同一 `ready_records` 成功返回，`returned_process` 给出接受行和签发游标：它从已解码动作读取命令，向同一证据的主机字典传入该命令及动作资源，返回的进程值与原工作问题和返回副本中的来源进程都相等。相等包括 PID、启动时钟和 boot ID。在指定的已解码动作、回执与命令下，如果该行的主机读取缺失或返回不同值，就不能从这行返回该三元组。[定理](ReturnedProcess.lean.in)

当前读者展开 `source()` 和三层真实 `clone`。只有返回的副本才要求保留来源进程，其他字段的复制依然可以产生效果或失败。检查器核对旧 SourceObservation 的进程结构和比较声明，并在新类型上原样检查原相等定理。String 的正常复制使用 A6-network-stdlib 的逐符号合同。实际进程的存在、来源证据的真实性与机器状态由宿主提供。[检查器](check_process.py)

先取得同一提交上上一节 `--receipt` 的 capture，再运行 `python3 check_process.py --parent <回执输出>/capture --tools <固定工具> --packages <固定依赖> --lean-mcp <规定服务> --output <新目录>`。原生见证在同一重开的日志上调用真实读者，固定其他接口，只改变测试提供者返回的进程。匹配值成功返回；缺失、单独改变 PID、启动时钟或 boot ID 时，真实读者返回 CorruptStore。[主机测试字典](../continued-work-receipt/process-cases.rs.in)

## 历史 ActivateVm 与跳过的行

`returned_activation` 将返回动作里的真实逻辑命令连到本次已签发查询的历史身份。构造器是 ActivateVm，沙箱、epoch、generation、VM 四项都相等。同一 World 在该逻辑标识上的实际读取返回记录，当前尝试号等于动作的尝试号。已接受回执的完整身份以及主机进程返回值继续来自同一行。[命令与入口定理](ReturnedActivation.lean.in)

第一列成功解码但命令不匹配时，`continued_row` 立即返回 Ok(None)。真实回调保留已有匹配、游标环境，继续扫描。此性质允许第二列是任意字节。构造器或四个字段的差异都适用。检查器重抽当前五个方法，将命令、EffectId 读取、两个标识符的比较及相关五个类型与原 #770 视图逐字核对。这里得到的是解码动作中的逻辑命令；实际派发、VM 状态和持久接受分别验收。

复现时在同一提交取得上一节的 process capture，再用 `check_process.py --activation --parent <进程输出>/capture` 和相同的工具、包、服务及新输出参数。真实 SQLite 组件先只读五条不同命令，再将原始匹配行放在两组不同命令之间；这些不同命令的回执列均不能解码。比较原字节及实际主机进程读取次数。[原生对照](../continued-work-receipt/activation-rows.rs.in)

## 返回问题的完整值

`returned_question` 从实际 reader 的成功值找到同一签发游标和接受行，返回的问题等于签发时的完整问题。等式同时覆盖历史身份、完整 Full、来源要求、结束回执、网络策略和文件策略。`row_iff` 对任意候选副本给出充要条件。满足同一行的匹配条件且之前尚无匹配时，只能返回原问题。[定理](ReturnedQuestion.lean.in)

在同一个 reader 根中展开 35 个本仓克隆方法，核对 46 个输入类型。与 restore-work 逐字核对 32 个方法体和 42 个类型声明。31 个方法沿用原克隆引理，来源进程沿用上一节的 `clone_process`。历史身份及结束回执的实际 Copy 克隆直接返回原值。网络规则及可写盘向量使用原元素字典和 V0 的有限 Vec 引理，字符串使用登记的正常值合同。摘要按值传递，编码、分配资源、主机事实和事务持久性分别验收。[克隆提供者](question_clone.py) · [原 restore-work 证明](../../restore-work/RestoreWorkCloning.lean.in)

取同一提交的激活命令 capture，用 `check_process.py --question --parent <激活输出>/capture` 和相同的工具、包、服务与新输出参数重抽并检查。真实 SQLite 对照把 reader 返回的问题与同一来源行、同一 World 的实际 work 返回逐值比较，再分别变动六个字段，每次均与返回值不同。既有 End 错误版在复制前由 work 拒绝。[原生见证](../continued-work-receipt/question-cases.rs.in)
