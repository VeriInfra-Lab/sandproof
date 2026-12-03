"""Exact private candidate mount, PID namespace and cgroup ownership."""

import ctypes
import errno
import os
from pathlib import Path
import shutil
import signal
import stat
import sys

from .checkpoint_linux import Candidate, Process, _pids, _wait, _workspace_matches, candidate_leaves, candidate_members
from .control import private_directory
from .linux import (MS_NODEV, MS_NOSUID, OVERLAY_PATH, WHOLE_ROOT_SCOPE, _mount, _pivot, _root_runtime_mounts,
                    _spawn_member, _whole_root_matches, _write_control)

UNSHARE = "/usr/bin/unshare"
ENV = {"LANG": "C", "PATH": "/usr/sbin:/usr/bin:/sbin:/bin"}
KEEPER = '/usr/sbin/ip link set lo up; mount --bind "$1" /work; exec /bin/sleep infinity'
WHOLE_ROOT_KEEPER = '/usr/sbin/ip link set lo up; exec "$@"'


def _keep_whole_root(root):
    libc = ctypes.CDLL(None, use_errno=True)
    os.chdir(root)
    _pivot(libc)
    _root_runtime_mounts(libc, whole_root=True)
    signal.signal(signal.SIGCHLD, signal.SIG_IGN)
    while True:
        signal.pause()


def _whole_root_ready(process, merged):
    if not _whole_root_matches(process, merged):
        return False
    try:
        with Path(f"/proc/{process.pid}/mountinfo").open() as info:
            text = info.read(1024 * 1024 + 1)
    except FileNotFoundError:
        return False
    if len(text) > 1024 * 1024:
        return False
    # /sys is mounted last. Seeing the exact mount and the same live keeper
    # distinguishes the finished root from the interval after pivot_root.
    for row in text.splitlines():
        mount, _, details = row.partition(" - ")
        fields = mount.split()
        if (fields[4:5] == ["/sys"] and details.split()[:1] == ["sysfs"]
                and "ro" in fields[5].split(",")):
            return _whole_root_matches(process, merged)
    return False


def _preserve_root_metadata(lower, upper):
    info = lower.stat(follow_symlinks=False)
    os.chown(upper, info.st_uid, info.st_gid, follow_symlinks=False)
    upper.chmod(stat.S_IMODE(info.st_mode))
    for name in os.listxattr(lower, follow_symlinks=False):
        if name.startswith(("trusted.overlay.", "user.overlay.")):
            raise ValueError("internal overlay xattr on an archived root")
        os.setxattr(upper, name, os.getxattr(lower, name, follow_symlinks=False), follow_symlinks=False)
    os.utime(upper, ns=(info.st_atime_ns, info.st_mtime_ns), follow_symlinks=False)


class CandidateScopes:
    def __init__(self, directory, cgroups):
        self.directory = Path(directory)
        self.cgroups = Path(cgroups)
        private_directory(self.directory)
        if (self.directory.resolve() != self.directory
                or self.cgroups.resolve(strict=True) != self.cgroups
                or not (self.cgroups / "cgroup.controllers").is_file()):
            raise ValueError("private candidate scopes require canonical cgroup v2 paths")
        self.libc = ctypes.CDLL(None, use_errno=True)
        self.limit_candidate = None

    def _paths(self, plan):
        return self.directory / plan.candidate_id, self.cgroups / plan.candidate_id

    def start(self, plan, material):
        slot, scope = self._paths(plan)
        root = slot / "root"
        upper, work = slot / "upper", slot / "work"
        lowers = material.lowers
        if not lowers or any(not OVERLAY_PATH.fullmatch(str(path)) or path.resolve() != path
                             for path in (root, upper, work, *lowers)):
            raise ValueError("invalid private candidate overlay")
        options = (f"lowerdir={':'.join(map(str, lowers))},upperdir={upper},workdir={work},"
                   "index=off,metacopy=off,redirect_dir=off")
        if len(os.fsencode(options)) >= os.sysconf("SC_PAGE_SIZE"):
            raise ValueError("candidate mount options exceed kernel limit")
        # The leftmost lower is the effective archived root. OverlayFS exposes
        # the upper root's mode, even when the upper has no workspace entries.
        archived_root_mode = stat.S_IMODE(lowers[0].stat(follow_symlinks=False).st_mode)
        whole_root = plan.scope == WHOLE_ROOT_SCOPE
        for path, mode in ((slot, 0o700), (root, 0o700), (upper, archived_root_mode), (work, 0o700)):
            path.mkdir(mode=0o700)
            path.chmod(mode)
        if whole_root:
            _preserve_root_metadata(lowers[0], upper)
        scope.mkdir()
        if self.limit_candidate is not None:
            self.limit_candidate(plan, scope)
        if whole_root:
            _mount(self.libc, "overlay", root, "overlay", flags=MS_NODEV | MS_NOSUID, options=options)
        else:
            _mount(self.libc, "overlay", root, "overlay", options=options)

        def launch():
            argv = [UNSHARE, "--mount", "--pid", "--net", "--fork", "--kill-child",
                    "--propagation", "private"]
            if whole_root:
                package_root = str(Path(__file__).resolve().parents[2])
                code = ("import sys; sys.path.insert(0, sys.argv[1]); "
                        "from tools.hot_fanout.checkpoint_candidate import _keep_whole_root; "
                        "_keep_whole_root(sys.argv[2])")
                argv.extend(["--", "/bin/sh", "-ec", WHOLE_ROOT_KEEPER, "keeper",
                             sys.executable, "-I", "-B", "-c", code, package_root, str(root)])
            else:
                argv.extend(["--mount-proc", "--", "/bin/sh", "-ec", KEEPER, "keeper", str(root)])
            os.execve(UNSHARE, argv, ENV)

        _spawn_member(scope, launch)
        candidate = None

        def present():
            nonlocal candidate
            candidate = self.lookup(plan)
            if candidate is None:
                return False
            if whole_root:
                return _whole_root_ready(candidate.init, root)
            return _workspace_matches(candidate.init, root)

        _wait(present)
        return candidate

    def lookup(self, plan):
        slot, scope = self._paths(plan)
        if not scope.exists():
            return None
        own_ns = Path("/proc/self/ns/pid").stat().st_ino
        keepers = []
        for pid in _pids(scope):
            try:
                process = Process.read(pid)
                if process.pid_namespace == own_ns:
                    continue
                values = next(line.split()[1:] for line in
                              (Path("/proc") / str(pid) / "status").read_text().splitlines()
                              if line.startswith("NSpid:"))
            except (FileNotFoundError, ProcessLookupError, StopIteration):
                continue
            if values[-1] == "1" and process.current():
                keepers.append(process)
        if len(keepers) != 1:
            return None
        return Candidate(keepers[0], scope, slot / "root",
                         "/" if plan.scope == WHOLE_ROOT_SCOPE else "/work")

    def retire(self, plan):
        slot, scope = self._paths(plan)
        if scope.exists():
            leaves = candidate_leaves(scope)
            launchers = candidate_members(scope)
            _write_control(scope / "cgroup.kill", b"1")
            _wait(lambda: dict(line.split() for line in
                               (scope / "cgroup.events").read_text().splitlines())["populated"] == "0")
            for leaf in leaves:
                leaf.rmdir()
            scope.rmdir()
            # Reap only direct children of this owner from this scope.
            for pid in launchers:
                try:
                    os.waitpid(pid, os.WNOHANG)
                except ChildProcessError:
                    pass
        if slot.exists():
            if self.libc.umount2(os.fsencode(slot / "root"), 0) < 0:
                error = ctypes.get_errno()
                if error not in (errno.EINVAL, errno.ENOENT):
                    raise OSError(error, "unmount private checkpoint workspace")
            shutil.rmtree(slot)
        return all(not path.exists() and not path.is_symlink() for path in (scope, slot))

    def absent(self, plan):
        slot, scope = self._paths(plan)
        return all(not path.exists() and not path.is_symlink() for path in (scope, slot))
