"""Scope and identity checks for the protected whole-root fault roles."""
from copy import deepcopy
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests/system"))

from training_checkpoint_fork_fault_config import IDENTITY, KERNEL, REVISION, config, configure

V7 = "wholecheckpoint-stable-memcg-b-only-v7"


class FaultConfigTests(unittest.TestCase):
    def test_requires_fresh_whole_root_and_projects_the_exact_reader(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            material = root / "material"
            material.mkdir(mode=0o700)
            native = dict(database=str(root / "authority.sqlite"), hot_fanout={}, templates=dict(templates=[]),
                          kernel="/original/v7/kernel", rootfs="/original/v7/rootfs.ext4",
                          bounded_host=dict(maintenance=dict(max_host_slots=2)))
            policy = dict(revision=V7, scope=config.WHOLE_ROOT_SCOPE, storage_bytes=1024,
                          limits=dict(max_executions_per_owner=3, max_storage_bytes_per_owner=2048),
                          historical_fork=dict(trust_domain=config.WHOLE_ROOT_SCOPE, cold_create=dict(
                              startup_timeout_ms=20, timeout_ms=20, max_lifetime_ms=30)))
            center = dict(deployment_id="original", bind="127.0.0.1:31001",
                          templates=dict(templates=[]), template_registrations=[], branching={},
                          credentials=[dict(tenant=1)], tenants=[dict(tenant="1")],
                          bounds=dict(max_sandboxes=2), checkpoint_save=policy)
            host = dict(inbox=dict(node=dict(deployment_id="original"), max_sessions=2),
                        native=native, template_cache=dict(root=str(root / "cache")),
                        checkpoint_save=dict(scope=config.WHOLE_ROOT_SCOPE, revision=V7,
                            root=str(material), max_checkpoints=2, max_bytes=2048, stream_timeout_ms=100),
                        checkpoint_preparation={})
            binding = dict(template_id="wholecheckpoint", revision=REVISION, owner=1,
                           kernel=dict(path="/sealed/kernel", sha256=KERNEL, size_bytes=2),
                           rootfs=dict(path="/sealed/rootfs", sha256="a" * 64, size_bytes=3),
                           resources=dict(cpu_count=2, memory_mib=2048, disk_bytes=3, host_memory_bytes=4096),
                           envd_version="0.9.0", startup=config.WHOLE_ROOT_SDK_DEFAULTS)
            tools = dict(schema=1, files={path: dict(bytes=1, sha256="b" * 64) for path in (
                "/opt/sandproof-hot-fanout/checkpoint.pyz", "/usr/lib/sandproof-checkpoint/runtime.zip",
                "/etc/sandproof-checkpoint/workspace.json", "/etc/systemd/system/sandproof-whole-root.service",
                "/usr/lib/sandproof-checkpoint/criu-real", "/opt/sandproof-hot-fanout/whole-root.ext4",
            )})
            with patch.object(config, "WHOLE_ROOT_DEFAULTS_REVISIONS",
                                            config.WHOLE_ROOT_DEFAULTS_REVISIONS + (REVISION,)):
                pin = list(config.descriptor_digest(binding))
            descriptor = dict(binding=binding, tool_sha256="c" * 64, isolated_bc=True,
                              whole_root=dict(scope=config.WHOLE_ROOT_SCOPE), product_launch_approved=False,
                              native_hot_fanout=dict(max_batches=8, max_branches_per_vm=4,
                                  template=dict(descriptor_digest=pin, max_branches=4,
                                                checkpoint_id="workspace-start")))
            assets = dict(kernel=root / "staged-kernel", rootfs=root / "staged-rootfs")
            role, node = configure(center, host, descriptor, tools, assets)
            save = role["checkpoint_save"]
            self.assertEqual(save["revision"], IDENTITY)
            self.assertEqual(save["historical_fork"]["trust_domain"], config.WHOLE_ROOT_SCOPE)
            self.assertEqual(save["limits"]["max_executions_per_owner"], 4)
            self.assertEqual(center["checkpoint_save"]["limits"]["max_executions_per_owner"], 3)
            self.assertEqual(role["templates"]["templates"][0]["rootfs"]["path"], str(assets["rootfs"]))
            self.assertEqual(node["native"]["templates"]["templates"], role["templates"]["templates"])
            self.assertEqual((node["native"]["kernel"], node["native"]["rootfs"]),
                             (str(assets["kernel"]), str(assets["rootfs"])))
            self.assertEqual(node["native"]["hot_fanout"]["max_branches_per_vm"], 4)
            [reader] = node["checkpoint_preparation"]["readers"]
            [version] = node["checkpoint_preparation"]["material_versions"]
            self.assertEqual(reader["runtime"], version["writer_runtime"])
            self.assertEqual(reader["revision"], version["key"]["template_revision"])
            self.assertEqual(reader["descriptor"], save["whole_root_material"]["template"])
            self.assertNotIn(REVISION, config.WHOLE_ROOT_REVISIONS)

            for field, value in (("isolated_bc", False), ("isolated_whole_vm", True),
                                 ("product_launch_approved", True)):
                with self.subTest(field=field), self.assertRaisesRegex(ValueError, "B-only whole-root"):
                    configure(center, host, dict(descriptor, **{field: value}), tools, assets)
            wrong = deepcopy(descriptor)
            wrong["binding"]["revision"] = "stable-memcg-b-only-v7"
            with self.assertRaisesRegex(ValueError, "fault medium"):
                configure(center, host, wrong, tools, assets)
            foreign = deepcopy(center)
            foreign["checkpoint_save"]["historical_fork"]["trust_domain"] = "gate-b-cold"
            with self.assertRaisesRegex(ValueError, "matrix trust domain"):
                configure(foreign, host, descriptor, tools, assets)
            (material / "existing").touch()
            with self.assertRaisesRegex(ValueError, "new host authority"):
                configure(center, host, descriptor, tools, assets)
