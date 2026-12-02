# 恢复 Unload 的行校验首错

本包从已解码的来源行和 World 开始。对有捕获的行，`work` 用本地沙箱和捕获的操作号查计划，再查询保存的 continuation。计划缺失返回 `CorruptStore`，计划没有捕获或没有保存的 continuation 都返回 `Ok(None)`。没有捕获的行通过 `validate_record`，父调用返回 `Ok(None)`。

当前缀找到计划和保存的 continuation，父调用原样返回整行校验的第一个业务错误。真实 `full_binding` 从来源请求读到 Destroy 时返回 `Conflict`。真实 `validate_record` 把所有先发生的 Full 绑定错误转换为 `CorruptStore`。因此对任意这样的 World 和记录，父调用返回 `CorruptStore`，没有观察请求值。该结论刻画返回值。构造成功的六个字段、授权、持久接受、JSON 字节、实际网关和 VM 具有各自的证明义务。

[共同规格](RowValidationSpec.lean.in)对两版使用同一行变换及两个全称合同。[原版](RowValidationProof.lean.in)证明错误转换和父调用的传播次序。[错误版](RowValidationWrong.lean.in)只删除 Rust 校验器中的 `map_err`，得到内层与父调用均返回 `Conflict` 的反例。[同一 SQLite 读者](probe.rs.in)从已接受 Unload 的数据库恢复一条真实记录，先验证它通过整行校验且父调用返回请求。随后复制该记录，仅把解码的请求操作改成 Destroy，保留原 World。三个编译版本各自重开同一份原始数据库映像，错误版必须实际运行到检查父调用返回码的断言。

## 抽取与边界

[固定抽取器](capture_row.py)从一个 Rust 归档同时展开父调用、整行校验器、Full 绑定、请求访问器、键和请求构造器。它核对归档与源码、LLBC 函数体、源位置、两版固定工具输出和编译日志。[组装器](joint_view.py)保留两份完整生成模块的声明及业务函数体。外部类型和逐符号调用是类型参数和函数参数。生成的字典显式绑定这些参数。Full 绑定的局部变量 `capture` 与 Rust 模块同名，两条局部 Lean 记号将生成代码中的限定名解析到该模块原来的常量。原始 Charon 和 Aeneas 输出保存在各自抽取目录。

`Prefix` 的两个读取由同一 World 的计划查询和该计划捕获的 continuation 访问器提供。证明量化读取结果和其他逐符号参数。Option、Try、Result 使用实际字典和已登记的标准库定义；执行字段相等、完成记录、材料编码等后续条件独立验收。此处不假设整行校验器或 Full 绑定的业务结论。

## 复跑

在 ning 的干净源码归档执行原生读者。

```sh
component=verification/experiments/stage1-protocol/unload-parent-link/continued-row-validation
python3 "$component/test_inputs.py"
python3 "$component/native.py" --archive-source "$fresh_archived_source" --output "$run/native"
```

在证明机的共享重锁内从同一提交抽取两版，使用原生回执核对输入，然后检查各自工程全体实际文件、内核依赖和服务回读。

```sh
for variant in original propagate-binding-error; do
  python3 "$component/capture_row.py" --variant "$variant" --tools "$aeneas_root" --output "$run/$variant"
done
python3 "$component/check_row.py" --native "$run/native" --original "$run/original" \
  --wrong "$run/propagate-binding-error" --tools "$aeneas_root" --packages "$lake_packages" \
  --lean-mcp "$lean_mcp" --output "$run/formal"
```

[公共登记候选](registration.patch)接在 #1193 的候选登记之后。ning 负责同批普通、原生与整套验收。
