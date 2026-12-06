from pathlib import Path
from contextlib import ExitStack, contextmanager
import errno
import hashlib
import json
import os
import socket
import subprocess
import sys
import tempfile
from threading import Event
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, Mock, patch

from tools import build_workspace_product_guest as product
from tools.hot_fanout.checkpoint import CheckpointGuest, Plan
from tools.hot_fanout.checkpoint_fork import HistoricalForkGuest
from tools.hot_fanout.checkpoint_linux import Process, Source, probe_workspace_tools
from tools.hot_fanout.prepared import _workspace_capability
from tools.hot_fanout.service import _dispatch, _read_frame, _write_frame, serve_from_checkpoint
from tools.hot_fanout.whole_vm import WholeVmGuest
from tools.hot_fanout import gate_a_health, gate_a_worker
from tools.hot_fanout.workspace_registry import OBSERVE, REGISTER, Registration, WorkspaceRegistry
from tools.tests.test_checkpoint_guest import Effects, SAMPLES


class WorkspaceStartupTests(unittest.TestCase):
    def test_whole_vm_rebind_requires_the_rotated_sdk_network_namespace(self):
        from tools.hot_fanout import workspace_registry as module

        original = object.__new__(WorkspaceRegistry)
        keeper = Process(41, 42, 43)
        sdk = Process(51, 52, 43)
        plan = Mock(target="selected-branch")
        plan.wire.return_value = {"operation_id": "prepare-selected"}
        old = {"pid": 21, "start_ticks": 22, "pid_namespace": 43}
        new = {"pid": sdk.pid, "start_ticks": sdk.start_ticks, "pid_namespace": sdk.pid_namespace}
        row = {"keeper": {"pid": keeper.pid, "start_ticks": keeper.start_ticks,
                          "pid_namespace": keeper.pid_namespace},
               "phase": "available", "plan": plan.wire(), "sdk": old}
        entry = SimpleNamespace(source=object(), sdk=sdk, gate=Path("/synthetic/cgroup"),
                                port=31000, retirement_keeper=keeper)
        original._selected = Mock(return_value=row)
        original._selected_entry = Mock(return_value=entry)
        original._selected_key = Mock(return_value="selected")
        original._sdk_matches = Mock(return_value=True)
        original._save = Mock()

        with (patch.object(Process, "current", return_value=True),
              patch.object(module, "_pids", return_value={sdk.pid}),
              patch.object(module, "source_matches", return_value=True),
              patch.object(module, "_owns_tcp_listener") as listener):
            listener.side_effect = lambda _gate, _port, **opts: opts.get("network_pid") == sdk.pid
            original.rebind_whole_vm_sdk(plan, old, {"envd": new})
            listener.assert_called_once_with(entry.gate, entry.port, observe=True, network_pid=sdk.pid)
            original._save.assert_called_once_with("selected", dict(row, sdk=new))

            original._save.reset_mock()
            original._selected.return_value = dict(row, sdk=new)
            original.rebind_whole_vm_sdk(plan, old, {"envd": new})
            original._save.assert_not_called()

            original._selected.return_value = row
            listener.side_effect = None
            listener.return_value = False
            with self.assertRaisesRegex(ValueError, "rotated selected source is not current"):
                original.rebind_whole_vm_sdk(plan, old, {"envd": new})
            original._save.assert_not_called()

    def test_branch_save_requires_pinned_criu_legacy_netfilter_inputs(self):
        source = Path("verified-legacy-helpers")
        good = "a" * 64
        product._validate_criu_legacy_netfilter(True, source, good)
        product._validate_criu_legacy_netfilter(False, None, None)
        for enabled, path, pin in ((True, None, None), (True, source, None),
                                   (True, None, good), (True, source, "wrong"),
                                   (False, source, good), (False, None, good)):
            with self.subTest(enabled=enabled, path=path, pin=pin), self.assertRaises(ValueError):
                product._validate_criu_legacy_netfilter(enabled, path, pin)

    def test_criu_legacy_netfilter_preserves_backend_and_only_installs_pinned_helpers(self):
        with (tempfile.TemporaryDirectory() as directory, patch.object(product, "debugfs") as debugfs):
            root = Path(directory)
            assets = root / "assets"
            assets.mkdir()
            payload = {}
            for name in product.LEGACY_NETFILTER_FILES:
                data = name.encode()
                (assets / name).write_bytes(data)
                payload[name] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
            manifest = assets / "manifest.json"
            manifest.write_text(json.dumps(payload))
            pin = hashlib.sha256(manifest.read_bytes()).hexdigest()

            disk = root / "outer"
            debugfs.return_value = ""
            items = product._criu_legacy_netfilter(disk, root, assets, pin)
            wrappers = {destination: path.read_text() for path, destination, _ in items
                        if destination.startswith("/usr/sbin/")}
            self.assertEqual(len(wrappers), 6)
            for name in product.LEGACY_NETFILTER_COMMANDS:
                command = wrappers["/usr/sbin/" + name]
                self.assertIn(f"--argv0 {name} ", command)
                self.assertIn('/xtables-legacy-multi "$@"', command)
            self.assertTrue(all(not destination.startswith("/work") for _, destination, _ in items))
            corrupt = root / "corrupt"
            corrupt.mkdir()
            (assets / "libxt_mark.so").write_bytes(b"changed")
            with self.assertRaises(ValueError):
                product._criu_legacy_netfilter(disk, corrupt, assets, pin)
            existing = root / "existing"
            existing.mkdir()
            debugfs.return_value = "Inode: 123"
            with self.assertRaisesRegex(ValueError, "already exists"):
                product._criu_legacy_netfilter(disk, existing, assets, pin)

    def test_whole_root_builder_requires_explicit_four_import_staging(self):
        with (tempfile.TemporaryDirectory() as directory,
              patch.object(product, "debugfs", return_value="ubuntu:x:1000:1000:\n")):
            scratch = Path(directory)
            root_bytes = 1536 * 1024**2
            process_bytes = 64 * 1024**2
            for slots in (None, 4):
                with self.subTest(slots=slots):
                    options = {} if slots is None else {"import_slots": slots}
                    [(profile, _, _), *_] = product._isolated_gate_a(
                        scratch / "disk", scratch, historical=True, root_bytes=root_bytes, **options)
                    expected = (2 if slots is None else slots) * (root_bytes + process_bytes)
                    config = json.loads(profile.read_bytes())
                    self.assertEqual(config["max_bytes"], expected)
                    self.assertEqual(config.get("staging_runtime_reserve_bytes"),
                                     root_bytes + process_bytes if slots == 4 else None)

    def test_branch_save_keeps_both_original_imports_under_exact_whole_root_geometry(self):
        from tools.hot_fanout.checkpoint_material import CheckpointMaterials

        mib = 1024**2
        material_bytes = 1600 * mib
        with (tempfile.TemporaryDirectory() as directory,
              patch.object(product, "debugfs", return_value="ubuntu:x:1000:1000:\n")):
            scratch = Path(directory)
            [(profile, _, _), *_] = product._isolated_gate_a(
                scratch / "disk", scratch, historical=True, restore_resources=True,
                root_bytes=1536 * mib, capture_slots=1)
            current = json.loads(profile.read_bytes())
            self.assertEqual(current["restore_resources"]["disk_bytes"], material_bytes)
            self.assertEqual(current["restore_resources"]["pool_memory_bytes"], 512 * mib)
            self.assertEqual(current["max_bytes"], 3 * material_bytes)
            self.assertEqual(current["staging_runtime_reserve_bytes"], material_bytes)
            old = dict(current, max_bytes=2 * material_bytes)
            del old["staging_runtime_reserve_bytes"]
            old_registry = WorkspaceRegistry(scratch / "old", old)
            new_registry = WorkspaceRegistry(scratch / "new", current)
            backing = scratch / "material"
            old_staging = CheckpointMaterials(backing, max_bytes=old["max_bytes"],
                                             volume_sizes=old_registry.volume_sizes)
            new_staging = CheckpointMaterials(
                backing, max_bytes=current["max_bytes"], volume_sizes=new_registry.volume_sizes,
                runtime_reserve_bytes=current["staging_runtime_reserve_bytes"])
            roots = (backing / "capture-images", backing / "merged")
            plan = SimpleNamespace(max_material_bytes=material_bytes)
            old_staging.require_capacity(plan, roots)
            for label in ("left", "right"):
                mount_backing = backing / label
                mount_backing.mkdir(mode=0o700)
                for name, size in zip(("process", "layer-00"), old_registry.volume_sizes(plan, roots)):
                    with (mount_backing / f"{name}.ext4").open("xb") as stream:
                        stream.truncate(size)
            with patch("tools.hot_fanout.checkpoint_material.os.statvfs") as stat:
                with self.assertRaisesRegex(ValueError, "staging capacity unavailable"):
                    old_staging.require_capacity(plan, roots)
                stat.assert_not_called()
                available = 2 * material_bytes
                stat.return_value = SimpleNamespace(f_bavail=available, f_frsize=1)
                new_staging.require_capacity(plan, roots)
                with self.assertRaisesRegex(ValueError, "volume exceeds reserved budget"):
                    new_staging.require_capacity(SimpleNamespace(max_material_bytes=material_bytes - 1), roots)
                stat.return_value = SimpleNamespace(f_bavail=available - 1, f_frsize=1)
                with self.assertRaisesRegex(ValueError, "protected runtime reserve"):
                    new_staging.require_capacity(plan, roots)
                self.assertEqual({slot.name for slot in backing.iterdir()}, {"left", "right"})

    @unittest.skipUnless(Path("/usr/sbin/mke2fs").is_file()
                         and Path("/usr/sbin/debugfs").is_file(), "requires e2fsprogs")
    def test_whole_root_staging_checks_final_ext4_without_reserved_blocks(self):
        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory)
            profile = scratch / "workspace.json"
            profile.write_text(json.dumps({
                "root_volume_bytes": 7 * 1024**2,
                "volume_bytes": 1024**2,
                "max_bytes": 32 * 1024**2,
                "staging_runtime_reserve_bytes": 8 * 1024**2,
            }))
            for disk_mib, admitted in ((32, False), (40, False), (56, True)):
                with self.subTest(disk_mib=disk_mib):
                    disk = scratch / f"root-{disk_mib}.ext4"
                    with disk.open("xb") as stream:
                        stream.truncate(disk_mib * 1024**2)
                    subprocess.run(["/usr/sbin/mke2fs", "-q", "-F", "-t", "ext4", str(disk)],
                                   check=True, capture_output=True)
                    product.debugfs(disk, "mkdir /etc", writable=True)
                    product.debugfs(disk, "mkdir " + product.PRODUCT_CONFIG, writable=True)
                    product.put_file(disk, profile, product.PRODUCT_CONFIG + "/workspace.json", 0o400)
                    with self.assertRaisesRegex(ValueError, "differs from the protected profile"):
                        product._whole_root_staging_capacity(disk, 2)
                    if admitted:
                        result = product._whole_root_staging_capacity(disk, 4)
                        self.assertEqual(result["max_bytes"], 32 * 1024**2)
                        self.assertEqual(result["runtime_reserve_bytes"], 8 * 1024**2)
                        self.assertGreaterEqual(result["sealed_available_bytes"],
                                                result["max_bytes"] + result["runtime_reserve_bytes"])
                        profile.write_text(json.dumps({
                            "root_volume_bytes": 7 * 1024**2,
                            "volume_bytes": 1024**2,
                            "max_bytes": 24 * 1024**2,
                            "staging_runtime_reserve_bytes": 8 * 1024**2,
                        }))
                        product.debugfs(disk, "rm " + product.PRODUCT_CONFIG + "/workspace.json", writable=True)
                        product.put_file(disk, profile, product.PRODUCT_CONFIG + "/workspace.json", 0o400)
                        branch_save = product._whole_root_staging_capacity(disk, 2, capture_slots=1)
                        self.assertEqual((branch_save["import_slots"], branch_save["capture_slots"]), (2, 1))
                        self.assertEqual(branch_save["max_bytes"], 24 * 1024**2)
                    else:
                        with self.assertRaisesRegex(ValueError, "cannot stage"):
                            product._whole_root_staging_capacity(disk, 4)

    def test_fourth_import_preserves_measured_runtime_staging_reserve(self):
        from tools.hot_fanout.checkpoint_material import CheckpointMaterials

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            materials = CheckpointMaterials(root, max_bytes=32, volume_sizes=None,
                                            runtime_reserve_bytes=8)
            for index in range(3):
                staged = root / str(index)
                staged.mkdir(mode=0o700)
                (staged / "original.ext4").write_bytes(b"12345678")
            plan = SimpleNamespace(max_material_bytes=8)
            with patch("tools.hot_fanout.checkpoint_material.os.statvfs") as stat:
                stat.return_value = SimpleNamespace(f_bavail=15, f_frsize=1)
                with self.assertRaisesRegex(ValueError, "protected runtime reserve"):
                    materials._check_budget(plan, (1, 7))
                stat.return_value = SimpleNamespace(f_bavail=4, f_frsize=4)
                materials._check_budget(plan, (1, 7))
                stat.assert_called_with(root)

    def test_whole_root_members_pin_the_management_cgroup_before_setns(self):
        from tools.hot_fanout import whole_root

        for role, failed in (("envd", False), ("worker", False), ("envd", True), ("worker", True)):
            with self.subTest(role=role, failed=failed), tempfile.TemporaryDirectory() as temp:
                base = Path(temp).resolve()
                proc, sdk, work = (base / name for name in ("process", "sdk", "work"))
                for path in (proc / "root", proc / "ns", sdk, work):
                    path.mkdir(parents=True)
                for name in ("mnt", "pid"):
                    (proc / "ns" / name).touch()
                worker_script = base / "worker.py"
                worker_script.write_text("pass")
                identity = Process(1, 2, (proc / "ns/pid").stat().st_ino)
                expected = sdk if role == "envd" else work
                original_open = os.open
                scopes, transitions, children = [], [], []
                parent_sid = os.getsid(0)
                received, report = os.pipe()
                self.addCleanup(os.close, received)
                self.addCleanup(os.close, report)

                @contextmanager
                def process_dir(_):
                    fd = original_open(proc, os.O_RDONLY | os.O_DIRECTORY)
                    try:
                        yield fd
                    finally:
                        os.close(fd)

                def open_path(path, flags, *args, **kwargs):
                    if path == expected:
                        self.assertFalse(transitions, "opened management cgroup after setns")
                        self.assertTrue(flags & os.O_NOFOLLOW and flags & os.O_CLOEXEC)
                        fd = original_open(path, flags, *args, **kwargs)
                        scopes.append(fd)
                        return fd
                    return original_open(path, flags, *args, **kwargs)

                def setns(_fd, namespace):
                    transitions.append(namespace)
                    return 0

                def clone(fd, launch):
                    self.assertEqual(transitions, [whole_root.CLONE_NEWNS, whole_root.CLONE_NEWPID])
                    self.assertEqual(scopes, [fd])
                    self.assertTrue(os.path.samestat(os.fstat(fd), expected.stat()))
                    if failed:
                        raise OSError(errno.EPERM, "clone3 rejected")
                    child = os.fork()
                    if child == 0:
                        os.close(fd)
                        try:
                            launch()
                        finally:
                            os._exit(1)
                    children.append(child)
                    return child

                def observe_exec(*_):
                    identity = (os.getpid(), os.getsid(0), os.getpgrp())
                    os.write(report, json.dumps(identity).encode() + b"\n")
                    os._exit(0)

                module = "tools.hot_fanout"
                with (ExitStack() as child_setup,
                      patch.object(whole_root, "KEEPER", proc),
                      patch.object(whole_root, "keeper", return_value=identity),
                      patch.object(whole_root, "SDK", sdk), patch.object(whole_root, "WORKERS", work),
                      patch.object(whole_root, "WORKER", worker_script),
                      patch.object(whole_root, "MERGED", proc / "root"),
                      patch.object(whole_root, "pin_envd", side_effect=lambda *_: original_open(os.devnull, os.O_RDONLY)),
                      patch(f"{module}.checkpoint_linux._process_directory", process_dir),
                      patch.object(Process, "_read_directory", return_value=identity),
                      patch(f"{module}.workspace_registry._protected", side_effect=lambda path, **_: path) as validate,
                      patch.object(whole_root.os, "open", side_effect=open_path),
                      patch.object(whole_root.ctypes, "CDLL", return_value=SimpleNamespace(setns=setns)),
                      patch.object(whole_root, "_spawn_member_fd", side_effect=clone) as spawn,
                      patch.object(whole_root, "_wait_exit", wraps=whole_root._wait_exit) as wait):
                    child_setup.enter_context(patch.object(whole_root, "_restrict"))
                    for name in ("chroot", "chdir", "setgroups", "setgid", "setuid"):
                        child_setup.enter_context(patch.object(os, name))
                    child_setup.enter_context(patch.object(os, "execve", side_effect=observe_exec))
                    if failed:
                        with self.assertRaisesRegex(OSError, "clone3 rejected"):
                            whole_root.enter(role)
                        wait.assert_not_called()
                    else:
                        self.assertEqual(whole_root.enter(role), 0)
                        child, = children
                        wait.assert_called_once_with(child)
                        pid, sid, group = json.loads(os.read(received, 128))
                        self.assertEqual(pid, child)
                        if role == "worker":
                            self.assertEqual((sid, group), (pid, pid))
                        else:
                            self.assertEqual(sid, parent_sid)
                    self.assertEqual(os.getsid(0), parent_sid)
                    validate.assert_called_once_with(expected, cgroup=True)
                    spawn.assert_called_once()
                with self.assertRaises(OSError):
                    os.fstat(scopes[0])

    def test_whole_root_rejects_replaced_cgroup_before_namespace_entry(self):
        from tools.hot_fanout import whole_root

        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp).resolve()
            proc = base / "proc"
            original, replacement = base / "original", base / "replacement"
            for path in (proc, original, replacement):
                path.mkdir()
            open_path = os.open

            @contextmanager
            def process_dir(_):
                fd = open_path(proc, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    yield fd
                finally:
                    os.close(fd)

            descriptors = []

            def swapped(path, flags, *args, **kwargs):
                fd = open_path(replacement if path == original else path, flags, *args, **kwargs)
                descriptors.append(fd)
                return fd

            with (patch.object(whole_root, "KEEPER", proc),
                  patch.object(whole_root, "keeper", return_value=Process(1, 2, 3)),
                  patch.object(whole_root, "SDK", original),
                  patch("tools.hot_fanout.checkpoint_linux._process_directory", process_dir),
                  patch("tools.hot_fanout.workspace_registry._protected", return_value=original),
                  patch.object(whole_root.os, "open", side_effect=swapped),
                  patch.object(whole_root.ctypes, "CDLL") as libc,
                  patch.object(whole_root, "_spawn_member_fd") as spawn):
                with self.assertRaisesRegex(OSError, "cgroup changed"):
                    whole_root.enter("envd")
                libc.return_value.setns.assert_not_called()
                spawn.assert_not_called()
            with self.assertRaises(OSError):
                os.fstat(descriptors[0])

    def test_clone_into_pinned_cgroup_closes_child_copy_before_work(self):
        from tools.hot_fanout import linux

        with tempfile.TemporaryDirectory() as temp:
            fd = os.open(temp, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
            hooks = Mock()

            def verify_syscall(_number, args, _length):
                value = args._obj
                self.assertEqual(value.cgroup, fd)
                self.assertEqual(value.flags, linux.CLONE_INTO_CGROUP)
                return 0

            def work():
                with self.assertRaises(OSError):
                    os.fstat(fd)

            with (patch.object(linux.ctypes, "pythonapi", hooks),
                  patch.object(linux.ctypes, "PyDLL") as api,
                  patch.object(linux.os, "_exit", side_effect=SystemExit) as exit_child):
                api.return_value.syscall.side_effect = verify_syscall
                callback = Mock(side_effect=work)
                with self.assertRaises(SystemExit):
                    linux._spawn_member_fd(fd, callback)
                hooks.PyOS_AfterFork_Child.assert_called_once()
                callback.assert_called_once()
                exit_child.assert_called_once_with(1)

    def test_product_bootstrap_enables_whole_vm_only_for_its_isolated_trial(self):
        cold = product._guest_bootstrap(historical_fork=True, whole_vm=False, standard_kernel=True)
        self.assertIn("historical_fork=True", cold)
        self.assertIn("require_deltafs=False", cold)
        self.assertNotIn("whole_vm=True", cold)
        trial = product._guest_bootstrap(historical_fork=True, whole_vm=True, standard_kernel=True)
        self.assertIn("historical_fork=True", trial)
        self.assertIn("whole_vm=True", trial)
        with self.assertRaisesRegex(ValueError, "isolated B/C"):
            product._guest_bootstrap(historical_fork=False, whole_vm=True, standard_kernel=True)

    def test_default_listener_keeps_history_and_refuses_whole_vm_operations(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            with CheckpointGuest(root / "workspace", "vm-c", 9, Effects(), max_plans=8) as owner:
                checkpoint = HistoricalForkGuest(owner, Mock())
                backend = Mock()
                with patch("tools.hot_fanout.service.serve_vsock") as listener:
                    serve_from_checkpoint(backend, state=root / "fanout", checkpoint_id="warm0",
                                          max_branches=4, max_batches=8, ports=range(31000, 31004),
                                          checkpoint=checkpoint)
                handler = listener.call_args.kwargs["checkpoint"]
                self.assertIs(handler, checkpoint)
                for operation in ("checkpoint_freeze_whole_vm_branches",
                                  "checkpoint_observe_whole_vm_branches",
                                  "checkpoint_restore_whole_vm_branch",
                                  "checkpoint_observe_restored_whole_vm_branch"):
                    with self.subTest(operation=operation), self.assertRaises(ValueError):
                        _dispatch(None, {"operation": operation, "version": 1}, handler)
                self.assertEqual(_dispatch(None, SAMPLES[1]["request"], handler), SAMPLES[1]["reply"])

    def test_stable_kernel_receipt_requires_exact_isolated_profile_and_boot_shape(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            receipt = root / "kernel-receipt.json"
            args = SimpleNamespace(kernel_candidate_receipt=receipt, kernel_candidate_receipt_sha256=None,
                                   modules=root / "modules", isolated_gate_a=False, isolated_bc=True,
                                   isolated_restore_resources=True, memory_mib=2048)
            record = {"bytes": 10, "sha256": "a" * 64}
            value = {"schema": 1, "profile": product.MEMCG_PROFILE, "release": product.MEMCG_RELEASE,
                     "boot_args": product.MEMCG_BOOT_ARGS, "source": product.LINUX_SOURCE,
                     "original_config": product.ORIGINAL_CONFIG, "effective_config": "b" * 64,
                     "artifacts": {name: record for name in ("kernel", *product.MODULES)}}

            def seal():
                raw = json.dumps(value).encode()
                receipt.write_bytes(raw)
                args.kernel_candidate_receipt_sha256 = hashlib.sha256(raw).hexdigest()

            seal()
            self.assertEqual(product._kernel_candidate(args)[1], value["artifacts"])
            args.isolated_bc = False
            with self.assertRaises(ValueError):
                product._kernel_candidate(args)
            args.isolated_bc = True
            value["boot_args"] = value["boot_args"].replace(" acpi=off", "")
            seal()
            with self.assertRaises(ValueError):
                product._kernel_candidate(args)

    @unittest.skipUnless(hasattr(socket, "AF_VSOCK"), "requires the Linux vsock interface")
    def test_original_probe_keeps_deltafs_and_only_isolated_stable_skips_the_switch(self):
        from tools.hot_fanout import checkpoint_linux as linux

        def mount(_libc, _source, path, _kind, *, options):
            base = path.parent / "base" / "marker"
            if base.exists():
                (path / "marker").write_bytes(base.read_bytes())

        with (tempfile.TemporaryDirectory() as temp,
              patch.object(linux.socket, "socket"),
              patch.object(linux, "_run_tool") as criu,
              patch.object(linux, "_mount", side_effect=mount),
              patch.object(linux, "_checked"),
              patch.object(linux.ctypes, "CDLL"),
              patch.object(linux, "_delta_checkpoint", side_effect=OSError("no DeltaFS")) as delta):
            probe_workspace_tools(Path(temp), require_deltafs=False)
            criu.assert_called_once()
            delta.assert_not_called()
            with self.assertRaisesRegex(OSError, "no DeltaFS"):
                probe_workspace_tools(Path(temp))
            delta.assert_called_once()
    @unittest.skipUnless(hasattr(socket, "AF_VSOCK"), "requires the Linux vsock interface")
    def test_listener_and_initial_binding_respond_while_tools_probe_is_blocked(self):
        probing, release, finished = Event(), Event(), Event()

        def blocked_probe(_):
            probing.set()
            try:
                if not release.wait(5):
                    raise TimeoutError()
            finally:
                finished.set()

        start, available, _, failure = _workspace_capability(Path("/capability"), blocked_probe)
        self.assertEqual(failure().detail["stage"], "capture-tools-probe-pending")
        donor, listener = Mock(), MagicMock()
        listener.__enter__.return_value = listener
        donor.checkpoint_available.return_value = True
        binding = {"runtime_id": "vm-c", "generation": 9, "checkpoint_id": "warm0"}
        observe = {"operation": "checkpoint_observe_initial_runtime", "version": 1, "binding": binding}
        bind = dict(observe, operation="checkpoint_bind_initial_runtime")
        requests = [{"operation": "probe"}, observe, bind, observe]
        with tempfile.TemporaryDirectory() as temp:
            pairs = [socket.socketpair() for _ in requests]
            for (client, server), request in zip(pairs, requests, strict=True):
                self.addCleanup(client.close)
                self.addCleanup(server.close)
                client.settimeout(1)
                _write_frame(client, request)
            listener.accept.side_effect = [*((server, (socket.VMADDR_CID_HOST, 1))
                                             for _, server in pairs), OSError("stop listener")]

            def after_listen():
                donor.attach_prepared_donor.assert_called_once()
                listener.bind.assert_called_once_with((socket.VMADDR_CID_ANY, 770))
                listener.listen.assert_called_once_with(16)
                start()
                self.assertTrue(probing.wait(2))

            def checkpoint_available():
                self.assertTrue(probing.is_set())
                self.assertFalse(available())
                return True

            donor.checkpoint_available.side_effect = checkpoint_available
            journal = Path(temp)
            try:
                with (CheckpointGuest(journal / "workspace", None, None, None, max_plans=4,
                                      initial_checkpoint_id="warm0") as workspace,
                      patch("tools.hot_fanout.service.socket.socket", return_value=listener),
                      self.assertRaisesRegex(OSError, "stop listener")):
                    serve_from_checkpoint(donor, state=journal / "donor", checkpoint_id="warm0",
                                          max_branches=4, max_batches=4, ports=range(31000, 31100),
                                          checkpoint=workspace, after_listen=after_listen)
                self.assertEqual([_read_frame(client)["status"] for client, _ in pairs],
                                 ["checkpoint_ready", "unbound", "bound", "bound"])
                self.assertFalse(available())
            finally:
                release.set()
                if probing.is_set():
                    self.assertTrue(finished.wait(2))

    def test_bootstrap_observation_is_read_only_and_initial_binding_is_exact(self):
        with tempfile.TemporaryDirectory() as temp:
            state = Path(temp) / "journal"
            binding = {"runtime_id": "vm-c", "generation": 9, "checkpoint_id": "warm0"}
            observe = {"operation": "checkpoint_observe_initial_runtime", "version": 1, "binding": binding}
            bind = dict(observe, operation="checkpoint_bind_initial_runtime")
            with CheckpointGuest(state, None, None, None, max_plans=4, initial_checkpoint_id="warm0") as owner:
                self.assertEqual(owner.dispatch(observe)["status"], "unbound")
                self.assertFalse((state / "runtime").exists())
                with self.assertRaises(ValueError):
                    owner.dispatch(SAMPLES[1]["request"])
                with self.assertRaises(ValueError):
                    owner.dispatch(dict(bind, binding=dict(binding, checkpoint_id="foreign")))
                self.assertEqual(owner.dispatch(bind)["status"], "bound")
            with CheckpointGuest(state, None, None, None, max_plans=4, initial_checkpoint_id="warm0") as owner:
                self.assertEqual(owner.dispatch(observe), owner.dispatch(bind))
                with self.assertRaises(ValueError):
                    owner.dispatch(dict(bind, binding=dict(binding, generation=10)))
            damaged = json.loads((state / "runtime").read_bytes())
            damaged["runtime"][1] += 1
            (state / "runtime").write_text(json.dumps(damaged))
            with self.assertRaises(ValueError):
                CheckpointGuest(state, None, None, None, max_plans=4, initial_checkpoint_id="warm0")

    def test_workspace_registration_uses_original_create_and_starts_only_once(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            slot = {"slot": "original", "kind": "session", "work_cgroup": "/original-worker",
                    "sdk_cgroup": "/original-sdk", "workspace": "/work", "port": 49983,
                    "health": "/health", "worker_unit": "sandproof-checkpoint-worker.service"}
            registry = WorkspaceRegistry(root / "registry", {"scope": "workspace", "max_plans": 4,
                "max_bytes": 8192, "volume_bytes": 4096, "slots": [slot]})
            value = {"runtime": {"runtime_id": "vm-c", "generation": 9}, "scope": "workspace",
                     "slot": "original", "target": SAMPLES[1]["request"]["plan"]["target"],
                     "create": {"deployment": "prod", "owner": "1", "window": 2, "sequence": 3}}
            register = {"operation": REGISTER, "version": 1, "registration": value}
            observe = dict(register, operation=OBSERVE)
            facts = {"worker": {"pid": 41, "start_ticks": 1, "pid_namespace": 2},
                     "sdk": {"pid": 42, "start_ticks": 1, "pid_namespace": 2},
                     "scope": [[1, 11], [1, 12], [1, 13]]}
            with (CheckpointGuest(root / "journal", "vm-c", 9, None, max_plans=4) as owner,
                  patch.object(registry, "_discover", side_effect=[ValueError(), facts]),
                  patch.object(registry, "_entry", side_effect=ValueError()),
                  patch("tools.hot_fanout.workspace_registry.subprocess.run") as activate):
                self.assertEqual(registry.dispatch(owner, observe)["status"], "unknown")
                self.assertFalse((registry.state / "original.registration").exists())
                self.assertEqual(registry.dispatch(owner, register)["status"], "unknown")
                self.assertEqual(registry.dispatch(owner, observe)["status"], "unknown")
                registry.dispatch(owner, register)
                activate.assert_called_once()
                self.assertEqual(registry._record("original")["members"], facts)
                with self.assertRaises(ValueError):
                    registry.dispatch(owner, dict(register, registration=dict(value, create=dict(value["create"], sequence=4))))

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux worker identity")
    def test_gate_a_health_challenges_the_original_nested_workload(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "nested"
            root.mkdir()
            (root / "cursor").write_bytes(b"abcdefghijklmnopqrstuvwxyz0123456789")
            with subprocess.Popen([sys.executable, gate_a_worker.__file__, str(root), "0"],
                                  stdin=subprocess.DEVNULL) as child:
                try:
                    with patch.object(gate_a_health, "NESTED", str(root)):
                        p = Process.read(child.pid)
                        self.assertTrue(gate_a_health.observe(p.pid, p.start_ticks, p.pid_namespace))
                        self.assertFalse(gate_a_health.observe(p.pid, p.start_ticks, p.pid_namespace + 1))
                finally:
                    if child.poll() is None:
                        child.terminate()

    @unittest.skipUnless(Path("/proc/self/net/tcp").is_file(), "requires Linux TCP observations")
    def test_sdk_drain_rejects_a_real_live_connection_with_the_original_listener(self):
        program = ("import sys,socket; s=socket.socket(); s.bind(('127.0.0.1',0)); "
                   "s.listen(); print(s.getsockname()[1],flush=True); sys.stdin.read(1)")
        with (tempfile.TemporaryDirectory() as temp, socket.socket() as client,
              subprocess.Popen([sys.executable, "-c", program], stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE) as listener):
            root = Path(temp)
            try:
                port = int(listener.stdout.readline())
                pid = Process.read(listener.pid)
                (root / "cgroup.procs").write_text(f"{pid.pid}\n")
                entry = Registration(Source(pid, pid, root, root, (), root), pid, root, port, root, ())
                with (patch("tools.hot_fanout.workspace_registry._sdk_cgroups_readonly", return_value=True),
                      patch("tools.hot_fanout.workspace_registry._workspace_matches", return_value=True)):
                    self.assertTrue(WorkspaceRegistry._sdk_quiescent(entry))
                    client.connect(("127.0.0.1", port))
                    self.assertFalse(WorkspaceRegistry._sdk_quiescent(entry))
            finally:
                listener.stdin.close()

    @unittest.skipUnless(Path("/proc/self/ns/pid").exists(), "requires Linux process and mount identity")
    def test_failed_save_continuity_checks_the_sdk_root_before_and_after_health(self):
        process = Process.read(os.getpid())
        with tempfile.TemporaryDirectory() as directory:
            scope = Path(directory)
            (scope / "cgroup.procs").write_text(str(process.pid) + "\n")
            source = Source(process, process, scope, Path("/"), (), scope, "/")
            entry = Registration(source, process, scope, 1234, scope / "health", ())
            registry = WorkspaceRegistry.__new__(WorkspaceRegistry)
            registry._entry = Mock(return_value=entry)
            registry.held = Mock(return_value=False)
            registry._application_health = Mock(return_value=True)
            plan = Plan.parse(SAMPLES[1]["request"]["plan"])
            with patch("tools.hot_fanout.workspace_registry._owns_tcp_listener", return_value=True):
                self.assertTrue(registry.prove_cleanup_continuity(plan, source))
                registry._application_health.assert_called_once_with(entry.health, source)
                registry._application_health.reset_mock()

                # Lose just the SDK's mount namespace after the health response.
                def same_namespace(*participants):
                    return len(participants) == 2 or not registry._application_health.called

                with patch("tools.hot_fanout.whole_root.same_mount_namespace", side_effect=same_namespace):
                    self.assertFalse(registry.prove_cleanup_continuity(plan, source))
                registry._application_health.assert_called_once_with(entry.health, source)

    def test_sdk_fence_publishes_full_bytes_and_rechecks_original_before_freeze(self):
        from tools.hot_fanout import workspace_registry as workspace

        plan = Plan.parse(SAMPLES[1]["request"]["plan"])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            registry = WorkspaceRegistry.__new__(WorkspaceRegistry)
            registry.state = root
            entry = SimpleNamespace(gate=root, source=SimpleNamespace(workspace="/work"),
                                    identities=(None, (1, 2)))
            replacement = SimpleNamespace(**vars(entry))
            replacement.gate = root / "foreign"
            registry._entry = Mock(return_value=entry)
            registry._sdk_quiescent = Mock(return_value=True)
            registry._frozen = Mock(return_value=False)
            path = registry._fence_path(entry)

            with patch.object(workspace, "_write_control") as write:
                with patch.object(workspace.os, "fsync", side_effect=OSError("before publication")):
                    with self.assertRaisesRegex(OSError, "before publication"):
                        registry.fence(plan, plan.target)
                self.assertFalse(path.exists())
                write.assert_not_called()

                # Abandon the staging name as if the owner died mid-write.
                path.with_suffix(".fence-new").write_text('{"partial":')
                with patch.object(workspace, "sync_directory", side_effect=OSError("after publication")):
                    with self.assertRaisesRegex(OSError, "after publication"):
                        registry.fence(plan, plan.target)
                self.assertEqual(registry._read_fence(plan, entry), plan.wire())
                write.assert_not_called()

                registry._entry.side_effect = [entry, replacement]
                with self.assertRaisesRegex(ValueError, "another plan"):
                    registry.fence(plan, plan.target)
                registry._entry.side_effect = None
                registry._sdk_quiescent.return_value = False
                with self.assertRaisesRegex(OSError, "drain"):
                    registry.fence(plan, plan.target)
                write.assert_not_called()

                registry._sdk_quiescent.return_value = True
                registry._frozen.side_effect = [False, True, True, True, True, True]
                registry.fence(plan, plan.target)
                registry.fence(plan, plan.target)
                write.assert_called_once_with(root / "cgroup.freeze", b"1")
                self.assertEqual(registry._read_fence(plan, entry), plan.wire())

    def test_failed_capture_holds_the_original_fence(self):
        registry = WorkspaceRegistry.__new__(WorkspaceRegistry)
        registry.fence = Mock()
        registry.release = Mock()
        registry.source_for = Mock(return_value=object())
        plan = Plan.parse(SAMPLES[1]["request"]["plan"])
        with self.assertRaisesRegex(OSError, "unknown"):
            with registry.capture_boundary(plan):
                raise OSError("unknown")
        registry.fence.assert_called_once_with(plan, plan.target, diagnose_capture=True)
        registry.release.assert_not_called()

    def test_whole_vm_freeze_observes_exact_empty_roster_and_refuses_residual_scope(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            state, cgroups, data = tuple(root / name for name in ("legacy", "cgroup", "data"))
            for path in (state, cgroups, data):
                path.mkdir()
            for name in ("cgroup.controllers", "cgroup.procs", "cgroup.events", "memory.current"):
                (cgroups / name).touch()
            backend = SimpleNamespace(cgroups=cgroups, data=data)
            fanout = SimpleNamespace(state=state, backend=backend)
            freeze = {"source_runtime_id": "vm-c", "source_generation": 9, "capture": {"original": "capture"},
                      "source_work_sha256": "a" * 64, "full_work_sha256": "b" * 64,
                      "roster_sha256": "c" * 64, "members": []}
            req = {"operation": "checkpoint_freeze_whole_vm_branches", "version": 1, "freeze": freeze}
            observed = dict(req, operation="checkpoint_observe_whole_vm_branches")
            with CheckpointGuest(root / "journal", "vm-c", 9, None, max_plans=8) as owner:
                checkpoint = SimpleNamespace(owner=owner, has_pending_effects=lambda: False)
                guest = WholeVmGuest(checkpoint, fanout)
                self.assertEqual(guest.dispatch(observed)["fault"]["code"], "original-roster-not-recorded")
                (data / "unattributed").mkdir()
                self.assertEqual(guest.dispatch(req)["fault"]["code"], "legacy-roster-not-attributed")
                self.assertFalse(guest.blocks_fanout())
                (data / "unattributed").rmdir()
                child = cgroups / "legacy-branch"
                child.mkdir()
                self.assertEqual(guest.dispatch(req)["fault"]["code"], "legacy-roster-not-attributed")
                child.rmdir()
                child.symlink_to(cgroups / "cgroup.procs")
                self.assertEqual(guest.dispatch(req)["fault"]["code"], "legacy-roster-not-attributed")
                child.unlink()
                procs = cgroups / "cgroup.procs"
                procs.write_text("42\n")
                self.assertEqual(guest.dispatch(req)["fault"]["code"], "legacy-roster-not-attributed")
                procs.write_text("")
                with self.assertRaises(ValueError):
                    guest.dispatch(dict(req, freeze=dict(freeze, members=[{"target": "branch"}])))
                self.assertEqual(guest.dispatch(req), guest.dispatch(observed))
                self.assertTrue(guest.blocks_fanout())
