# 历史分支首次授权的实际同步守卫

这是 #1184 的隔离实现对应切片。生产基线为 #1201 的合成后继
`e7b4351b9e66e92a397a016650901f12896d1f08`，树 `fb32b0e5cdcda57d712d97f5a06fe0a9e2b393a0`。
生产候选 `1ec391fb28b28fbd94fce464fe4570bbb0143fed`，树
`bdcf66fd46785f671840a82c9e94acf06732eb9c`。这条实际 #1201 路径与精确的 v6 实机
候选分别保留。尚未合入的原地 Restore ingress fence 不在该候选对应中。

## 实际抽取与反例

`extract.rs` 通过原路径引用生产 `observation_guard.rs`，再调用真正的生产谓词。
实际调用点以原管理锁、原 journal 路由和工作时钟为先决条件，传入请求身份、中心上下文、
DataKind、完整 native parent 和端口的实际相等判断。完整 parent 内的派生相等包含原节点、
owner、sandbox、VM、generation。后续凭据仍用原 `same_secret`，且仅在这些元数据同一后检查。
重构只把无副作用的元数据比较传给同步谓词，身份和凭据不进入输出。凭据字节比较、时间、
SQLite、已验证 listener 观察的来源属于调用者义务。两版实际生成体均未手改。

守卫检查覆盖完整五位布尔输入域，对真实 Aeneas 生成体给出精确接受等价。错误 Rust 在私有副本
删除完整 native parent 比较，编译成功后由同一个原生断言退出 101。错误版生成体可接受
其它四项都匹配、唯独 native parent 不匹配的输入。Lean 以具体反例否定错误版的同一合同。
该结论关闭了真实同步的同一原父执行／代次比较子义务。它不推出生成布尔观察来自正确 journal。

## 实际授权完成决策

`gate_wait::authorize_data` 把真实阻塞授权的 join 结果和绝对截止采样传入
生产 `pre_dispatch::decide`。只有初授权允许等待观察。后续等待须返回原来同一个
观察对象，比较基于 `Arc::ptr_eq`。返回资格之前，中心在原管理锁内比较该观察记录
与真实当前持久路由和凭据，且要求当前已观察、未撤销的 pin。同步决策拒绝到期的
资格，但不改变原应用错误和 JoinError 的分类。此切片承接 `1ec391fb` 的真实中心守卫。

`extract_transition.rs` 直接加载生产文件。固定 Charon/Aeneas 输出保留真实
泛型枚举和 `decide`，证明直接针对生成的函数和载荷，不只依据测试包装的数字投影。
`Transition.lean` 证明及时返回才可取得资格、等待保留原观察、故障无资格，并将
生成的中心守卫和取得资格接到原条件模型的零派发步。移除截止比较的私有错误版
可错误接受迟到资格，移除原观察比较的错误版可错误接受替代观察。原生断言和 Lean
具体输入分别拒绝这两种扩张。`Waiting.lean` 的已取消、已派发及全串至多一个
转发结论继续依赖真实调用点接线条件。

## 取消、工作退出及一次派发的接线

`check_call_sites.py` 核对实际 join 到同步决定、原管理锁内复核、`RequestLease`
的闭包所有权、正文准备与唯一的转发入口。已取得资格后，只有明确的 pre-spawn
`DataGateBusy` 能进入原重试路径，且要求原目标、凭据与同一撤销 watch。`Busy`、
未知结果和已启动的中继不触发重试。源锚和文件摘要用于人工复核，覆盖 Tokio
固定登记接口上的这条路径。

新的三臂 Rust 组件从真实 SQLite 分支获得原观察对象，由阻塞 worker 等待明确放行。
取消和到期两臂中，HTTP 等待已经结束，原普通额度仍被阻塞检查持有。主线程建立真实
同一观察后，让该 worker 实际取得迟到资格并退出。额度此后可重取，未读取正文或
启动中继。第三臂在原截止前放行，同一非空 HTTP 正文由受控中继子进程读回一次，
宿主管理锁下核对原路由。原独立 mTLS/SQLite 重开测试仍负责真实公开接线，
包括原操作、错代、撤销、期限与 Observe 后单中继，正文为空。

组合审计复用 Task/Revocation 的原取消等待与后台 Task 持额结论。实际请求额度的
同一 owner 来自 Rust 闭包和原生故障点。DataDrain 的物理收尾条件仍独立。
固定 Charon 对真实外层 `gate_wait::authorize_data` 报不支持 coroutine
（原证据 `lane7-branch-wait-call.OeBdF2TF`，退出 101）。本次将真实同步决策
单独抽取，外层仍以有版本的 Tokio 边界和运行证据接线。未认领一般异步调度、
实际来宾执行、完整 SDK 或整套发布证明。

## 独立复现

在项目固定 Linux 工具上，以经主控批准的证据目录运行。使用原 proof 环境的
`SANDPROOF_PROOF_TOOL_ROOT`、`SANDPROOF_STAGE1_STORAGE_ROOT`、`SANDPROOF_PROOF_RUNTIME_ROOT`、
`SANDPROOF_DEV_LAKE_CACHE`、`SANDPROOF_DEV_LAKE_LIMIT_MIB`、`SANDPROOF_FORMAL_PACKAGES`。
`SANDPROOF_BRANCH_WAIT_MCP_ENV` 指向已经安装的标准客户端环境，
`SANDPROOF_BRANCH_WAIT_LOCK` 指向已有 scoped 手动锁。保留原 PATH、Rust/Elan 和固定包。
提供尚不存在、各自独立的私有绝对输出目录。每个命令只使用原手动锁。

```bash
proof_component=verification/experiments/branch-observation-wait
bash "$proof_component/run-extract.sh" "$NEW_EXTRACT_OUTPUT"
bash "$proof_component/run-transition-extract.sh" "$NEW_TRANSITION_OUTPUT"
bash "$proof_component/materialize-lean.sh" "$NEW_LEAN_OUTPUT"
/usr/bin/python3.12 -B "$proof_component/check_call_sites.py" .
```

原 `lake` 内核和实际标准 Lean 服务分别检查生成体、条件模型和同一错误合同。
分别保留真实 LLBC、实际生成物、原生正反断言、独立内核审计和标准服务指纹。
生产实际回归与实际 async Charon 失败由主控交接的原宁上凭据分别绑定。本包不改公共冻结
输入或 Stage1 晋升清单，不代替完整原生封口或 KVM。
