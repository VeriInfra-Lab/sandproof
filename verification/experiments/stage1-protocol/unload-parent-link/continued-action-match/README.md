# 恢复 Unload 时所选动作的所属操作与尝试号

本包从已解码的来源行、动作和 World 开始。它复用[恢复出的 Seal](../continued-seal-owner/README.md)、V3 当前的二十根 CaptureCaller 和同一份有序表查找。

## 完整动作谓词

[同一合同](MatchedActionSpec.lean.in)将 Rust 的 `full::matches_action` 返回 `ok true` 刻画为以下四个条件同时成立。

1. 来源行含捕获。操作键使用本地绑定的沙箱和**捕获的操作号**。
2. 动作逻辑命令的沙箱等于这个键的沙箱。
3. 在传入的同一个 World 中，用动作的完整逻辑效果标识查到记录。记录的来源是这个操作键。
4. 该记录的当前尝试号等于动作命令上的尝试号。

[正常定理](MatchedActionProof.lean.in)量化任意已解码输入。它逐分支处理空捕获、沙箱不符、查无记录、所有者不符与尝试号不符，也处理子调用没有正常返回的情形。该谓词读取命令和逻辑记录，独立认证动作身份、持久收件以及宿主实际资源由各自的提供方建立。

具体见证沿用所选来源行和恢复身份使用的 World。Seal 属于 Pause 操作 2，逻辑记录的当前尝试号为 3。保留动作身份和整个逻辑命令，仅改变命令尝试号时，正常结果对所有尝试号都等于与 3 比较的结果。[真实错误程序](MatchedActionWrong.lean.in)在尝试号 4 时返回真，因而违反同一个完整合同。两页还共用同一份正常见证规格。

## 生成输入与表示

[抽取器](capture_action.py)对原 Rust 和仅移除当前尝试号检查的 Rust 分别执行固定 Charon 与 Aeneas。它回读命令、归档、LLBC 选项、内嵌源码、生成文件与映射，检查 `key`、`matches_action`、实际闭包和三个命令或 World 访问器。组装器逐字安装完整键函数、闭包类型、闭包实现、字典和谓词，核对访问器在两份生成视图中的声明。动作保留协议身份并以 SourceOrigin 的效果类型承载命令。行沿用现有收件记录值，World 与历史证明共用同一类型。

[字段证明](ActionOwnerFields.lean.in)量化效果来源和操作键。它复用操作键的完整相等定理，并将任意 Seal 的命令、沙箱、所属操作及尝试号落实到原生成函数。

## 复查

在 ning 的新源码归档内运行同一 SQLite 读者。准备器建立已接受 Unload 的映像，三个实际构建各自重开同一输入。原程序和还原程序通过，错误程序须运行到拒绝过期尝试号的断言并退出 101。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-action-match
python3 "$component/test_inputs.py"
python3 "$component/native.py" --archive-source "$fresh_archived_source" --output "$run/native"
```

在证明机共享锁内执行下列命令。`--seals` 和 `--caller` 分别使用前序 Seal 的完整形式回执和 #1176 的当前 CaptureCaller。正式入口按各自根的完整输入闭包运行 Lake、实际文件服务与依赖审计，再核对保存的回执。

```sh
python3 "$component/capture_action.py" --variant original --tools "$aeneas_root" --output "$run/original"
python3 "$component/capture_action.py" --variant ignore-current-attempt --tools "$aeneas_root" --output "$run/wrong"
python3 "$component/check_match.py" --seals "$recovered_seal_owner" --caller "$recovered_receipt_guard/comparison" \
  --native "$run/native" --original "$run/original" --wrong "$run/wrong" \
  --tools "$aeneas_root" --packages "$lake_packages" --lean-mcp "$lean_mcp" --output "$run/formal"
```

公共入口的顺序补丁见 [registration.patch](registration.patch)，应用顺序在 #1176 的候选登记之后。整行 `validate_record`、JSON 编码、事务、网关及 ning 的整套验收单独跟踪。
