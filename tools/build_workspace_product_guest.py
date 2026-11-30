#!/usr/bin/env python3
"""Assemble the protected 770 system service into a pinned workspace guest."""

import argparse
import hashlib
import json
from pathlib import Path
import sys
import tempfile

if __package__:
    from .build_base_guest import debugfs, digest, safe_path, verified_copy
    from .build_hot_fanout_guest import LINK, PLATFORM, SERVICE, START, UNIT, WORKLOAD, artifact, put_file
    from .build_workspace_checkpoint_guest import INSTALL, LANE8_LOCK, LOCK, _command, _payload
    from .hot_fanout.checkpoint import SHA256
    from .hot_fanout.control import identifier
else:
    from build_base_guest import debugfs, digest, safe_path, verified_copy
    from build_hot_fanout_guest import LINK, PLATFORM, SERVICE, START, UNIT, WORKLOAD, artifact, put_file
    from build_workspace_checkpoint_guest import INSTALL, LANE8_LOCK, LOCK, _command, _payload
    from hot_fanout.checkpoint import SHA256
    from hot_fanout.control import identifier

MODULES = {
    "vsock.ko": "076032c9992e4ad362f3a0ce0718140e8853cd8f7fac1d97ad5cd64980fa033f",
    "vmw_vsock_virtio_transport_common.ko": "d1da2f91d978cff45ab9431a2d26a8a67fa27fa52d4187e945a748b54d6c95a2",
    "vmw_vsock_virtio_transport.ko": "5a8d99fb444bc1573f885e4cc2fccaab25403c5172e75fa7bbac02bab88ae6c4",
}
MEMCG_PROFILE = "linux-v6.8-stable-memcg"
MEMCG_RELEASE = "6.8.0-sandproof-memcg"
MEMCG_BOOT_ARGS = "console=ttyS0 reboot=k panic=1 pci=off acpi=off"
LINUX_SOURCE = {
    "commit": "e8f897f4afef0031fe618a8e94127a0934896aba",
    "sha256": "c969dea4e8bb6be991bbf7c010ba0e0a5643a3a8d8fb0a2aaa053406f1e965f3",
}
ORIGINAL_CONFIG = "a030e626590ce76e4c06c8a31a468c0c5f62b257cc07479031b8c5f03b04c916"
DROP_IN = "/etc/systemd/system/sandproof-envd.service.d"
ENVD_GATE = """[Service]
ExecStart=
ExecStart=/usr/local/bin/envd -verbose -no-cgroups
ProtectControlGroups=yes
"""
PRODUCT_CONFIG = "/etc/sandproof-checkpoint"
PROJECT = Path(__file__).resolve().parents[1]
GATE_A_PROFILE = PROJECT / "references/checkpoint-gate-a-profile.json"
GATE_A_WORKER_SHA256 = "79fa61847f92f9099c1c5b710144ac068b77d64793f9d5a15ff8d01bb479238b"
NESTED = "/work/checkpoint-probe-" + "b" * 32
WORKER_UNIT = "/etc/systemd/system/sandproof-checkpoint-worker.service"
WORKER_SERVICE = f"""[Unit]
Description=Sandproof isolated gate A checkpoint workload
After=sandproof-envd.service

[Service]
Type=simple
User=ubuntu
Group=ubuntu
WorkingDirectory=/work
ExecStart=/usr/bin/python3 -I -B {INSTALL}/gate-a-worker.py {NESTED} 0
Restart=no
StandardInput=null
StandardOutput=null
StandardError=null
"""


def _isolated_gate_a(disk, scratch, *, historical=False, restore_resources=False):
    account = [row.split(":") for row in debugfs(disk, "cat /etc/passwd").splitlines()
               if row.startswith("ubuntu:")]
    if len(account) != 1 or account[0][2:4] != ["1000", "1000"]:
        raise ValueError("original Ubuntu workspace account does not match")
    for where in ("/work", NESTED):
        if "Inode:" in debugfs(disk, f"stat {where}"):
            raise ValueError("isolated workspace path already exists")
        debugfs(disk, f"mkdir {where}", writable=True)
    for key, value in (("uid", "1000"), ("gid", "1000"), ("mode", "0040700")):
        debugfs(disk, f"set_inode_field {NESTED} {key} {value}", writable=True)
    info = debugfs(disk, f"stat {NESTED}")
    if "Mode:  0700" not in info or "User:  1000" not in info or "Group:  1000" not in info:
        raise ValueError("isolated workspace directory ownership differs")
    for name, data in (("marker", "twelve"), ("cursor", "abcdefghijklmnopqrstuvwxyz0123456789")):
        local = scratch / name
        local.write_text(data, encoding="ascii")
        path = f"{NESTED}/{name}"
        put_file(disk, local, path, 0o644)
        for key in ("uid", "gid"):
            debugfs(disk, f"set_inode_field {path} {key} 1000", writable=True)
        info = debugfs(disk, f"stat {path}")
        if "User:  1000" not in info or "Group:  1000" not in info:
            raise ValueError("original workload file ownership differs")
    unit = scratch / "gate-a-unit"
    unit.write_text(WORKER_SERVICE)
    modules = PROJECT / "tools/hot_fanout"
    worker = modules / "gate_a_worker.py"
    if digest(worker) != GATE_A_WORKER_SHA256:
        raise ValueError("original nested workload has changed")
    profile = GATE_A_PROFILE
    if historical:
        config = json.loads(GATE_A_PROFILE.read_bytes())
        config.update(max_plans=64, max_bytes=1024**3)
        if restore_resources:
            config["restore_resources"] = {"pool_memory_bytes": 512 * 1024**2,
                                           "candidate_memory_bytes": 256 * 1024**2,
                                           "disk_bytes": 256 * 1024**2}
        profile = scratch / "isolated-bc.json"
        profile.write_text(json.dumps(config, indent=2) + "\n")
    return [(profile, PRODUCT_CONFIG + "/workspace.json", 0o400),
            (worker, f"{INSTALL}/gate-a-worker.py", 0o444),
            (modules / "gate_a_health.py", f"{INSTALL}/gate-a-health", 0o500),
            (unit, WORKER_UNIT, 0o444)]


def _kernel_candidate(args):
    path = args.kernel_candidate_receipt
    if path is None and args.kernel_candidate_receipt_sha256 is None and not args.isolated_restore_resources:
        return None
    if (path is None or not args.kernel_candidate_receipt_sha256 or not (args.isolated_gate_a or args.isolated_bc)
            or (args.isolated_restore_resources and (not args.isolated_bc or args.memory_mib < 2048))
            or path.parent.resolve() != args.modules.resolve().parent):
        raise ValueError("a bounded isolated kernel trial requires its paired kernel and module receipts")
    with path.open("rb") as stream:
        raw = stream.read(16385)
    if len(raw) > 16384 or hashlib.sha256(raw).hexdigest() != args.kernel_candidate_receipt_sha256:
        raise ValueError("kernel candidate receipt digest mismatch")
    receipt = json.loads(raw)
    if (type(receipt) is not dict or receipt.keys() != {
            "schema", "profile", "release", "boot_args", "source", "original_config", "effective_config",
            "artifacts"}
            or type(receipt["schema"]) is not int or receipt["schema"] != 1
            or receipt["profile"] != MEMCG_PROFILE or receipt["release"] != MEMCG_RELEASE
            or receipt["boot_args"] != MEMCG_BOOT_ARGS
            or receipt["source"] != LINUX_SOURCE or receipt["original_config"] != ORIGINAL_CONFIG
            or type(receipt["effective_config"]) is not str or not SHA256.fullmatch(receipt["effective_config"])
            or type(receipt["artifacts"]) is not dict or receipt["artifacts"].keys() != {"kernel", *MODULES}):
        raise ValueError("invalid stable MEMCG kernel trial receipt")
    for artifact in receipt["artifacts"].values():
        if (type(artifact) is not dict or artifact.keys() != {"bytes", "sha256"}
                or type(artifact["bytes"]) is not int or not 0 < artifact["bytes"] <= 256 * 1024**2
                or type(artifact["sha256"]) is not str or not SHA256.fullmatch(artifact["sha256"])):
            raise ValueError("invalid stable MEMCG kernel artifact")
    return raw, receipt["artifacts"]


def build(args):
    if sys.platform != "linux":
        raise ValueError("workspace image assembly requires Linux e2fsprogs")
    for label in (args.template_id, args.revision, args.checkpoint):
        identifier(label)
    if (not 2 <= args.max_branches <= 64 or not 1 <= args.max_batches <= 1024
            or not 1 <= args.vcpus <= 32 or not 128 <= args.memory_mib < args.host_memory_mib):
        raise ValueError("invalid isolated product capacities")
    pilot = json.loads(LOCK.read_bytes())
    lock = json.loads(LANE8_LOCK.read_bytes())
    seed_receipt = args.seed / "receipt.json"
    if digest(seed_receipt) != args.seed_receipt_sha256:
        raise ValueError("tool image receipt differs from the original build")
    seed = json.loads(seed_receipt.read_bytes())
    if (seed["revision"] != "lane8-criu411" or seed["envd_sha256"] != lock["envd"]["sha256"]
            or seed["artifacts"]["kernel"]["sha256"] != pilot["deltafs"]["pilot_kernel_sha256"]):
        raise ValueError("tool image kernel or stock envd differs from the protected profile")
    kernel_candidate = _kernel_candidate(args)
    output = safe_path(args.output)
    if output.resolve().is_relative_to(Path(__file__).resolve().parents[1]):
        raise ValueError("product image belongs outside the checkout")
    output.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(prefix="product-", dir=output) as scratch:
        root = safe_path(scratch)
        disk, kernel, lower = (root / name for name in ("rootfs.ext4", "kernel", "lower.ext4"))
        verified_copy(args.seed / "rootfs.ext4", disk, seed["artifacts"]["rootfs.ext4"])
        if kernel_candidate is None:
            verified_copy(args.seed / "kernel", kernel, seed["artifacts"]["kernel"])
        else:
            verified_copy(args.kernel_candidate_receipt.parent / "kernel", kernel, kernel_candidate[1]["kernel"])
        verified_copy(args.lower, lower, {"bytes": args.lower.stat().st_size,
                                         "sha256": pilot["envd"]["base_image_sha256"]})
        disk.chmod(0o600)
        _command("/usr/sbin/e2fsck", "-fn", disk)
        if "Inode:" not in debugfs(disk, "stat /opt"):
            debugfs(disk, "mkdir /opt", writable=True)
        for directory in (PLATFORM, DROP_IN, PRODUCT_CONFIG):
            if "Inode:" in debugfs(disk, f"stat {directory}"):
                raise ValueError("product startup path already exists in tool image")
            debugfs(disk, f"mkdir {directory}", writable=True)
        exe, unit, start, gate = (root / name for name in ("checkpoint.pyz", "unit", "start", "gate"))
        extras = (", historical_fork=True, historical_envd='/usr/local/bin/envd'"
                  if args.isolated_bc else "")
        if kernel_candidate is not None:
            extras += ", require_deltafs=False"
        bootstrap = WORKLOAD.replace("workload=on_branch)",
                                      "workload=on_branch, workspace=startup_workspace(CHECKPOINT),\n"
                                      f"                          envd_sha256=ENVD_PIN, whole_vm=True{extras})")
        prefix = ("import logging\n"
                  "from tools.hot_fanout.workspace_startup import startup_workspace\n"
                  "logging.basicConfig(level=logging.INFO)\n"
                  f"CHECKPOINT = {args.checkpoint!r}\nBRANCHES = {args.max_branches}\n"
                  f"BATCHES = {args.max_batches}\nENVD_PIN = {lock['envd']['sha256']!r}\n")
        _payload(exe, entrypoint=prefix + bootstrap)
        module_load = "".join(f"stage={name}\n/usr/sbin/insmod {INSTALL}/{name}\n" for name in MODULES)
        diagnostic = """stage=initialization
trap 'status=$?; if [ "$status" -ne 0 ]; then printf "checkpoint boot failed: %s (exit %s)\\n" "$stage" "$status" >&2; fi' EXIT
"""
        start.write_text(START.replace("set -eu\n", "set -eu\n" + diagnostic + module_load)
                         .replace("mkdir -m", "stage=lower-directory\nmkdir -m")
                         .replace("mount -t", "stage=lower-mount\nmount -t")
                         .replace("exec /usr", "stage=protected-manager\nexec /usr"))
        unit.write_text(SERVICE.replace("After=local-fs.target", "After=local-fs.target sandproof-envd.service"))
        gate.write_text(ENVD_GATE)
        items = [(exe, PLATFORM + "/checkpoint.pyz", 0o400), (start, PLATFORM + "/start", 0o500),
                 (unit, UNIT, 0o444), (gate, DROP_IN + "/checkpoint.conf", 0o444),
                 (lower, PLATFORM + "/lower.ext4", 0o444)]
        if kernel_candidate is not None:
            approved = root / "kernel-build.json"
            approved.write_bytes(kernel_candidate[0])
            items.append((approved, PRODUCT_CONFIG + "/kernel-build.json", 0o400))
        for name, expected in MODULES.items():
            source = args.modules / name
            copied = root / name
            record = ({"bytes": source.stat().st_size, "sha256": expected}
                      if kernel_candidate is None else kernel_candidate[1][name])
            verified_copy(source, copied, record)
            items.append((copied, f"{INSTALL}/{name}", 0o400))
        if args.isolated_gate_a or args.isolated_bc:
            items.extend(_isolated_gate_a(disk, root, historical=args.isolated_bc,
                                          restore_resources=args.isolated_restore_resources))
        elif args.profile is not None:
            if not args.profile_sha256 or not 0 < args.profile.stat().st_size <= 32 * 1024:
                raise ValueError("protected workspace profile requires a pinned bounded file")
            profile = root / "workspace.json"
            verified_copy(args.profile, profile, {"bytes": args.profile.stat().st_size,
                                                  "sha256": args.profile_sha256})
            items.append((profile, PRODUCT_CONFIG + "/workspace.json", 0o400))
        readback = root / "readback"
        tools = {}
        for source, path, mode in items:
            put_file(disk, source, path, mode, immutable=source == lower)
            debugfs(disk, f"dump {path} {readback}")
            tools[path] = {"bytes": readback.stat().st_size, "sha256": digest(readback)}
            if tools[path] != {"bytes": source.stat().st_size, "sha256": digest(source)}:
                raise ValueError("product startup asset changed on disk")
            readback.unlink()
        debugfs(disk, f"symlink {LINK} {UNIT}", writable=True)
        if f'Fast link dest: "{UNIT}"' not in debugfs(disk, f"stat {LINK}"):
            raise ValueError("product supervisor is not attached to boot")
        for name, info in seed["installed"].items():
            path = f"{INSTALL}/{name}"
            debugfs(disk, f"dump {path} {readback}")
            if {"bytes": readback.stat().st_size, "sha256": digest(readback)} != info:
                raise ValueError("installed checkpoint tooling changed")
            tools[path] = info
            readback.unlink()
        debugfs(disk, "dump /usr/local/bin/envd " + str(readback))
        if digest(readback) != lock["envd"]["sha256"]:
            raise ValueError("product changed the stock envd")
        _command("/usr/sbin/e2fsck", "-fn", disk)
        disk.chmod(0o400)
        disk.rename(output / disk.name)
        kernel.rename(output / kernel.name)
    binding = {"template_id": args.template_id, "revision": args.revision, "owner": 1,
               "kernel": artifact(output / "kernel"), "rootfs": artifact(output / "rootfs.ext4"),
               "resources": {"cpu_count": args.vcpus, "memory_mib": args.memory_mib,
                             "disk_bytes": (output / "rootfs.ext4").stat().st_size,
                             "host_memory_bytes": args.host_memory_mib * 1024**2},
               "envd_version": "0.9.0"}
    pin = list(hashlib.sha256(json.dumps(binding, separators=(",", ":")).encode()).digest())
    manifest = output / "tools-manifest.json"
    manifest.write_text(json.dumps({"schema": 1, "files": tools}, sort_keys=True, indent=2) + "\n")
    receipt = output / "receipt.json"
    payload = {"binding": binding, "native_hot_fanout": {
        "template": {"descriptor_digest": pin, "checkpoint_id": args.checkpoint,
                     "max_branches": args.max_branches},
        "max_batches": args.max_batches, "max_branches_per_vm": args.max_branches},
        "envd_sha256": lock["envd"]["sha256"], "tool_sha256": digest(manifest),
        "workspace_profile_installed": args.profile is not None or args.isolated_gate_a or args.isolated_bc,
        "isolated_gate_a": args.isolated_gate_a, "isolated_bc": args.isolated_bc,
        "product_launch_approved": False}
    receipt.write_text(json.dumps(payload, indent=2) + "\n")
    manifest.chmod(0o400)
    receipt.chmod(0o400)
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("seed", "lower", "modules", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    for name in ("seed-receipt-sha256", "template-id", "revision", "checkpoint"):
        parser.add_argument("--" + name, required=True)
    for name in ("max-branches", "max-batches", "vcpus", "memory-mib", "host-memory-mib"):
        parser.add_argument("--" + name, type=int, required=True)
    profile = parser.add_mutually_exclusive_group()
    profile.add_argument("--profile", type=Path)
    profile.add_argument("--isolated-gate-a", action="store_true")
    profile.add_argument("--isolated-bc", action="store_true")
    parser.add_argument("--profile-sha256")
    parser.add_argument("--kernel-candidate-receipt", type=Path)
    parser.add_argument("--kernel-candidate-receipt-sha256")
    parser.add_argument("--isolated-restore-resources", action="store_true")
    print(build(parser.parse_args()))


if __name__ == "__main__":
    main()
