#!/usr/bin/env python3
"""Assemble a disabled offline workspace checkpoint guest from verified, fixed inputs."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zipfile

if __package__:
    from .build_base_guest import debugfs, digest, safe_path, verified_copy
    from .build_hot_fanout_guest import put_file
else:
    from build_base_guest import debugfs, digest, safe_path, verified_copy
    from build_hot_fanout_guest import put_file

PROJECT = Path(__file__).resolve().parents[1]
LOCK = PROJECT / "references/checkpoint-guest.json"
LANE8_LOCK = PROJECT / "references/checkpoint-guest-lane8-criu411.json"
REVISIONS = {"pilot": LOCK, "lane8-criu411": LANE8_LOCK}
INSTALL = "/usr/lib/sandproof-checkpoint"
DISK_BYTES = 10 * 1024**3
NAME = re.compile(r"(?:lib[A-Za-z0-9_+-]+\.so(?:\.[A-Za-z0-9_+-]+)+)")
VSOCK_MODULES = ("vsock.ko", "vmw_vsock_virtio_transport_common.ko",
                 "vmw_vsock_virtio_transport.ko")
SHA256 = re.compile(r"[0-9a-f]{64}")
LAUNCHER = f"""#!/bin/sh
exec {INSTALL}/loader --library-path {INSTALL}/lib {INSTALL}/criu-real "$@"
"""


def _manifest(assets, sha256, lock, revision=None):
    path = assets / "inputs.json"
    if path.lstat().st_size > 64 * 1024 or not SHA256.fullmatch(sha256):
        raise ValueError("invalid offline input inventory")
    value = path.read_bytes()
    if hashlib.sha256(value).hexdigest() != sha256:
        raise ValueError("input inventory fingerprint mismatch")
    entries = json.loads(value)
    fixed = {"rootfs.ext4": lock["envd"]["base_image_sha256"],
             "kernel": lock["deltafs"]["pilot_kernel_sha256"],
             "criu-real": lock["criu"]["pilot_binary_sha256"], "loader": None}
    if revision is not None:
        if sha256 != revision["inventory_sha256"]:
            raise ValueError("inventory differs from the selected revision")
        runtime = revision["runtime"]
        fixed.update({name: item["sha256"] for name, item in runtime.items()})
    if type(entries) is not dict or not fixed.keys() <= entries.keys():
        raise ValueError("offline input inventory lacks required assets")
    modules = entries.keys() & set(VSOCK_MODULES)
    if modules and modules != set(VSOCK_MODULES):
        raise ValueError("vsock module inventory must contain the complete dependency set")
    if revision is not None:
        if entries.keys() != fixed.keys() or any(entries[name] != runtime[name] for name in runtime):
            raise ValueError("runtime inventory differs from the six sealed revision inputs")
    else:
        libraries = entries.keys() - fixed.keys() - modules
        if not libraries or any(not NAME.fullmatch(name) for name in libraries):
            raise ValueError("invalid offline runtime library inventory")
    for name, entry in entries.items():
        limit = DISK_BYTES if name == "rootfs.ext4" else 256 * 1024**2
        if (type(entry) is not dict or entry.keys() != {"bytes", "sha256"}
                or type(entry["bytes"]) is not int or not 0 < entry["bytes"] <= limit
                or type(entry["sha256"]) is not str or not SHA256.fullmatch(entry["sha256"])
                or (fixed.get(name) is not None and entry["sha256"] != fixed[name])):
            raise ValueError("input pin does not match the checkpoint guest profile")
    return entries


def _payload(output, *, entrypoint=None):
    files = ["tools/__init__.py", *("tools/hot_fanout/" + name for name in (
        "__init__.py", "checkpoint.py", "checkpoint_candidate.py", "checkpoint_linux.py",
        "checkpoint_fork.py", "checkpoint_material.py", "checkpoint_restore.py",
        "checkpoint_restore_detail.py", "checkpoint_restore_resources.py", "checkpoint_restore_routes.py",
        "control.py", "linux.py", "prepared.py",
        "service.py", "whole_root.py", "whole_vm.py", "workspace_registry.py", "workspace_startup.py",
        "DELTABOX-LICENSE",
    ))]
    with zipfile.ZipFile(output, "x") as archive:
        if entrypoint is not None:
            archive.writestr(zipfile.ZipInfo("__main__.py"), entrypoint)
        for name in files:
            archive.writestr(zipfile.ZipInfo(name), (PROJECT / name).read_bytes())


def _command(name, *args):
    subprocess.run([name, *map(str, args)], check=True, timeout=180, stdout=sys.stderr)


def build(assets, inventory_sha256, output, revision="pilot"):
    if sys.platform != "linux" or os.uname().machine != "x86_64":
        raise ValueError("the pilot guest is assembled using Linux x86_64 tools")
    lock = json.loads(LOCK.read_bytes())
    revision_path = REVISIONS[revision]
    selected = None if revision_path == LOCK else json.loads(revision_path.read_bytes())
    if selected is not None:
        if selected["pilot_lock_sha256"] != digest(LOCK):
            raise ValueError("selected revision depends on a different pilot lock")
        if os.environ.get("E2FSPROGS_FAKE_TIME") != str(selected["e2fsprogs_fake_time"]):
            raise ValueError("set the revision's fixed E2FSPROGS_FAKE_TIME")
    entries = _manifest(assets, inventory_sha256, lock, selected)
    output = safe_path(output)
    if output.resolve().is_relative_to(PROJECT):
        raise ValueError("offline guest outputs belong outside the source checkout")
    output.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(dir=output, prefix="assemble-") as tmp:
        work = safe_path(tmp)
        for name, pin in entries.items():
            verified_copy(assets / name, work / name, pin)
        disk = work / "rootfs.ext4"
        _command("/usr/sbin/e2fsck", "-fn", disk)
        envd = work / "envd-before"
        debugfs(disk, f"dump {lock['envd']['installed_path']} {envd}")
        envd_sha256 = digest(envd)
        if selected is not None and {"bytes": envd.stat().st_size, "sha256": envd_sha256} != selected["envd"]:
            raise ValueError("base envd differs from the selected revision")
        disk.chmod(0o600)
        with disk.open("r+b") as image:
            image.truncate(DISK_BYTES)
        _command("/usr/sbin/resize2fs", disk)
        for directory in (INSTALL, INSTALL + "/lib"):
            if "Inode:" in debugfs(disk, f"stat {directory}"):
                raise ValueError("checkpoint installation path already exists")
            debugfs(disk, f"mkdir {directory}", writable=True)
        launcher = work / "criu"
        launcher.write_text(LAUNCHER, encoding="utf-8")
        payload = work / "runtime.zip"
        _payload(payload)
        sources = {launcher: ("criu", 0o500), payload: ("runtime.zip", 0o400),
                   work / "criu-real": ("criu-real", 0o500), work / "loader": ("loader", 0o500)}
        sources.update({work / name: ("lib/" + name, 0o400) for name in entries
                        if NAME.fullmatch(name)})
        sources.update({work / name: (name, 0o400) for name in VSOCK_MODULES if name in entries})
        readback = work / "readback"
        installed = {}
        for path, (relative, mode) in sources.items():
            target = f"{INSTALL}/{relative}"
            put_file(disk, path, target, mode)
            debugfs(disk, f"dump {target} {readback}")
            actual = {"bytes": readback.stat().st_size, "sha256": digest(readback)}
            if {"bytes": path.stat().st_size, "sha256": digest(path)} != actual:
                raise ValueError("checkpoint runtime differs after image installation")
            installed[relative] = actual
            readback.unlink()
        debugfs(disk, f"dump {lock['envd']['installed_path']} {readback}")
        if envd_sha256 != digest(readback):
            raise ValueError("envd differs after offline checkpoint installation")
        _command("/usr/sbin/e2fsck", "-fn", disk)
        artifacts = {name: {"bytes": (work / name).stat().st_size, "sha256": digest(work / name)}
                     for name in ("kernel", "rootfs.ext4")}
        receipt = {"schema": 1, "revision": revision, "profile": (selected or lock)["profile"],
                   "inputs_sha256": inventory_sha256,
                   "profile_sha256": digest(revision_path), "pilot_lock_sha256": digest(LOCK),
                   "envd_sha256": envd_sha256, "installed": installed,
                   "runtime_sha256": digest(payload), "artifacts": artifacts,
                   "vsock_modules": {name: entries[name] for name in VSOCK_MODULES if name in entries}}
        for name in artifacts:
            (work / name).chmod(0o400)
            (work / name).rename(output / name)
        marker = output / "receipt.json"
        with marker.open("x", encoding="utf-8") as stream:
            json.dump(receipt, stream, indent=2)
            stream.write("\n")
        marker.chmod(0o400)
        return marker


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, required=True)
    parser.add_argument("--inventory-sha256", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--revision", choices=tuple(REVISIONS), default="pilot")
    args = parser.parse_args()
    print(build(args.assets, args.inventory_sha256, args.output, args.revision))


if __name__ == "__main__":
    main()
