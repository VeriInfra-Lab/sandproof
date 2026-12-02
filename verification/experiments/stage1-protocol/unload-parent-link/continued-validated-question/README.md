# 校验通过的 Unload 来源观察请求

`ValidatedQuestion.first_answer` 从已解码的来源行和一个 World 开始。给定历史恢复身份、读者选中的首个匹配行及其表示关系，定理找出真实调用所读的计划、保存的 continuation 和捕获。整行校验成功、原回执访问器读到保存的完整回执、当前 VM 匹配且同一 World 中存在对应沙箱时，父调用返回下表中的完整请求。[全称合同与实现](ValidatedQuestion.lean.in)

| 请求字段 | 读取位置 |
| --- | --- |
| identity | 恢复的沙箱与捕获操作号、计划 epoch 和 generation、保存的 VM |
| full | 同一行的捕获请求 |
| source | 同一行的来源观察要求 |
| end_receipt | 同一行读出的 End 回执，与保存的 continuation 相等 |
| network_policy | 该 World 中按恢复的沙箱键找到的策略 |
| file_policy | 同一沙箱记录的文件策略 |

`normal` 给出实际到达末端的 Lean 见证。它把计划代与来源行的 101 对齐，使用真实 Full 材料预留量 589830、已存 NoRequest End、有效 worker、归属该操作且 attempt 匹配的 Seal。历史恢复与行选择均有证明。校验器和回执访问器共享 End 调用提供者。整行校验在这个见证上执行到成功，编码器必须为完整捕获返回长度至多 131072 的字节。若编码器返回 JSON 错误，同一父调用传播该错误且没有请求值。原来计划代为 2 的示例在代数比较处返回 CorruptStore。[合法行](ValidationCandidate.lean.in) · [历史与选择](ValidationFirst.lean.in) · [校验与构造](JointRowConnected.lean.in) · [编码失败](JointRowEncoding.lean.in)

真实 Rust 对照版只在最后的构造调用把捕获操作号换成本地操作号。它仍返回请求。`wrong_answer` 求出完整的错误值，`rejects` 以同一个 `Contract` 否定该返回值。Lean 见证的两个操作号是 2 和 3。独立 Rust 原生探针从 SQLite 重开后的记录取实际操作号，检查完整回执、真实行校验及六个字段，最后检查恢复的操作号。正常、错误和还原版均须实际编译并运行。[形式反例](ValidatedQuestionWrong.lean.in) · [原生断言](probe.rs.in)

## 输入与验收

复用 #1193 的正常 matcher 闭包，以及 #1208 对同一归档的联合抽取。`capture_validator.py` 另外抽出完整行校验函数和四个回调。组装保留整个函数模块，逐符号接入已有的行、World、比较、材料及 End 证明。两种抽取的校验函数、回调和字典、键、已有绑定和构造器与各自提供者逐字节核对。两个完整父函数来自 #1165 的真实原版和 local-key 抽取。只导入回调需要的四个生成闭包类型。[抽取入口](capture_validator.py) · [组装与输入核对](check_question.py) · [固定输入](inputs.json)

材料预留使用 `bfa558fd` 的原版项目，End 预留使用 `678223a8` 的原版项目。只取两者合计十个具名 Lean 输入，核对提供者的 Rust 源码，并在本包闭包重新检查。两个目录均指向相应证明提供者输出的 `original-project`。[Full 材料预留](https://github.com/VeriInfra-Lab/sandproof/commit/bfa558fd79ea306c1fcd3ae704f9acdff030db3e) · [End 预留](https://github.com/VeriInfra-Lab/sandproof/commit/678223a83e761aee810e6e74523545407a7c0801)

在 ning 从同一候选归档运行 `python3 "$component/native.py" --archive-source "$source" --output "$run/native"`。证明机使用固定工具、独立构建目录与共享重锁执行下列入口。父批产物须来自同一批次和源码归档。`matcher` 指向 #1193 完整检查结果，`work_pair` 下有两个真实父调用抽取目录，`joint` 是 #1208 的正常联合抽取。

```sh
python3 "$component/test_inputs.py"
python3 "$component/capture_validator.py" --tools "$aeneas_root" --output "$run/validator"
python3 "$component/check_question.py" --matcher "$matcher" --joint "$joint" --validator "$run/validator" \
  --work "$work_pair" --native "$run/native" --material-project "$SANDPROOF_FULL_MATERIAL_RESERVATION_PROJECT" \
  --end-project "$SANDPROOF_SOURCE_END_RESERVATION_PROJECT" --tools "$aeneas_root" \
  --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/formal"
```

[公共登记候选](registration.patch) 接在 #1208 登记之后，复用同批 matcher、联合抽取与父调用对照。本证明把 JSON 编码的返回、End 见证的库调用与历史 World 数据作为明确输入。字节解码、实际认证、耐久事务、网关传输与资源事实仍由各自提供者负责。ning 负责普通、共享原生及整套验收。
