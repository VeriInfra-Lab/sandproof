# 恢复 Unload 回执的逐行来源

入口是 `full::continuation::ready_records`。当它返回三元组 `(q′, action, raw)`，可以从本次查询发出的同一游标出发，沿有限个实际 `next` 和成功回调，走到一条此前尚无匹配的行。该行的第一列解码为 `action`，第二列就是完整的 `raw`。实际工作请求的 `clone` 调用返回 `q′`。[入口定理](ReturnedCursorRow.lean.in)

单行的充要条件列在 `Matched`。命令比较接受，逻辑效果存在且当前尝试号相等，`action_record` 在同一 sources、World 与命名空间返回记录。第二列解码的回执对同一动作校验成功，结果为 `ObservedSuccess`，主机校验及来源比较均接受。其余输入相同，原本成功的一行在已存在匹配时精确返回 `CorruptStore`。[单行定理](ReturnedRow.lean.in)

## 适用输入

固定工具联合抽出实际 reader、work、完整行校验、scan、continued_row 和闭包。检查器将 reader 的 11 个声明与同提交 #1223 视图逐字比对，复核共享工作根，并将扫描及识别的 6 个声明与 #773 原生成体逐字比对。`ContinuedDriverActual` 导出本次生成函数，#773 的循环等价定理和 #1223 的入口定理在同一组类型上重新检查。V0 的五个多态 Option 定义取自已登记文件的原声明，单列导入以避免两个 WorkOutcome 生成同名实例。[检查器](check_rows.py)

输入从 SQL 迭代器返回的列值开始。SQLite 对真实数据库的读取由原提供者承担。Serde 解码、命令及来源比较、主机事实、动作行所有权和 clone 保留逐符号调用结果。实际哈希、VM、JSON 编解码正确性、日志持久化及 #1193 的动作匹配器整合分别验收。原生见证沿用 #773 的真实 SQLite 用例，涵盖尾部空白字节、重复有效行及后续列错误的先后。[原生用例](../../unload-continued-observation/native-tests.rs.in)

## 验收

在固定工具和共享证明锁下，先按 #1223 生成同一提交的 ready 视图，再在本目录运行 `python3 check_rows.py --ready <ready-work-outbox/capture> --tools <固定工具> --packages <固定依赖> --lean-mcp <规定服务> --output <新目录>`。检查器重新抽取并核对源码归档、LLBC、原生映射、四个生成模块，执行全部物理文件的 Lake、规定服务和依赖审计。候选公共登记接在 #1223 的增量后，主控统一应用。ning 负责普通、共享原生和整套验收。
