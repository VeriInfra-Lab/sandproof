"""Exact private candidate mount, PID namespace and cgroup ownership."""

import ctypes
import errno
import os
from pathlib import Path
import shutil

from .checkpoint_linux import Candidate, Process, _pids, _wait, _workspace_matches
from .control import private_directory
from .linux import OVERLAY_PATH, _mount, _spawn_member, _write_control

UNSHARE = "/usr/bin/unshare"
ENV = {"LANG": "C", "PATH": "/usr/sbin:/usr/bin:/sbin:/bin"}
KEEPER = '/usr/sbin/ip link set lo up; mount --bind "$1" /work; exec /bin/sleep infinity'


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
        slot.mkdir(mode=0o700)
        for path in (root, upper, work):
            path.mkdir(mode=0o700)
        scope.mkdir()
        if self.limit_candidate is not None:
            self.limit_candidate(plan, scope)
        _mount(self.libc, "overlay", root, "overlay", options=options)

        def launch():
            argv = [UNSHARE, "--mount", "--pid", "--net", "--fork", "--kill-child",
                    "--mount-proc", "--propagation", "private", "--",
                    "/bin/sh", "-ec", KEEPER, "keeper", str(root)]
            os.execve(UNSHARE, argv, ENV)

        _spawn_member(scope, launch)
        candidate = None

        def present():
            nonlocal candidate
            candidate = self.lookup(plan)
            if candidate is None:
                return False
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
        return Candidate(keepers[0], scope, slot / "root")

    def retire(self, plan):
        slot, scope = self._paths(plan)
        if scope.exists():
            launchers = _pids(scope)
            _write_control(scope / "cgroup.kill", b"1")
            _wait(lambda: dict(line.split() for line in
                               (scope / "cgroup.events").read_text().splitlines())["populated"] == "0")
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
        return not scope.exists() and not slot.exists()

    def absent(self, plan):
        slot, scope = self._paths(plan)
        return not scope.exists() and not slot.exists()
