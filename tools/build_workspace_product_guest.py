#!/usr/bin/env python3
"""Assemble the protected 770 system service into a pinned workspace guest."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys
import tempfile

if __package__:
    from .build_base_guest import debugfs, digest, safe_path, verified_copy
    from .build_hot_fanout_guest import LINK, PLATFORM, SERVICE, START, UNIT, WORKLOAD, artifact, put_file
    from .build_workspace_checkpoint_guest import INSTALL, LANE8_LOCK, LOCK, _command, _payload
    from .hot_fanout.checkpoint import SHA256
    from .hot_fanout.control import identifier
    from .hot_fanout import whole_root
else:
    from build_base_guest import debugfs, digest, safe_path, verified_copy
    from build_hot_fanout_guest import LINK, PLATFORM, SERVICE, START, UNIT, WORKLOAD, artifact, put_file
    from build_workspace_checkpoint_guest import INSTALL, LANE8_LOCK, LOCK, _command, _payload
    from hot_fanout.checkpoint import SHA256
    from hot_fanout.control import identifier
    from hot_fanout import whole_root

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
CRIU_LEGACY_NETFILTER = INSTALL + "/legacy-netfilter"
LEGACY_NETFILTER_FILES = {
    "xtables-legacy-multi": ("xtables-legacy-multi", 0o555),
    "libip4tc.so.2": ("lib/libip4tc.so.2", 0o444),
    "libip6tc.so.2": ("lib/libip6tc.so.2", 0o444),
    "libxtables.so.12": ("lib/libxtables.so.12", 0o444),
    "libxt_mark.so": ("plugins/libxt_mark.so", 0o444),
    "libxt_standard.so": ("plugins/libxt_standard.so", 0o444),
}
LEGACY_NETFILTER_COMMANDS = (
    "iptables", "iptables-save", "iptables-restore",
    "ip6tables", "ip6tables-save", "ip6tables-restore",
)
PROJECT = Path(__file__).resolve().parents[1]
GATE_A_PROFILE = PROJECT / "references/checkpoint-gate-a-profile.json"
GATE_A_WORKER_SHA256 = "79fa61847f92f9099c1c5b710144ac068b77d64793f9d5a15ff8d01bb479238b"
NESTED = "/work/checkpoint-probe-" + "b" * 32
WORKER_UNIT = "/etc/systemd/system/sandproof-checkpoint-worker.service"
ROOT_UNIT = "/etc/systemd/system/sandproof-whole-root.service"
ZIP_ENTRY = f"/usr/bin/python3 -I -B {PLATFORM}/checkpoint.pyz"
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


def _isolated_gate_a(disk, scratch, *, historical=False, restore_resources=False,
                     root_bytes=None, import_slots=2, capture_slots=0):
    account = [row.split(":") for row in debugfs(disk, "cat /etc/passwd").splitlines()
               if row.startswith("ubuntu:")]
    if len(account) != 1 or account[0][2:4] != ["1000", "1000"]:
        raise ValueError("original Ubuntu workspace account does not match")
    for where in ("/work", NESTED) if root_bytes is None else ():
        if "Inode:" in debugfs(disk, f"stat {where}"):
            raise ValueError("isolated workspace path already exists")
        debugfs(disk, f"mkdir {where}", writable=True)
    if root_bytes is None:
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
    unit.write_text(WORKER_SERVICE if root_bytes is None else f"""[Unit]
Description=Sandproof isolated whole-root checkpoint workload
Requires=sandproof-whole-root.service
After=sandproof-whole-root.service sandproof-envd.service
[Service]
Type=simple
ExecStart={ZIP_ENTRY} worker
Restart=no
""")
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
        if root_bytes is not None:
            material_bytes = root_bytes + config["volume_bytes"]
            config.update(scope=whole_root.SCOPE, root_volume_bytes=root_bytes,
                          max_bytes=(import_slots + capture_slots) * material_bytes)
            if import_slots == 4 or capture_slots:
                config["staging_runtime_reserve_bytes"] = material_bytes
            config["slots"][0].update(workspace=str(whole_root.MERGED),
                                      work_cgroup=str(whole_root.WORKERS), sdk_cgroup=str(whole_root.SDK))
            if restore_resources:
                config["restore_resources"]["disk_bytes"] = root_bytes + config["volume_bytes"]
        profile = scratch / "isolated-bc.json"
        profile.write_text(json.dumps(config, indent=2) + "\n")
    return [(profile, PRODUCT_CONFIG + "/workspace.json", 0o400),
            (worker, f"{INSTALL}/gate-a-worker.py", 0o444),
            (modules / "gate_a_health.py", f"{INSTALL}/gate-a-health", 0o500),
            (unit, WORKER_UNIT, 0o444)]


def _whole_root_staging_capacity(disk, import_slots, *, capture_slots=0):
    profile = json.loads(debugfs(disk, "cat " + PRODUCT_CONFIG + "/workspace.json"))
    reserve = profile["root_volume_bytes"] + profile["volume_bytes"]
    expected = (import_slots + capture_slots) * reserve
    if profile["max_bytes"] != expected or profile.get("staging_runtime_reserve_bytes") != reserve:
        raise ValueError("whole-root import staging differs from the protected profile")

    stats = debugfs(disk, "stats")
    fields = {}
    for label in ("Block size", "Free blocks", "Reserved block count"):
        match = re.search(rf"^{label}:[ \t]+([0-9]+)[ \t]*$", stats, re.MULTILINE)
        if match is None:
            raise ValueError("cannot verify whole-root ext4 staging capacity")
        fields[label] = int(match[1])
    available = (fields["Free blocks"] - fields["Reserved block count"]) * fields["Block size"]
    if fields["Block size"] <= 0 or available < expected + reserve:
        raise ValueError("whole-root ext4 cannot stage its approved imports and runtime reserve")
    staging = {"import_slots": import_slots, "max_bytes": expected,
               "runtime_reserve_bytes": reserve, "sealed_available_bytes": available}
    if capture_slots:
        staging["capture_slots"] = capture_slots
    return staging


def _whole_root_template(args, directory, locked_base_sha256, envd_sha256):
    template = args.whole_root_template or args.lower
    expected = args.whole_root_template_sha256 or locked_base_sha256
    image = directory / "whole-root.ext4"
    size = template.stat().st_size
    if not 0 < size <= args.whole_root_volume_mib * 1024**2:
        raise ValueError("whole-root base exceeds the chosen layer envelope")
    verified_copy(template, image, {"bytes": size, "sha256": expected})
    _command("/usr/sbin/e2fsck", "-fn", image)
    account = [row.split(":") for row in debugfs(image, "cat /etc/passwd").splitlines()
               if row.startswith("ubuntu:")]
    if len(account) != 1 or account[0][2:4] != ["1000", "1000"]:
        raise ValueError("whole-root SDK account differs from the protected template")
    for path in ("/", "/proc", "/sys", "/dev", "/tmp", "/run", "/home/ubuntu", "/bin/sh",
                 "/usr/bin/python3", "/usr/bin/apt-get", "/usr/bin/dpkg",
                 "/usr/local/bin/envd"):
        if "Inode:" not in debugfs(image, f"stat {path}"):
            raise ValueError(f"whole-root template path unavailable: {path}")
    envd = directory / "whole-root-envd"
    debugfs(image, f"dump /usr/local/bin/envd {envd}")
    if digest(envd) != envd_sha256:
        raise ValueError("whole-root template stock envd differs")
    if args.whole_root_offline_manifest is not None:
        _whole_root_packages(args, directory, image)
    effective_digest = digest(image) if args.whole_root_offline_manifest is not None else expected
    service = directory / "whole-root.service"
    service.write_text(f"""[Unit]
Description=Sandproof protected whole-root source
After=local-fs.target
[Service]
Type=notify
NotifyAccess=main
TimeoutStartSec=60
ExecStart={ZIP_ENTRY} whole-root-init {effective_digest} --acceptance-probe
Restart=no
""")
    return image, service


def _whole_root_packages(args, directory, image):
    manifest = directory / "offline-manifest.json"
    supplied = args.whole_root_offline_manifest
    size = supplied.stat().st_size
    if not 0 < size <= 8192:
        raise ValueError("invalid whole-root package manifest size")
    verified_copy(supplied, manifest, {"bytes": size, "sha256": args.whole_root_offline_sha256})
    groups = json.loads(manifest.read_bytes())
    if type(groups) is not dict or groups.keys() != {"jq", "tree"}:
        raise ValueError("the protected trial requires both offline package groups")
    status = debugfs(image, "cat /var/lib/dpkg/status")
    packages = {}
    for paragraph in status.split("\n\n"):
        fields = dict(line.split(": ", 1) for line in paragraph.splitlines()
                      if not line.startswith((" ", "\t")) and ": " in line)
        if fields.get("Status") == "install ok installed" and "Package" in fields:
            packages[fields["Package"]] = fields
    if ("jq" in packages or "tree" in packages or packages.get("libc6", {}).get("Architecture") != "amd64"):
        raise ValueError("whole-root base differs from the uninstalled offline package trial")
    _command("/usr/bin/dpkg", "--compare-versions", packages["libc6"]["Version"], "ge", "2.39")
    staged = directory / "offline-debs"
    staged.mkdir(mode=0o700)
    image.chmod(0o600)
    dest = "/opt/sandproof-acceptance"
    if "Inode:" not in debugfs(image, "stat /opt"):
        debugfs(image, "mkdir /opt", writable=True)
    for path in (dest, dest + "/apt"):
        if "Inode:" in debugfs(image, f"stat {path}"):
            raise ValueError("whole-root offline package directory already exists")
        debugfs(image, f"mkdir {path}", writable=True)
    for group, rows in groups.items():
        if type(rows) is not list or not 1 <= len(rows) <= 8:
            raise ValueError("invalid offline package group")
        members = set()
        for row in rows:
            if type(row) is not dict or row.keys() != {"package", "version", "file", "sha256"}:
                raise ValueError("invalid offline package record")
            name, version, file, sha = (row[key] for key in ("package", "version", "file", "sha256"))
            if (not all(type(value) is str for value in (name, version, file, sha))
                    or not re.fullmatch(r"[a-z0-9][a-z0-9.+-]{0,63}", name)
                    or not re.fullmatch(r"[A-Za-z0-9.+~:-]{1,96}", version)
                    or file != f"{name}_{version}_amd64.deb" or not SHA256.fullmatch(sha)
                    or name in members):
                raise ValueError("invalid offline package identity")
            members.add(name)
            source, target = args.whole_root_offline_debs / file, staged / file
            actual = source.stat().st_size
            if not 0 < actual <= 8 * 1024**2:
                raise ValueError("whole-root offline package exceeds its reservation")
            verified_copy(source, target, {"bytes": actual, "sha256": sha})
            path = dest + "/apt/" + file
            put_file(image, target, path, 0o444)
            readback = staged / "readback"
            debugfs(image, f"dump {path} {readback}")
            if digest(readback) != sha:
                raise ValueError("whole-root offline package readback differs")
            readback.unlink()
        if group not in members:
            raise ValueError("whole-root offline package group lacks its target")
    _command("/usr/sbin/e2fsck", "-fn", image)
    image.chmod(0o400)


def _validate_criu_legacy_netfilter(branch_save_staging, source, sha256):
    if branch_save_staging:
        if source is None or not isinstance(sha256, str) or not SHA256.fullmatch(sha256):
            raise ValueError("isolated branch Save staging requires pinned CRIU legacy netfilter helpers")
    elif source is not None or sha256 is not None:
        raise ValueError("CRIU legacy netfilter helpers require isolated branch Save staging")


def _criu_legacy_netfilter(disk, scratch, source, manifest_sha256):
    """Bind real legacy helpers in the management root for isolated-netns CRIU dumps."""
    manifest = source / "manifest.json"
    size = manifest.stat().st_size
    if not 0 < size <= 8192:
        raise ValueError("invalid CRIU legacy netfilter manifest size")
    copied = scratch / "legacy-netfilter-manifest.json"
    verified_copy(manifest, copied, {"bytes": size, "sha256": manifest_sha256})
    files = json.loads(copied.read_bytes())
    if type(files) is not dict or files.keys() != LEGACY_NETFILTER_FILES.keys():
        raise ValueError("invalid CRIU legacy netfilter asset inventory")
    work = scratch / "criu-legacy-netfilter"
    work.mkdir(mode=0o700)
    paths = [f"/usr/sbin/{name}" for name in LEGACY_NETFILTER_COMMANDS]
    directories = [CRIU_LEGACY_NETFILTER, CRIU_LEGACY_NETFILTER + "/lib",
                   CRIU_LEGACY_NETFILTER + "/plugins"]
    if any("Inode:" in debugfs(disk, f"stat {path}") for path in [*directories, *paths]):
        raise ValueError("CRIU legacy netfilter path already exists in the tool image")
    items = []
    for name, (destination, mode) in LEGACY_NETFILTER_FILES.items():
        record = files[name]
        if (type(record) is not dict or record.keys() != {"bytes", "sha256"}
                or type(record["bytes"]) is not int or not 0 < record["bytes"] <= 1024**2
                or type(record["sha256"]) is not str or not SHA256.fullmatch(record["sha256"])):
            raise ValueError("invalid CRIU legacy netfilter asset")
        target = work / name
        verified_copy(source / name, target, record)
        items.append((target, CRIU_LEGACY_NETFILTER + "/" + destination, mode))
    for path in directories:
        debugfs(disk, f"mkdir {path}", writable=True)
    for name, path in zip(LEGACY_NETFILTER_COMMANDS, paths):
        wrapper = work / name
        wrapper.write_text(
            "#!/bin/sh\n"
            f"XTABLES_LIBDIR={CRIU_LEGACY_NETFILTER}/plugins\n"
            "export XTABLES_LIBDIR\n"
            f"exec {INSTALL}/loader --library-path {CRIU_LEGACY_NETFILTER}/lib "
            f"--argv0 {name} {CRIU_LEGACY_NETFILTER}/xtables-legacy-multi \"$@\"\n"
        )
        items.append((wrapper, path, 0o555))
    return items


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


def _guest_bootstrap(*, historical_fork, whole_vm, standard_kernel, whole_vm_branch_restore=False):
    if whole_vm and not historical_fork:
        raise ValueError("whole-VM control requires the isolated B/C product profile")
    extras = ", historical_fork=True, historical_envd='/usr/local/bin/envd'" if historical_fork else ""
    if standard_kernel:
        extras += ", require_deltafs=False"
    if whole_vm:
        extras += ", whole_vm=True"
    if whole_vm_branch_restore:
        extras += ", whole_vm_branch_restore=True"
    return WORKLOAD.replace(
        "workload=on_branch)",
        "workload=on_branch, workspace=startup_workspace(CHECKPOINT),\n"
        f"                          envd_sha256=ENVD_PIN{extras})",
    )


def build(args):
    if sys.platform != "linux":
        raise ValueError("workspace image assembly requires Linux e2fsprogs")
    for label in (args.template_id, args.revision, args.checkpoint):
        identifier(label)
    if (not 2 <= args.max_branches <= 64 or not 1 <= args.max_batches <= 1024
            or not 1 <= args.vcpus <= 32 or not 128 <= args.memory_mib < args.host_memory_mib):
        raise ValueError("invalid isolated product capacities")
    package_args = (args.whole_root_offline_manifest, args.whole_root_offline_sha256,
                    args.whole_root_offline_debs)
    if ((any(package_args) and (not all(package_args) or not args.isolated_whole_root
                                or not SHA256.fullmatch(args.whole_root_offline_sha256)))
            or (args.whole_root_template is None) != (args.whole_root_template_sha256 is None)
            or (args.whole_root_template_sha256 is not None
                and not SHA256.fullmatch(args.whole_root_template_sha256))
            or (args.isolated_whole_root and (not args.isolated_bc
                or args.whole_root_volume_mib is None or not 1024 <= args.whole_root_volume_mib <= 3072))
            or (not args.isolated_whole_root
                and (args.whole_root_template is not None or args.whole_root_volume_mib is not None))):
        raise ValueError("whole-root trial requires its protected BC template and explicit disk geometry")
    whole_vm_branch_restore = getattr(args, "isolated_whole_vm_branch_restore", False)
    if whole_vm_branch_restore and not (
        args.isolated_whole_vm and args.isolated_whole_root and args.isolated_restore_resources
        and args.memory_mib >= 2048
    ):
        raise ValueError("whole-VM branch Restore requires the isolated whole-root product and 2048 MiB")
    freeze_evidence = getattr(args, "isolated_restore_freeze_evidence", False)
    if freeze_evidence and (not args.isolated_whole_root or not args.isolated_restore_resources
                            or args.isolated_whole_vm):
        raise ValueError("Restore freeze evidence requires an independent protected B-only guest")
    branch_save_staging = getattr(args, "isolated_branch_save_staging", False)
    if branch_save_staging and (not whole_vm_branch_restore or args.isolated_fork4_staging):
        raise ValueError("branch Save staging requires the protected whole-VM branch Restore image")
    legacy_netfilter = getattr(args, "criu_legacy_netfilter", None)
    legacy_netfilter_sha256 = getattr(args, "criu_legacy_netfilter_sha256", None)
    _validate_criu_legacy_netfilter(branch_save_staging, legacy_netfilter, legacy_netfilter_sha256)
    import_slots = 4 if args.isolated_fork4_staging else 2
    capture_slots = int(branch_save_staging)
    if args.isolated_fork4_staging and (not args.isolated_whole_root or args.max_branches != 4):
        raise ValueError("four-import staging requires a protected four-branch whole-root image")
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
    if args.isolated_whole_root and kernel_candidate is None:
        raise ValueError("whole-root trial requires the pinned stable MEMCG compatibility candidate")
    bootstrap = _guest_bootstrap(
        historical_fork=args.isolated_bc,
        whole_vm=args.isolated_whole_vm,
        whole_vm_branch_restore=whole_vm_branch_restore,
        standard_kernel=kernel_candidate is not None,
    )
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
        prefix = ("import logging\n"
                  "from tools.hot_fanout.workspace_startup import startup_workspace\n"
                  "logging.basicConfig(level=logging.INFO)\n"
                  f"CHECKPOINT = {args.checkpoint!r}\nBRANCHES = {args.max_branches}\n"
                  f"BATCHES = {args.max_batches}\nENVD_PIN = {lock['envd']['sha256']!r}\n")
        if args.isolated_whole_root:
            prefix += ("import sys\n"
                       "if len(sys.argv) > 1:\n"
                       "    from tools.hot_fanout.whole_root import cli\n"
                       "    sys.exit(cli(sys.argv[1:]))\n")
        _payload(exe, entrypoint=prefix + bootstrap)
        module_load = "".join(f"stage={name}\n/usr/sbin/insmod {INSTALL}/{name}\n" for name in MODULES)
        diagnostic = """stage=initialization
trap 'status=$?; if [ "$status" -ne 0 ]; then printf "checkpoint boot failed: %s (exit %s)\\n" "$stage" "$status" >&2; fi' EXIT
"""
        start.write_text(START.replace("set -eu\n", "set -eu\n" + diagnostic + module_load)
                         .replace("mkdir -m", "stage=lower-directory\nmkdir -m")
                         .replace("mount -t", "stage=lower-mount\nmount -t")
                         .replace("exec /usr", "stage=protected-manager\nexec /usr"))
        manager_unit = SERVICE.replace("After=local-fs.target", "After=local-fs.target sandproof-envd.service")
        if freeze_evidence:
            manager_unit = manager_unit.replace("[Service]\n",
                                                "[Service]\nEnvironment=SANDPROOF_RESTORE_FREEZE_EVIDENCE=1\n")
        unit.write_text(manager_unit)
        gate.write_text(ENVD_GATE if not args.isolated_whole_root else f"""[Unit]
Requires=sandproof-whole-root.service
After=sandproof-whole-root.service
[Service]
ExecStart=
ExecStart={ZIP_ENTRY} envd
Restart=no
""")
        items = [(exe, PLATFORM + "/checkpoint.pyz", 0o400), (start, PLATFORM + "/start", 0o500),
                 (unit, UNIT, 0o444), (gate, DROP_IN + "/checkpoint.conf", 0o444),
                 (lower, PLATFORM + "/lower.ext4", 0o444)]
        root_bytes = None
        if args.isolated_whole_root:
            root_bytes = args.whole_root_volume_mib * 1024**2
            template, service = _whole_root_template(
                args, root, pilot["envd"]["base_image_sha256"], lock["envd"]["sha256"])
            items.extend([(template, str(whole_root.BASE_IMAGE), 0o400), (service, ROOT_UNIT, 0o444)])
        if legacy_netfilter is not None:
            items.extend(_criu_legacy_netfilter(disk, root, legacy_netfilter, legacy_netfilter_sha256))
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
                                          restore_resources=args.isolated_restore_resources,
                                          root_bytes=root_bytes, import_slots=import_slots,
                                          capture_slots=capture_slots))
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
            put_file(disk, source, path, mode, immutable=source == lower or path == str(whole_root.BASE_IMAGE))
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
        staging = (_whole_root_staging_capacity(disk, import_slots, capture_slots=capture_slots)
                   if args.isolated_fork4_staging or branch_save_staging else None)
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
    if args.isolated_whole_root:
        payload["whole_root"] = {
            "scope": whole_root.SCOPE, "workspace": "/", "base": tools[str(whole_root.BASE_IMAGE)],
            "base_source_sha256": args.whole_root_template_sha256 or pilot["envd"]["base_image_sha256"],
            "offline_packages_manifest_sha256": args.whole_root_offline_sha256,
            "file_layer_bytes": root_bytes, "process_bytes": 64 * 1024**2,
            "filesystem": "ext4-overlayfs-full-v1", "mount_policy": whole_root.SCOPE,
            "kernel_profile": MEMCG_PROFILE, "boot_args": MEMCG_BOOT_ARGS,
            "upstream": {"commit": "1054de552758229f34daebd34f696da0d56e7919",
                         "path": "backends/deltabox/gsd/root_sandbox.py",
                         "sha256": "30654a5c08c81a93101a3d53cc78d2d4d2b6709d4c365a283af2308ad11f59f2"},
            "capabilities": {"physical": "requires-kvm-probe", "action_policy": False,
                             "async_incremental": False, "lazy_pages": False}}
    if staging is not None:
        payload["whole_root"]["material_staging"] = staging
    if legacy_netfilter is not None:
        payload["criu_legacy_netfilter_manifest_sha256"] = legacy_netfilter_sha256
    if args.isolated_whole_vm:
        payload["isolated_whole_vm"] = True
    if whole_vm_branch_restore:
        payload["isolated_whole_vm_branch_restore"] = True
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
    parser.add_argument("--isolated-restore-freeze-evidence", action="store_true",
                        help="retain bounded Restore freeze evidence in a separately approved B-only image")
    parser.add_argument("--isolated-whole-root", action="store_true")
    parser.add_argument("--isolated-fork4-staging", action="store_true",
                        help="seal room for four imports in a protected whole-root file system")
    parser.add_argument("--isolated-branch-save-staging", action="store_true",
                        help="seal room for two live imports and one protected branch Save")
    parser.add_argument("--criu-legacy-netfilter", type=Path)
    parser.add_argument("--criu-legacy-netfilter-sha256")
    parser.add_argument("--whole-root-volume-mib", type=int)
    parser.add_argument("--whole-root-template", type=Path)
    parser.add_argument("--whole-root-template-sha256")
    parser.add_argument("--whole-root-offline-manifest", type=Path)
    parser.add_argument("--whole-root-offline-sha256")
    parser.add_argument("--whole-root-offline-debs", type=Path)
    parser.add_argument("--isolated-whole-vm", action="store_true",
                        help="enable whole-VM control only for an independent Stage C trial")
    parser.add_argument("--isolated-whole-vm-branch-restore", action="store_true",
                        help="enable protected branch Save and Restore in the isolated whole-VM profile")
    print(build(parser.parse_args()))


if __name__ == "__main__":
    main()
