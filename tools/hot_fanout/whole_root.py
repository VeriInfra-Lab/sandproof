"""Protected whole-root source and mount policy for the standard physical path.

The read-only lower, single overlay, pivot and CRIU root mapping follow DeltaBox
root_sandbox.py at 1054de552758229f34daebd34f696da0d56e7919 (MIT, DELTABOX-LICENSE).
The management root, socket, tools and journals remain outside the branch.
"""

from contextlib import ExitStack
from dataclasses import asdict
import ctypes
import hashlib
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile

from . import btrfs_delta
from .control import private_directory, sync_directory
from .linux import (CLONE_NEWNS, CLONE_NEWPID, MS_NODEV, MS_NOSUID,
                    MS_PRIVATE, MS_REC, WHOLE_ROOT_SCOPE, _checked, _enter_root, _mount, _mount_root_overlay,
                    _restrict, _spawn_member_fd, _wait_exit, pin_envd)

SCOPE = WHOLE_ROOT_SCOPE
ROOT = Path("/var/lib/sandproof-whole-root")
BASE_IMAGE = Path("/opt/sandproof-hot-fanout/whole-root.ext4")
LOWER = ROOT / "base"
MERGED = ROOT / "root"
KEEPER = ROOT / "keeper.json"
UPPER_SUBVOL = ROOT / "branch-source"
WORKERS = Path("/sys/fs/cgroup/sandproof-whole-root-work")
SDK = Path("/sys/fs/cgroup/sandproof-whole-root-sdk")
ENVD = "/usr/local/bin/envd"
WORKER = Path("/usr/lib/sandproof-checkpoint/gate-a-worker.py")
NESTED = Path("/work/checkpoint-probe-" + "b" * 32)
ENV = {"PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
       "LANG": "C.UTF-8", "HOME": "/root"}
MOUNT_LIMIT = 1024**2
REBUILT = {"/proc": "proc", "/sys": "sysfs", "/dev": "tmpfs", "/dev/pts": "devpts",
           "/dev/shm": "tmpfs", "/run": "tmpfs"}
CRIU_PID_LABEL = "sandproof-pid"
_OPEN_TREE = 428
_MOVE_MOUNT = 429
_AT_FDCWD = -100
_OPEN_TREE_CLONE = 1
_AT_SYMLINK_NOFOLLOW = 0x100
_AT_NO_AUTOMOUNT = 0x800
_MOVE_MOUNT_F_EMPTY_PATH = 4


def criu_mount_options(root=None, local_mounts=None):
    """Use only the root and mounts recreated by the protected boot policy."""
    for path in ("/", *REBUILT):
        name = "sandproof-root" if path == "/" else "sandproof" + path.replace("/", "-")
        if root is None:
            yield from ("--external", f"mnt[{path}]:{name}")
        else:
            source = root if path == "/" else local_mounts / path[1:].replace("/", "-")
            yield from ("--external", f"mnt[{name}]:{source}")


def localize_restore_mounts(keeper_mount, keeper_root, local_mounts):
    """Bring only the candidate's runtime mounts into the CRIU tool namespace."""
    libc = ctypes.CDLL(None, use_errno=True)
    libc.syscall.restype = ctypes.c_long
    with ExitStack() as stack:
        manager = os.open("/proc/self/ns/mnt", os.O_RDONLY | os.O_CLOEXEC)
        stack.callback(os.close, manager)
        clones = {}
        _checked(libc.setns(keeper_mount, CLONE_NEWNS), "enter candidate mount namespace")
        for path in REBUILT:
            fd = libc.syscall(_OPEN_TREE, keeper_root, os.fsencode(path[1:]),
                              _OPEN_TREE_CLONE | os.O_CLOEXEC | _AT_NO_AUTOMOUNT | _AT_SYMLINK_NOFOLLOW)
            _checked(fd, "clone candidate runtime mount")
            stack.callback(os.close, fd)
            clones[path] = fd
        _checked(libc.setns(manager, CLONE_NEWNS), "return to restore management namespace")
        _checked(libc.unshare(CLONE_NEWNS), "isolate restore mount sources")
        _mount(libc, None, "/", flags=MS_PRIVATE | MS_REC)
        for path, fd in clones.items():
            source = Path(local_mounts) / path[1:].replace("/", "-")
            _checked(libc.syscall(_MOVE_MOUNT, fd, b"", _AT_FDCWD, os.fsencode(source),
                                  _MOVE_MOUNT_F_EMPTY_PATH), "attach local candidate runtime mount")


def restore_mount_launcher(keeper_mount, keeper_root, local_mounts, marker=""):
    package_root = str(Path(__file__).resolve().parents[2])
    code = """
import os, sys
sys.path.insert(0, sys.argv[1])
from tools.hot_fanout.whole_root import localize_restore_mounts
keeper_mount, keeper_root = (int(fd) for fd in sys.argv[2:4])
try:
    localize_restore_mounts(keeper_mount, keeper_root, sys.argv[4])
except OSError as error:
    if sys.argv[5]:
        os.write(2, f"{sys.argv[5]} namespace_exec_error {error.errno or 0}\\n".encode())
    raise
os.close(keeper_mount)
os.close(keeper_root)
os.execv(sys.argv[6], sys.argv[6:])
"""
    return [sys.executable, "-I", "-B", "-c", code, package_root, str(keeper_mount),
            str(keeper_root), str(local_mounts), marker]


def _mounts(inventory):
    with inventory.open() as stream:
        raw = stream.read(MOUNT_LIMIT + 1)
    if len(raw) > MOUNT_LIMIT:
        raise ValueError("whole-root mount inventory exceeds its bound")
    for line in raw.splitlines():
        before, after = line.split(" - ", 1)
        _, _, device, root, target, options, *_ = before.split()
        filesystem, _, super_options = after.split()
        yield target, device, root, filesystem, options.split(","), super_options.split(",")


def validate_lower():
    mounts = tuple(_mounts(Path("/proc/self/mountinfo")))
    found = [mount for mount in mounts if mount[0] == str(LOWER)]
    if len(found) != 1:
        raise ValueError("whole-root template mount is absent or ambiguous")
    _, device, root, filesystem, options, super_options = found[0]
    if (root != "/" or filesystem != "ext4" or "ro" not in options or "ro" not in super_options
            or (Path("/sys/dev/block") / device / "loop/backing_file").read_text().strip() != str(BASE_IMAGE)
            or any(target.startswith(str(LOWER) + "/") or other == device and "rw" in flags
                   for target, other, _, _, flags, _ in mounts)):
        raise ValueError("whole-root template is not an independent read-only filesystem")


def matches(process, merged):
    try:
        return (process.current()
                and os.path.samestat(Path(f"/proc/{process.pid}/root").stat(), merged.stat())
                and process.current())
    except FileNotFoundError:
        return False


def mount_namespace(*processes):
    """Read the common mount namespace of the exact live processes."""
    if not all(process.current() for process in processes):
        return None
    namespaces = {Path(f"/proc/{process.pid}/ns/mnt").stat().st_ino for process in processes}
    if len(namespaces) == 1 and all(process.current() for process in processes):
        return namespaces.pop()
    return None


def same_mount_namespace(*processes):
    return mount_namespace(*processes) is not None


def validate_view(init, merged):
    """Validate the effective namespace and the mount-free view used for sealing."""
    if not matches(init, merged):
        raise ValueError("whole-root keeper no longer owns its overlay")
    parent = tuple(_mounts(Path("/proc/self/mountinfo")))
    visible = [mount for mount in parent if mount[0] == str(merged)]
    if (len(visible) != 1 or visible[0][2:4] != ("/", "overlay")
            or any(target.startswith(str(merged) + "/") for target, *_ in parent)):
        raise ValueError("whole-root seal view is ambiguous or has submounts")
    member = tuple(_mounts(Path(f"/proc/{init.pid}/mountinfo")))
    actual = {}
    for target, device, root, filesystem, options, _ in member:
        if target in actual or root != "/":
            raise ValueError("whole-root mount is shadowed or external")
        if target == "/" and (device != visible[0][1] or "rw" not in options):
            raise ValueError("whole-root mount device changed")
        if target == "/sys" and "ro" not in options:
            raise ValueError("whole-root sysfs is not read-only")
        actual[target] = filesystem
    if actual != {"/": "overlay", **REBUILT} or not init.current():
        raise ValueError("whole-root rebuilt mount policy does not match")


def keeper():
    from .checkpoint_linux import Process

    with KEEPER.open() as stream:
        identity = Process(**json.load(stream))
    if identity.pid_namespace == Path("/proc/self/ns/pid").stat().st_ino:
        raise ValueError("whole-root keeper is outside its PID namespace")
    validate_view(identity, MERGED)
    validate_lower()
    return identity


def _init(libc, ready):
    _checked(libc.unshare(CLONE_NEWNS), "create whole-root mount namespace")
    _mount(libc, None, "/", flags=MS_PRIVATE | MS_REC)
    last_cap = int(Path("/proc/sys/kernel/cap_last_cap").read_text())
    _enter_root(libc, MERGED, last_cap, whole_root=True)
    # PID 1 can inherit orphaned command children. Reap without keeping a
    # descriptor into the management filesystem or exposing a command server.
    signal.signal(signal.SIGCHLD, signal.SIG_IGN)
    if os.write(ready, b"1") != 1:
        raise OSError("short whole-root keeper readiness write")
    os.close(ready)
    while True:
        signal.pause()


def upper_dir():
    """Return the active whole-root upper directory (Btrfs subvolume upper or legacy upper)."""
    branch_upper = UPPER_SUBVOL / "upper"
    if (UPPER_SUBVOL / btrfs_delta.BRANCH_MARKER).exists() and branch_upper.is_dir():
        return branch_upper
    return ROOT / "upper"


def _mount_btrfs_root_overlay(libc, merged, lowers, branch, *, flags=0):
    options = (f"lowerdir={':'.join(map(str, lowers))},upperdir={branch.upper},"
               f"workdir={branch.work},index=off,metacopy=off,redirect_dir=off")
    if len(os.fsencode(options)) >= os.sysconf("SC_PAGE_SIZE"):
        raise ValueError("whole-root overlay paths exceed kernel option limit")
    _mount(libc, "overlay", merged, "overlay", flags=flags, options=options)
    return merged


def start(template_digest, *, acceptance_probe=False, capture_mode="stable"):
    from .checkpoint_linux import Process

    if capture_mode not in ("stable", "btrfs_delta"):
        raise ValueError("invalid whole-root capture mode")
    ROOT.mkdir(mode=0o700)
    private_directory(ROOT)
    with BASE_IMAGE.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != template_digest:
            raise ValueError("whole-root template digest changed")
    LOWER.mkdir(mode=0o700)
    subprocess.run(["/usr/bin/mount", "-t", "ext4", "-o", "loop,ro,noload,nodev,nosuid",
                    str(BASE_IMAGE), str(LOWER)], check=True, timeout=15)
    validate_lower()
    libc = ctypes.CDLL(None, use_errno=True)
    if capture_mode == "btrfs_delta":
        branch = btrfs_delta.init_branch_upper(ROOT, "source")
        MERGED.mkdir(mode=0o700)
        upper = branch.upper
    else:
        for name in ("upper", "work", "root"):
            (ROOT / name).mkdir(mode=0o700)
        upper = ROOT / "upper"
        branch = None
    lower_info = LOWER.stat()
    os.chown(upper, lower_info.st_uid, lower_info.st_gid)
    upper.chmod(lower_info.st_mode & 0o7777)
    for attribute in os.listxattr(LOWER):
        os.setxattr(upper, attribute, os.getxattr(LOWER, attribute))
    if branch is not None:
        _mount_btrfs_root_overlay(libc, MERGED, (LOWER,), branch, flags=MS_NODEV | MS_NOSUID)
    else:
        _mount_root_overlay(libc, ROOT, (LOWER,), flags=MS_NODEV | MS_NOSUID)
    if acceptance_probe:
        _install_probe_files()
    for scope in (WORKERS, SDK):
        scope.mkdir()
    _checked(libc.unshare(CLONE_NEWPID), "create whole-root PID namespace")
    read_fd, ready = os.pipe2(os.O_CLOEXEC)
    pid = os.fork()
    if pid == 0:
        os.close(read_fd)
        try:
            _init(libc, ready)
        finally:
            os._exit(1)
    os.close(ready)
    with os.fdopen(read_fd, "rb") as stream:
        if stream.read(1) != b"1":
            raise OSError("whole-root keeper failed during boot")
    identity = Process.read(pid)
    validate_view(identity, MERGED)
    stage = KEEPER.with_suffix(".new")
    with stage.open("x", encoding="utf-8") as stream:
        json.dump(asdict(identity), stream)
        stream.flush()
        os.fsync(stream.fileno())
    stage.replace(KEEPER)
    sync_directory(ROOT)
    address = os.environ.get("NOTIFY_SOCKET")
    if not address:
        raise ValueError("whole-root source must be started by its boot service")
    if address.startswith("@"):
        address = "\0" + address[1:]
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notify:
        notify.sendto(b"READY=1", address)
    # A terminated keeper loses its PID namespace and attached user members.
    return max(1, _wait_exit(pid))


def _install_probe_files():
    root = MERGED / NESTED.relative_to("/")
    root.parent.mkdir(mode=0o755, exist_ok=True)
    if root.parent.resolve(strict=True) != root.parent:
        raise ValueError("whole-root template workspace is not canonical")
    root.mkdir(mode=0o700)
    os.chown(root, 1000, 1000)
    for name, data in (("marker", "twelve"), ("cursor", "abcdefghijklmnopqrstuvwxyz0123456789")):
        with (root / name).open("x", encoding="ascii") as target:
            os.fchown(target.fileno(), 1000, 1000)
            target.write(data)


def enter(role):
    from .checkpoint_linux import Process, _process_directory, _wait
    from .workspace_registry import SOURCE_ENVD_SHA256, _protected

    identity = None

    def ready():
        nonlocal identity
        if not KEEPER.exists():
            return False
        identity = keeper()
        return True

    _wait(ready)
    if role == "envd":
        argv, scope = [ENVD, "-verbose", "-no-cgroups"], SDK
    elif role == "worker":
        argv = ["/usr/bin/python3", "-I", "-B", "-c", WORKER.read_text(), str(NESTED), "0"]
        scope = WORKERS
    else:
        raise ValueError("unknown whole-root member role")

    last_cap = int(Path("/proc/sys/kernel/cap_last_cap").read_text())
    libc = ctypes.CDLL(None, use_errno=True)
    with _process_directory(identity.pid) as process, ExitStack() as stack:
        # Only the management mount namespace exposes these reserved leaves.
        # Pin the exact leaf before setns consumes that view.
        scope = _protected(scope, cgroup=True)
        original_scope = scope.stat(follow_symlinks=False)
        scope_fd = os.open(scope, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC | os.O_NOFOLLOW)
        stack.callback(os.close, scope_fd)
        if not os.path.samestat(original_scope, os.fstat(scope_fd)):
            raise OSError("whole-root member cgroup changed during startup")

        def pin(path, flags):
            fd = os.open(path, flags | os.O_CLOEXEC, dir_fd=process)
            stack.callback(os.close, fd)
            return fd

        root = pin("root", os.O_PATH | os.O_DIRECTORY)
        mount = pin("ns/mnt", os.O_RDONLY)
        pid_ns = pin("ns/pid", os.O_RDONLY)
        envd = None
        if role == "envd":
            envd = pin_envd(Path(f"/proc/self/fd/{root}") / ENVD.lstrip("/"), SOURCE_ENVD_SHA256)
            stack.callback(os.close, envd)
        if (identity != Process._read_directory(identity.pid, process)
                or os.fstat(pid_ns).st_ino != identity.pid_namespace
                or not os.path.samestat(os.fstat(root), MERGED.stat())):
            raise ProcessLookupError("whole-root keeper changed during member startup")
        _checked(libc.setns(mount, CLONE_NEWNS), "enter whole-root mount namespace")
        _checked(libc.setns(pid_ns, CLONE_NEWPID), "enter whole-root PID namespace")

        def launch():
            for handle in (mount, pid_ns, process):
                os.close(handle)
            os.fchdir(root)
            os.chroot(".")
            os.close(root)
            os.chdir("/")
            _restrict(libc, last_cap)
            devnull = os.open("/dev/null", os.O_RDWR | os.O_CLOEXEC)
            try:
                for standard in (0, 1, 2):
                    os.dup2(devnull, standard)
            finally:
                os.close(devnull)
            environment = dict(ENV)
            if role == "worker":
                # CRIU must see a session leader inside the worker's PID namespace.
                os.setsid()
                os.setgroups([])
                os.setgid(1000)
                os.setuid(1000)
                os.chdir("/work")
                environment["HOME"] = "/home/ubuntu"
            os.execve(argv[0] if envd is None else envd, argv, environment)

        child = _spawn_member_fd(scope_fd, launch)
    return max(0, _wait_exit(child))


def cli(args):
    if len(args) == 2 and args[0] == "whole-root-init":
        return start(args[1])
    if len(args) == 3 and args[0] == "whole-root-init" and args[2] == "--acceptance-probe":
        return start(args[1], acceptance_probe=True)
    if len(args) == 1 and args[0] in ("envd", "worker"):
        return enter(args[0])
    raise ValueError("unknown protected whole-root command")


def write_root_volume(source, output, length):
    """Copy the frozen merged view to ext4 using kernel filesystem writes."""
    from .checkpoint import CaptureFailure
    from .checkpoint_linux import CheckpointToolExit, ToolExitUnknown, _run_tool

    def seal_tool(tool, argv):
        try:
            _run_tool(argv, timeout=120, require_group_exit=True)
        except ToolExitUnknown:
            raise
        except OSError as error:
            if tool == "root-copy" and isinstance(error, CheckpointToolExit):
                tool = {70: "root-copy-mount", 71: "root-copy-prepare",
                        72: "root-copy-cp", 73: "root-copy-unmount"}.get(error.exit_status, tool)
            raise CaptureFailure("seal-stable-root", error, tool=tool) from error

    private = source.parent.stat(follow_symlinks=False)
    if (source.resolve(strict=True) != source or private.st_uid != 0 or private.st_mode & 0o077
            or type(length) is not int or length < 1024**2 or length % 4096):
        raise ValueError("invalid whole-root seal geometry")
    with output.open("xb") as stream:
        stream.truncate(length)
    seal_tool("root-mke2fs", ["/usr/sbin/mke2fs", "-q", "-F", "-t", "ext4", "-b", "4096",
                            "-E", "nodiscard,lazy_itable_init=0,lazy_journal_init=0", str(output)])

    # The mount is visible only to this tool group. Even a failed copy or a
    # killed group cannot leave a mount over the material staging directory.
    with tempfile.TemporaryDirectory(prefix="seal-", dir=source.parent) as directory:
        argv = ["/usr/bin/unshare", "--mount", "--propagation", "private", "--", "/bin/sh", "-ec",
                '/usr/bin/mount -t ext4 -o loop,nodev,nosuid,noexec "$1" "$2" || exit 70\n'
                'rmdir "$2/lost+found" || exit 71\n'
                '/usr/bin/cp -aTx --preserve=mode,ownership,timestamps,links,xattr "$3" "$2" || exit 72\n'
                '/usr/bin/umount "$2" || exit 73',
                "seal-root", str(output), directory, str(source)]
        seal_tool("root-copy", argv)
    seal_tool("root-e2fsck", ["/usr/sbin/e2fsck", "-fn", str(output)])


def write_btrfs_delta_volume(snap_ro, output, *, parent_snap_ro=None, mode="tar_zstd"):
    """Pack an immutable Btrfs upper/ snapshot into a compact delta archive."""
    from .checkpoint import CaptureFailure

    try:
        return btrfs_delta.pack_delta_archive(
            snap_ro, output, parent_snap_ro=parent_snap_ro, mode=mode
        )
    except (OSError, ValueError) as error:
        raise CaptureFailure("pack-btrfs-delta", error, tool="btrfs-delta") from error
