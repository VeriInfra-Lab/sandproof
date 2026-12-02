# 标准整根来宾的离线构建

标准整根来宾使用 `training-whole-root-v1`、普通 OverlayFS、冻结复制与固定 CRIU。每次构建从精确 Git 提交和已封存的材料开始，输出独立镜像、工具清单及产品收据。源码构建和实机准入各有自己的回执。宿主资源分配与收尾沿用 [CI 运行环境](ci.md#stage1-手动分阶段验收)。

## 输入

| 材料 | 一并保存的身份 |
| --- | --- |
| 来宾源码和构建入口 | 干净 checkout 的 commit、tree、原构建命令。相关源码在 `tools/hot_fanout/`，程序入口为 [`build_workspace_product_guest.py`](../tools/build_workspace_product_guest.py)。 |
| CRIU seed 和原 envd 基础盘 | seed 的 `receipt.json`、`rootfs.ext4`，原只读 envd ext4；从原收据核对其长度和摘要。seed 制备使用 [`build_workspace_checkpoint_guest.py`](../tools/build_workspace_checkpoint_guest.py)、[原型锁](../references/checkpoint-guest.json)与 [CRIU 4.1.1 锁](../references/checkpoint-guest-lane8-criu411.json)。保留固定源归档、构建配方和 loader/库的原收据。 |
| MEMCG 内核和模块 | 同一次构建的 `kernel-receipt.json`、`kernel` 和 `modules/` 下的 `vsock.ko`、`vmw_vsock_virtio_transport_common.ko`、`vmw_vsock_virtio_transport.ko`。保留 Linux 源版本与归档摘要、原/有效配置和实际构建工具回执。 |
| Noble 模板及离线包 | Canonical Noble Minimal 的已核验原件、根分区提取/注入收据及 `noble-root.ext4`；APT 包清单及四件原始 `.deb`（jq、libjq1、libonig5、tree）。保留签名索引快照与原始包的核验收据。 |
| Linux amd64 构建工具 | Python 3.12/3.13 的实际版本和摘要，`debugfs`、`e2fsck` 及原构建使用的 e2fsprogs。留存 `E2FSPROGS_FAKE_TIME`、locale、时区及输入清单。 |

将 Git 之外的材料和来源收据交受控资产库保留。发布交接附上逐件的长度、SHA-256 和资产定位。内核、seed 和 Noble 模板可沿各自原配方预制。当受控资产库只交付已制备的 ELF、模块或磁盘时，下面的入口验证并组装这些字节，从原始源码重新制备各资产须另有其原构建输入及回执。

上游 DeltaBox 的 `root_sandbox.py` 固定于 `1054de552758229f34daebd34f696da0d56e7919`，SHA-256 `30654a5c08c81a93101a3d53cc78d2d4d2b6709d4c365a283af2308ad11f59f2`。整根根视图和挂载方案借鉴该实现，当前构建从本仓受保护适配器生成 ZIP，并随 ZIP 保留 MIT 许可。 [固定上游源](https://github.com/delta-box/delta-box-ae/blob/1054de552758229f34daebd34f696da0d56e7919/backends/deltabox/gsd/root_sandbox.py) · [仓库许可副本](../tools/hot_fanout/DELTABOX-LICENSE)

## 组装

在干净的候选 checkout 运行。环境中的路径和摘要取自同一份已核验交接。`SANDPROOF_BUILD_INPUTS` 是按实际位置准备的 `sha256sum` 清单，`SANDPROOF_OUTPUT` 是 checkout 外的新目录。此例使用整根隔离验收的 1,536 MiB 根层和 64 MiB 进程卷。

默认 B-only 启动保留 Save 和历史 B Fork 的来宾处理器。整机冻结与恢复名单只在独立 Stage C 试验中通过 `--isolated-bc --isolated-whole-vm` 启用，并在收据记录 `isolated_whole_vm: true`。宿主的公开 Restore 和条件 Close 则依赖各自的受保护登记。

```sh
set -eu
umask 077
export TZ=UTC LC_ALL=C SANDPROOF_PYTHON
export E2FSPROGS_FAKE_TIME
test -n "$SANDPROOF_PYTHON" && test -n "$E2FSPROGS_FAKE_TIME"
test ! -e "$SANDPROOF_OUTPUT"
test -z "$(git status --porcelain)"
git rev-parse HEAD 'HEAD^{tree}'
sha256sum --check "$SANDPROOF_BUILD_INPUTS"

bash scripts/python-entry.sh tools/build_workspace_product_guest.py \
  --seed "$SANDPROOF_SEED" --seed-receipt-sha256 "$SANDPROOF_SEED_SHA256" \
  --lower "$SANDPROOF_ENVD_IMAGE" --modules "$SANDPROOF_KERNEL_DIR/modules" \
  --kernel-candidate-receipt "$SANDPROOF_KERNEL_DIR/kernel-receipt.json" \
  --kernel-candidate-receipt-sha256 "$SANDPROOF_KERNEL_RECEIPT_SHA256" \
  --whole-root-template "$SANDPROOF_NOBLE_ROOT" \
  --whole-root-template-sha256 "$SANDPROOF_NOBLE_SHA256" \
  --whole-root-offline-manifest "$SANDPROOF_DEB_MANIFEST" \
  --whole-root-offline-sha256 "$SANDPROOF_DEB_MANIFEST_SHA256" \
  --whole-root-offline-debs "$SANDPROOF_DEB_DIR" \
  --output "$SANDPROOF_OUTPUT" --template-id wholecheckpoint \
  --revision "$SANDPROOF_GUEST_REVISION" --checkpoint workspace-start \
  --isolated-bc --isolated-restore-resources --isolated-whole-root \
  --whole-root-volume-mib 1536 --max-branches 4 --max-batches 8 \
  --vcpus 2 --memory-mib 2048 --host-memory-mib 3072

/usr/sbin/e2fsck -fn "$SANDPROOF_OUTPUT/rootfs.ext4"
sha256sum "$SANDPROOF_OUTPUT/kernel" "$SANDPROOF_OUTPUT/rootfs.ext4" \
  "$SANDPROOF_OUTPUT/tools-manifest.json" "$SANDPROOF_OUTPUT/receipt.json"
```

## 核对与复用

离线读回实际根盘中的 `checkpoint.pyz`，逐成员核对 Git 内容、MIT 许可和生成的入口，核对 `historical_fork`、`require_deltafs` 和 `whole_vm` 的实际取值。检查内层只读根盘、预置 `.deb`、原版 envd、systemd 依赖及 `workspace.json` 的 scope。独立构建比较 kernel、rootfs 和工具清单的实际摘要。归一化比较收据时换算 kernel/rootfs 的放置路径，并同步重算派生 `descriptor_digest`。登记使用实际放置路径及受保护的 SDK 启动配置。受控启动读取该物理回执及具体宿主配置。

下列定向组件可按精确输入复用。复核四项测试源、其 fixture、传递导入、Python 入口与实际解释器、原命令、原日志和结果清单。镜像读回还须核对组装入口及其模板、工具和材料输入。

```sh
bash scripts/python-entry.sh -m unittest -v \
  tools.tests.test_checkpoint_guest tools.tests.test_checkpoint_restore \
  tools.tests.test_checkpoint_restore_product tools.tests.test_checkpoint_fork \
  tools.tests.test_workspace_startup
```

实际公开 Save/Fork、宿主 mTLS、材料接管和清退仍由原 [系统验收清单](testing-plan.md) 的同一物理组合签收。
