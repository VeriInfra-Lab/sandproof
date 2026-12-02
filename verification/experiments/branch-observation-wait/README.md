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

## 等待、取消及一次派发边界

`check_call_sites.py` 核对实际原函数、锁内比较和拒绝的前后位置，确认本次等待内只有
原请求持额的阻塞授权检查，原 relay 或正文消费在授权循环外，取得许可后的旧 gate 重试
仍要求同一 watch，且不再次开启观察等待。记录的是实际源码接线核对，未将文本检查当成
一般控制流证明。原 mTLS/SQLite 重开回归在上述生产候选通过，覆盖关支、期限、Observe
之后一个原端口 relay 和旧身份拒绝。该回归使用空命令正文。

`Waiting.lean` 的步进条件为授权循环内不会派发、只有同一未过时已观察的路线可以产出许可、
已取消或已发送状态没有后续开始边。由这些条件可推出等待阶段零派发、取消无迟到派发、
至多一次发送。已取得许可后的 B3 watch 或一次已经移交给原 reaper 的启动仍按原合同负责。
组合审计导入原 Revocation 的取消等待、后台 Task 仍持额定理。其原实例为已有 B1 池，
新 RequestLease 与这个输入的历史对应仍需证明。DataDrain 的读体和物理退出合同原样，
本切片不从计数或 Drop 导出退出许可。

固定 Charon 从原生产 `sandproof-host-service::data_gateway::gate_wait::authorize_data`
实际入口探查，拒绝 Rust coroutine 类型和函数体，退出 101。未升级工具、未改用复制的
异步生产算法。最小后续是提取真实 pre-dispatch 决策边界，由同步判断消费
实际 join 结果、初授权标志和同一已绑定的绝对截止，区分 wait、refuse、grant。在固定
工具下对实际 Rust 定义证明转换和错误版，再以 B1/B3 的显式条件及确定性原生故障注入
连接外层 owner、超时、取消和结果的弃置，确保阻塞任务仍持原额度至真实退出。另需动态证明
同一真实非空 Process/Start 正文的转发和物理收尾。当前未认领完整 wait/dispatch 对应。

## 独立复现

在项目固定 Linux 工具上，以经主控批准的证据目录运行。使用原 proof 环境的
`SANDPROOF_PROOF_TOOL_ROOT`、`SANDPROOF_STAGE1_STORAGE_ROOT`、`SANDPROOF_PROOF_RUNTIME_ROOT`、
`SANDPROOF_DEV_LAKE_CACHE`、`SANDPROOF_DEV_LAKE_LIMIT_MIB`、`SANDPROOF_FORMAL_PACKAGES`。
`SANDPROOF_BRANCH_WAIT_MCP_ENV` 指向已经安装的标准客户端环境，
`SANDPROOF_BRANCH_WAIT_LOCK` 指向已有 scoped 手动锁。保留原 PATH、Rust/Elan 和固定包。
提供两个尚不存在、独立的私有绝对输出目录。每个命令只使用原手动锁。

```bash
proof_component=verification/experiments/branch-observation-wait
bash "$proof_component/run-extract.sh" "$NEW_EXTRACT_OUTPUT"
bash "$proof_component/materialize-lean.sh" "$NEW_LEAN_OUTPUT"
/usr/bin/python3.12 -B "$proof_component/check_call_sites.py" .
```

原 `lake` 内核和实际标准 Lean 服务分别检查生成体、条件模型和同一错误合同。
每次输出保留两个真实 LLBC、实际生成物、同一原生正反断言、独立内核审计和标准服务指纹。
生产实际回归与实际 async Charon 失败由主控交接的原宁上凭据分别绑定。本包不改公共冻结
输入或 Stage1 晋升清单，不代替完整原生封口或 KVM。
