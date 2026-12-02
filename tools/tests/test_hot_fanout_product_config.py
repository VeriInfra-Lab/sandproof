"""Protected config for one hot and an optional distinct ordinary template."""

from copy import deepcopy
import hashlib
from pathlib import Path
import runpy
import unittest


MODULE = runpy.run_path(str(Path(__file__).resolve().parents[2] / "tests/system/_hot_fanout_config.py"))
descriptor_digest = MODULE["descriptor_digest"]
protected_configs = MODULE["protected_configs"]
protected_checkpoint_save = MODULE["protected_checkpoint_save"]
protected_checkpoint_preparation = MODULE["protected_checkpoint_preparation"]


class HotFanoutProductConfigTests(unittest.TestCase):
    def setUp(self):
        approved = dict(template_id="training", revision="r1", owner=1, envd_version="0.9.0",
                        kernel={"path": "/original/vmlinux", "sha256": "a" * 64, "size_bytes": 2},
                        rootfs={"path": "/original/rootfs.ext4", "sha256": "b" * 64, "size_bytes": 3},
                        resources={"memory_mib": 2048, "cpu_count": 4, "host_memory_bytes": 3221225472,
                                   "disk_bytes": 3})
        self.receipt = {
            "binding": approved, "native_hot_fanout": {
                "template": {"descriptor_digest": list(descriptor_digest(approved)),
                             "checkpoint_id": "warm0", "max_branches": 4},
                "max_batches": 8, "max_branches_per_vm": 4}}
        self.staged = deepcopy(approved)
        self.staged["kernel"]["path"] = "/center/asset-0"
        self.staged["rootfs"]["path"] = "/center/asset-1"
        self.center = {"templates": {"templates": [self.staged]},
                       "template_registrations": [{"template_id": "training", "revision": "training-r1"}]}
        self.host = {"native": {}, "template_cache": {"root": "/native/cache"}}

    def test_hash_uses_rust_binding_field_order(self):
        # The wire representation matches the Rust struct declaration, including
        # the field order of nested ResourceShape.
        raw = (
            '{"template_id":"training","revision":"r1","owner":1,'
            f'"kernel":{{"path":"/center/asset-0","sha256":"{"a"*64}","size_bytes":2}},'
            f'"rootfs":{{"path":"/center/asset-1","sha256":"{"b"*64}","size_bytes":3}},'
            '"resources":{"cpu_count":4,"memory_mib":2048,"disk_bytes":3,'
            '"host_memory_bytes":3221225472},"envd_version":"0.9.0"}')
        self.assertEqual(descriptor_digest(self.staged), hashlib.sha256(raw.encode()).digest())

    def test_defaults_revision_hashes_the_exact_startup_in_rust_field_order(self):
        binding = dict(self.staged, template_id="wholecheckpoint", revision="stable-memcg-defaults-v3")
        with self.assertRaises(ValueError):
            descriptor_digest(binding)
        binding["startup"] = dict(argv=[], workdir="/home/ubuntu", user="ubuntu", env_vars={})
        ordered = (
            '{"template_id":"wholecheckpoint","revision":"stable-memcg-defaults-v3","owner":1,'
            f'"kernel":{{"path":"/center/asset-0","sha256":"{"a"*64}","size_bytes":2}},'
            f'"rootfs":{{"path":"/center/asset-1","sha256":"{"b"*64}","size_bytes":3}},'
            '"resources":{"cpu_count":4,"memory_mib":2048,"disk_bytes":3,"host_memory_bytes":3221225472},'
            '"envd_version":"0.9.0","startup":{"env_vars":{},"user":"ubuntu","workdir":"/home/ubuntu","argv":[]}}'
        )
        self.assertEqual(descriptor_digest(binding), hashlib.sha256(ordered.encode()).digest())
        binding["startup"]["user"] = "root"
        with self.assertRaises(ValueError):
            descriptor_digest(binding)
        binding["revision"] = "stable-memcg-boot-v2"
        with self.assertRaises(ValueError):
            descriptor_digest(binding)

    def test_set_pin_to_host_local_cache_projection(self):
        approved = deepcopy(self.receipt)
        protected_configs(self.center, [self.host], self.receipt)
        self.assertEqual(approved, self.receipt)
        self.assertEqual(self.center["branching"], {
            "limits": {"max_batches": 8, "max_branches_per_vm": 4, "first_port": 31000},
            "template_revisions": ["training-r1"]})
        key = hashlib.sha256(b"training-r1\0" + descriptor_digest(self.staged)).hexdigest()
        local = deepcopy(self.staged)
        local["kernel"]["path"] = f"/native/cache/artifacts/{key}/kernel"
        local["rootfs"]["path"] = f"/native/cache/artifacts/{key}/rootfs.ext4"
        expected = deepcopy(approved["native_hot_fanout"])
        expected["template"]["descriptor_digest"] = list(descriptor_digest(local))
        self.assertEqual(self.host["native"]["hot_fanout"], expected)

    def test_refuse_changed_artifact_before_creating_protected_config(self):
        self.staged["rootfs"]["size_bytes"] += 1
        with self.assertRaises(ValueError):
            protected_configs(self.center, [self.host], self.receipt)
        self.assertNotIn("branching", self.center)
        self.assertNotIn("hot_fanout", self.host["native"])

    def test_combined_catalog_only_marks_the_approved_hot_revision(self):
        ordinary = dict(template_id="ordinary", revision="r2", owner=2)
        self.center["templates"]["templates"].insert(0, ordinary)
        self.center["template_registrations"].insert(0, {"template_id": "ordinary", "revision": "ordinary-r2"})
        original = deepcopy(self.center["templates"])
        protected_configs(self.center, [self.host], self.receipt)
        self.assertEqual(self.center["templates"], original)
        self.assertEqual(self.center["branching"]["template_revisions"], ["training-r1"])

    def test_combined_catalog_requires_both_bound_registrations(self):
        self.center["templates"]["templates"].append(dict(template_id="ordinary", revision="r2", owner=2))
        self.center["template_registrations"].append({"template_id": "ordinary", "revision": "ordinary-r9"})
        with self.assertRaises(ValueError):
            protected_configs(self.center, [self.host], self.receipt)
        self.assertNotIn("branching", self.center)
        self.assertNotIn("hot_fanout", self.host["native"])

    def checkpoint_policy(self):
        self.center.update(deployment_id="gate-a", bind="127.0.0.1:3000",
                           credentials=[{"tenant": 1}], tenants=[{"tenant": "1"}])
        self.host["inbox"] = {"node": {"deployment_id": "gate-a"}}
        protected_configs(self.center, [self.host], self.receipt)
        return dict(scope="workspace", storage_bytes=100, max_bytes=120,
                    limits={"max_storage_bytes_per_owner": 200}, root="/private/materials",
                    tool_sha256="ab" * 32, max_checkpoints=3, stream_timeout_ms=1000)

    def test_save_uses_the_original_global_and_host_local_pins(self):
        protected_checkpoint_save(self.center, [self.host], self.checkpoint_policy())
        center = self.center["checkpoint_save"]
        host = self.host["checkpoint_save"]
        self.assertEqual(center["isolated_validation"], host["isolated_validation"])
        self.assertEqual(center["isolated_validation"]["descriptor_digest"], list(descriptor_digest(self.staged)))
        self.assertEqual(host["local_descriptor_digest"], self.host["native"]["hot_fanout"]["template"]["descriptor_digest"])
        self.assertNotEqual(host["template"], host["local_descriptor_digest"])
        self.assertEqual(host["tool"], [0xAB] * 32)
        self.assertEqual(host["native_pin"], "warm0")
        self.assertNotIn("runtime", host)

    def test_save_refuses_a_foreign_host_or_non_loopback_listener(self):
        policy = self.checkpoint_policy()
        self.host["inbox"]["node"]["deployment_id"] = "foreign"
        with self.assertRaises(ValueError):
            protected_checkpoint_save(self.center, [self.host], policy)
        self.host["inbox"]["node"]["deployment_id"] = "gate-a"
        self.center["bind"] = "0.0.0.0:3000"
        with self.assertRaises(ValueError):
            protected_checkpoint_save(self.center, [self.host], policy)
        self.assertNotIn("checkpoint_save", self.center)
        self.assertNotIn("checkpoint_save", self.host)

    def test_standard_whole_root_projects_one_material_and_carrier_identity(self):
        revision = "wholecheckpoint-stable-memcg-v1"
        for value in (self.staged, self.receipt["binding"]):
            value.update(template_id="wholecheckpoint", revision="stable-memcg-v1")
        self.center["template_registrations"] = [dict(template_id="wholecheckpoint", revision=revision)]
        self.receipt["native_hot_fanout"]["template"]["descriptor_digest"] = list(
            descriptor_digest(self.receipt["binding"]))
        policy = self.checkpoint_policy()
        policy["scope"] = "training-whole-root-v1"
        files = {
            path: dict(bytes=100, sha256=f"{index:02x}" * 32)
            for index, path in enumerate((
                "/opt/sandproof-hot-fanout/checkpoint.pyz", "/usr/lib/sandproof-checkpoint/runtime.zip",
                "/etc/sandproof-checkpoint/workspace.json", "/etc/systemd/system/sandproof-whole-root.service",
                "/usr/lib/sandproof-checkpoint/criu-real", "/opt/sandproof-hot-fanout/whole-root.ext4"), 1)
        }
        tools = dict(schema=1, files=files)
        with self.assertRaisesRegex(ValueError, "verified installed tool manifest"):
            protected_checkpoint_save(self.center, [self.host], policy)
        incomplete = dict(schema=1, files={path: row for path, row in files.items() if "criu-real" not in path})
        with self.assertRaisesRegex(ValueError, "criu-real"):
            protected_checkpoint_save(self.center, [self.host], policy, tools=incomplete)
        self.assertNotIn("checkpoint_save", self.center)
        self.assertNotIn("checkpoint_save", self.host)

        protected_checkpoint_save(self.center, [self.host], policy, tools=tools)
        material = self.center["checkpoint_save"]["whole_root_material"]
        with self.assertRaisesRegex(ValueError, "registered material format"):
            protected_checkpoint_preparation([self.host])
        with self.assertRaisesRegex(ValueError, "differs from the registered Save"):
            protected_checkpoint_preparation([self.host], material=dict(material, tool=[0] * 32))
        protected_checkpoint_preparation([self.host], material=material)
        prepared = self.host["checkpoint_preparation"]
        [version] = prepared["material_versions"]
        [reader] = prepared["readers"]
        self.assertEqual(version["key"], dict(template_revision=revision, template=material["template"],
                                             scope=policy["scope"], tool=material["tool"]))
        self.assertEqual(reader, dict(revision=revision, descriptor=material["template"],
                                      runtime=material["writer_runtime"]))
        self.assertEqual(version["format"], "whole_root_v1")
        self.assertEqual(version["verified_readers"], [])
        for name in ("base", "writer_runtime", "mount_rules", "capture_policy"):
            self.assertEqual(version[name], material[name])
