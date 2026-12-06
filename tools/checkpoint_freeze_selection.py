"""Bind the protected whole-root Selection operator to its diagnostic role."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys

REVISION = "stable-memcg-session-freeze-evidence-v1"
LOG_LIMIT = 32 * 1024**2
HEX = re.compile(r"[0-9a-f]{64}")
KEY_FIELDS = ("deployment", "owner", "window", "sequence")
ENTRY = re.compile(
    rb"restore_freeze_evidence operation_sha256=([a-f0-9]{64}) "
    rb"guest_operation_sha256=([a-f0-9]{64}) stage=([a-z-]{1,32}) "
    rb"result=(confirmed|unconfirmed)"
)
BOUNDARY_ENTRY = re.compile(
    rb"restore_freeze_boundary operation_sha256=([a-f0-9]{64}) "
    rb"stage=([a-z-]{1,32}) result=([a-z-]{1,32})"
)
BOUNDARY_RESULTS = {
    b"response-pins": {b"clear", b"blocked", b"error"},
    b"host-drain": {b"clear", b"blocked", b"error"},
    b"source-probe": {b"confirmed", b"unknown", b"error"},
    b"freeze-send": {b"written"},
    b"freeze-wire-return": {b"returned", b"error"},
    b"freeze-return": {b"confirmed", b"unknown", b"error"},
    b"freeze-path": {b"observe-only"},
    b"control-return": {b"confirmed", b"unknown", b"busy", b"conflict", b"outcome-unknown", b"error"},
    b"guest-diagnostic": {b"read", b"request-error", b"transport-error", b"too-large",
                          b"invalid", b"missing", b"mismatch", b"skipped-after-error"},
}
STAGES = {
    b"fence-prerequisite", b"fence-sdk-registration", b"fence-sdk-owner",
    b"fence-sdk-drain", b"fence-sdk-write", b"fence-sdk-freeze", b"fence-sdk-recheck",
    b"worker-intent-write", b"worker-fence-check", b"worker-confirmation",
}
OPERATOR = Path(__file__).resolve().parents[1]


def require(value, message):
    if not value:
        raise ValueError(message)


def private(path, *, directory=False):
    path = Path(path)
    info = path.lstat()
    kind = stat.S_ISDIR if directory else stat.S_ISREG
    require(path.is_absolute() and path.resolve(strict=True) == path and kind(info.st_mode)
            and info.st_uid == os.geteuid() and not info.st_mode & 0o077
            and (directory or info.st_nlink == 1), "expected protected original Selection input")
    return path


def sha(path):
    with Path(path).open("rb") as original:
        return hashlib.file_digest(original, "sha256").hexdigest()


def document(path, expected=None):
    path = private(path)
    require(path.stat().st_size <= 65536, "protected Selection record exceeds limit")
    data = path.read_bytes()
    if expected is not None:
        require(HEX.fullmatch(expected) and hashlib.sha256(data).hexdigest() == expected,
                "protected Selection input fingerprint differs")
    return json.loads(data)


def checked_read(path, expected):
    path = Path(path)
    identity = lambda info: (info.st_dev, info.st_ino, info.st_uid, info.st_mode, info.st_size,
                             info.st_mtime_ns, info.st_ctime_ns)
    info = path.lstat()
    require(path.resolve(strict=True) == path and stat.S_ISREG(info.st_mode)
            and info.st_uid == os.geteuid() and info.st_mode & 0o100 and not info.st_mode & 0o022
            and sha(path) == expected and identity(info) == identity(path.lstat()),
            "different protected Selection ELF")


def configuration():
    return document(OPERATOR / "verified-inputs/freeze-role-pair.json")


def roles(ready_sha):
    config = configuration()
    require(ready_sha == config["ready_sha256"], "different approved diagnostic role receipt")
    value = document(config["ready"], ready_sha)
    approved = value["build"]
    manifest = document(Path(config["ready"]).parent / "candidate-artifacts.json", approved["manifest_sha256"])
    versions = value["versions"]
    require(approved["exit"] == 0 and value["lease_acquired"] is False
            and manifest["candidate"] == approved["candidate"] and manifest["versions"] == versions
            and manifest["architecture"] == "center-host-v1"
            and value["guest"]["revision"] == REVISION, "different diagnostic role preparation")
    pins = {}
    for name in ("center", "host"):
        row = {key: value[name][key] for key in ("path", "sha256")}
        require(manifest["artifacts"][name] == row, "different original diagnostic manifest")
        binary = Path(row["path"])
        checked_read(binary, row["sha256"])
        require(elf_json(binary, "contract-versions") == versions, "diagnostic role contract changed")
        if name == "host":
            require(value["host"]["restore_freeze_evidence"] == elf_json(binary, "restore-freeze-evidence")
                    == {"enabled": True}, "diagnostic Host mode was not built")
        pins[name] = row
    return dict(head=approved["candidate"], tree=approved["tree"], roles=pins)


def elf_json(binary, command):
    return json.loads(subprocess.check_output([binary, command], env={"PATH": "/usr/bin:/bin"},
                                              timeout=10, stdin=subprocess.DEVNULL))


@contextmanager
def admit(mode, source, pin):
    import _gate_a_guest_assets as assets

    require(mode == "normal", "ordinary selection differs from the reviewed scenario")
    source = private(source)
    require(source == OPERATOR / "verified-inputs/operator-media.json", "different Selection media source fingerprint")
    approved = document(source, pin)
    config = configuration()
    value = document(config["ready"], config["ready_sha256"])
    guest = value["guest"]
    seal = document(source.parent / "original-seal.json", guest["seal_sha256"])
    donor = document(source.parent / "original-donor.json", guest["protected_descriptor_sha256"])
    tools = document(source.parent / "tools-manifest.json", donor["tool_sha256"])
    root = Path(guest["product"])
    binding = donor["binding"]
    require(approved == dict(mode="normal", seal_sha256=guest["seal_sha256"],
                             descriptor_sha256=guest["protected_descriptor_sha256"])
            and seal["revision"] == binding["revision"] == guest["revision"] == REVISION
            and seal["guest_head"] == config["guest"] and seal["guest_tree"] == config["guest_tree"]
            and seal["product"] == str(root)
            and seal["rootfs_sha256"] == binding["rootfs"]["sha256"] == guest["rootfs_sha256"]
            and seal["kernel_sha256"] == binding["kernel"]["sha256"] == guest["kernel_sha256"],
            "different approved diagnostic Selection medium")
    assets.verify_assets(donor, tools, gate_b=True, sealed_source=root)
    saved = assets.SEALED[REVISION]
    require(saved[0] is None, "diagnostic donor is already bound to a host path")
    assets.SEALED[REVISION] = (root, *saved[1:])
    try:
        yield seal, donor, tools
    finally:
        assets.SEALED[REVISION] = saved


def from_env():
    """Use the same admission for the launcher, reviewer and media CLI."""
    return admit(os.environ["OPERATOR_MODE"], os.environ["OPERATOR_MEDIA"],
                 os.environ["OPERATOR_MEDIA_SHA256"])


def media_main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("render", "run"))
    args, rest = parser.parse_known_args()
    require("--gate-b" in rest and "--gate-b-live-restore" in rest
            and not any(arg.startswith(("--cold-fork", "--gate-b-prepare-failure", "--whole-root-fork-fault",
                                        "--matrix", "--gate-a-save-reply-loss", "--gate-b-selection-reply-loss"))
                        for arg in rest), "ordinary selection differs from the reviewed scenario")
    with from_env():
        sys.argv = [sys.argv[0], *rest]
        if args.action == "render":
            from gate_a_inputs import main
        else:
            sys.argv.append("--gate-b-selection-reply-loss")
            from training_checkpoint_gate_a import main
        return main()


def log_snapshot(path):
    path = private(path)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as original:
        before = os.fstat(original.fileno())
        same_inode = lambda stat: (stat.st_dev, stat.st_ino) == (before.st_dev, before.st_ino)
        require(stat.S_ISREG(before.st_mode) and before.st_uid == os.geteuid() and not before.st_mode & 0o077
                and before.st_nlink == 1 and before.st_size <= LOG_LIMIT and same_inode(path.lstat()),
                "original diagnostic Host log exceeds bound or changed")
        data = original.read(before.st_size)
        after = os.fstat(original.fileno())
        require(len(data) == before.st_size and after.st_size >= before.st_size
                and (after.st_mtime_ns == before.st_mtime_ns or after.st_size > before.st_size)
                and same_inode(path.lstat()), "original diagnostic Host log changed during read")
    return data, dict(device=before.st_dev, inode=before.st_ino, bytes=len(data),
                      sha256=hashlib.sha256(data).hexdigest())


def events(data, request):
    if request is None:
        return None, []
    key = request["key"]
    require(set(key) == set(KEY_FIELDS) and all(type(key[k]) is str for k in KEY_FIELDS[:2])
            and all(type(key[k]) is int and key[k] > 0 for k in KEY_FIELDS[2:]),
            "invalid original Selection request key")
    encoded = json.dumps({k: key[k] for k in KEY_FIELDS}, separators=(",", ":")).encode()
    operation = hashlib.sha256(encoded).hexdigest()
    found, guests = [], set()
    for line in data.split(b"\n")[:-1]:
        row = ENTRY.fullmatch(line)
        if row is None or row[1].decode() != operation:
            continue
        _, guest, stage, result = row.groups()
        require(stage in STAGES and (result != b"confirmed" or stage == b"worker-confirmation"),
                "invalid diagnostic phase for original Selection request")
        guests.add(guest)
        found.append(dict(stage=stage.decode(), result=result.decode()))
    require(len(guests) <= 1 and len(found) <= 64, "ambiguous original Selection diagnostic")
    return operation, found


def boundary_events(data, operation):
    if operation is None:
        return []
    found = []
    for line in data.split(b"\n")[:-1]:
        row = BOUNDARY_ENTRY.fullmatch(line)
        if row is None or row[1].decode() != operation:
            continue
        _, stage, result = row.groups()
        require(result in BOUNDARY_RESULTS.get(stage, ()), "invalid original Host freeze boundary")
        found.append(dict(stage=stage.decode(), result=result.decode()))
    require(len(found) <= 64, "original Host freeze boundaries exceed log budget")
    return found


def sync_directory(path):
    directory = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def archive(log, request, output):
    output = private(output, directory=True)
    data, source = log_snapshot(log)
    # Preserve the raw bytes first, including when the phase projection rejects.
    with (output / "host-0.log").open("xb") as dest:
        dest.write(data)
        dest.flush()
        os.fsync(dest.fileno())
    sync_directory(output)
    operation_sha256, observations = events(data, document(request) if request.exists() else None)
    boundaries = boundary_events(data, operation_sha256)
    with (output / "freeze-stages.json").open("x") as dest:
        json.dump(dict(source=source, operation_sha256=operation_sha256,
                       observations=observations, boundaries=boundaries), dest)
        dest.write("\n")
        dest.flush()
        os.fsync(dest.fileno())
    sync_directory(output)


if Path(__file__).name == "read-final-selection-inputs.py":
    _config = configuration()
    MEDIA = Path(_config["media"])
    GUEST, GUEST_TREE = _config["guest"], _config["guest_tree"]
    _guest = document(_config["ready"], _config["ready_sha256"])["guest"]
    ROOTFS, SEAL = _guest["rootfs_sha256"], _guest["seal_sha256"]


if __name__ == "__main__":
    os.umask(0o077)
    if Path(__file__).name == "media-admission.py":
        driver = private(OPERATOR / "checkout", directory=True)
        sys.path[:0] = [str(driver / "tests/system"), str(driver)]
        sys.exit(media_main())
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("log", type=Path)
    cli.add_argument("request", type=Path)
    cli.add_argument("output", type=Path)
    arguments = cli.parse_args()
    archive(arguments.log, arguments.request, arguments.output)
