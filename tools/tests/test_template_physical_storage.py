import copy
import json
import os
from pathlib import Path
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from tools import single_host_storage
from tools.runtime_acceptance_budget import profile_declaration
from tools.template_physical_storage import activation_budget, publication_headroom, envelope, validate_configuration, PhysicalProfileLease


def configuration(root):
    pools, settings = [], []
    for index, role in enumerate(("runtime", "builder")):
        parent = root / role
        parent.mkdir(mode=0o700)
        for name in ("db", "node", "jails"):
            (parent / name).mkdir(mode=0o700)
        namespace = str(index) + "123456789abcdef"
        item = {"namespace": namespace, "database": str(parent / "db/controller.db"),
                "node_state_dir": str(parent / "node"), "chroot_base": str(parent / "jails"),
                "kernel": str(root / "kernel"), "firecracker": str(root / "firecracker"),
                "max_disk_bytes_global": 1200, "cleanup_reserve_bytes": 200,
                "bounded_host": {"maintenance": {"max_host_slots": 2}},
                "maintenance": {"capacity": {"max_online_storage_bytes": 100}},
                "templates": {"templates": [{"kernel": {"size_bytes": 100}}]}}
        settings.append(item)
        pools.append({"role": role, "namespace": namespace,
                      **{field: item[field] for field in ("database", "node_state_dir", "chroot_base")},
                      "rootfs_budget_bytes": 1000, "max_host_slots": 2, "kernel_copy_bytes": 200,
                      "runtime_copy_bytes": 100, "cleanup_reserve_bytes": 200, "host_metadata_bytes": 100,
                      "host_metadata_inodes": 20, "jail_inodes_per_slot": 12})
    for name in ("public", "registry"):
        (root / name).mkdir(mode=0o700)
    for name in ("inbox", "artifacts"):
        (root / "registry" / name).mkdir(mode=0o700)
    public = {"root": str(root / "public"), "bounded_builds": {"database_bytes": 500, "wal_bytes": 500, "recovery_reserve_bytes": 500},
              "limits": {"workspace_bytes": 2000, "max_jobs": 2},
              "registry_owner_uid": os.geteuid(),
              "registry": {"root": str(root / "registry"), "max_templates_global": 1,
                           "max_artifact_bytes_global": 1000, "max_artifact_bytes_per_tenant": 200}}
    path = root / "physical-profile"
    path.touch(mode=0o600)
    profile = {"version": 1, "coordination_file": str(path), "pools": pools,
               "public_build": {"workspace_owner_uid": os.geteuid(), "registry_owner_uid": os.geteuid(),
                                "root": public["root"], "registry_root": str(root / "registry"),
                                "workspace_bytes": 2000, "registry_bytes": 1000 + 65536 + 87, "max_jobs": 2, "max_templates": 1, "inode_budget": 100},
               "host_template_caches": [],
               "service_data": [],
               "filesystem_overhead_bytes": 2 * 1024 * 1024 + 65536, "filesystem_overhead_inodes": 512}
    for item in settings:
        item["bounded_host"]["physical_storage"] = copy.deepcopy(profile)
    return settings[0], settings[1], public, profile


def activate_for_test(profile):
    path = Path(profile["coordination_file"])
    info = path.stat()
    path.write_text(json.dumps({"version": 1, "device": info.st_dev, "inode": info.st_ino, "profile": profile}))


class PhysicalProfileTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name).resolve(strict=True)
        self.runtime, self.builder, self.public, self.profile = configuration(self.root)

    def tearDown(self):
        self.directory.cleanup()

    def validate(self):
        return validate_configuration(self.runtime, self.builder, self.public, file_size=lambda _: 100)

    def test_mount_info_checks_the_opened_mount_with_an_autofs_layer(self):
        mounted = dict(id=52, target='/data1', source='/dev/sda1', fstype='xfs',
                       options='rw,prjquota', uuid='xfs-uuid')
        automount = dict(id=46, target='/data1', source='systemd-1', fstype='autofs',
                         options='rw,direct', uuid=None)
        expected = {key: value for key, value in mounted.items() if key != 'id'}
        for entries in ([mounted], [automount, mounted], [mounted, automount]):
            with (patch.object(single_host_storage, '_mount_id', return_value=52),
                  patch.object(single_host_storage, 'run', return_value=json.dumps(dict(filesystems=entries)))):
                self.assertEqual(single_host_storage.mount_info(self.root), expected)

        for selected, entries in ((46, [automount, mounted]), (17, [automount, mounted]),
                                  (52, [dict(automount, fstype='ext4'), mounted]),
                                  (52, [dict(automount, target='/other'), mounted]),
                                  (52, [mounted, mounted])):
            with (patch.object(single_host_storage, '_mount_id', return_value=selected),
                  patch.object(single_host_storage, 'run', return_value=json.dumps(dict(filesystems=entries))),
                  self.assertRaisesRegex(ValueError, 'expected one filesystem')):
                single_host_storage.mount_info(self.root)

    def test_file_volume_plan_counts_backing_reserve_before_volume_exists(self):
        profile = dict(self.profile, pools=self.profile['pools'][:1], public_build=None)
        required = activation_budget(profile)['required_bytes']
        free = SimpleNamespace(f_bavail=required + 63, f_frsize=1, f_favail=100)
        with patch('tools.single_host_storage.os.statvfs', return_value=free):
            plan = single_host_storage.volume_plan(profile, self.root, image_bytes=required, host_reserve_bytes=64)
        self.assertEqual(plan['missing_host_bytes'], 1)
        self.assertEqual(plan['activation']['required_bytes'], required)
        self.assertTrue(plan['volume_check_pending'])
        self.assertFalse(plan['fits'])

    def test_automatic_file_volume_leaves_room_for_formatting_and_staging(self):
        profile = dict(self.profile, pools=self.profile['pools'][:1], public_build=None)
        required = activation_budget(profile)['required_bytes']
        outer_available = required + 3 * 1024**3
        free = SimpleNamespace(f_bavail=outer_available, f_frsize=1, f_favail=100)
        with (patch.object(single_host_storage, 'mount_info', return_value={'fstype': 'ext4', 'options': 'rw'}),
              patch.object(single_host_storage.os, 'statvfs', return_value=free)):
            result = single_host_storage.plan(profile, self.root, image_bytes=None,
                                              host_reserve_bytes=1024**3)
        self.assertEqual(result['image_bytes'], required + 2 * 1024**3)
        self.assertEqual(result['activation']['required_bytes'], required)
        self.assertTrue(result['volume_check_pending'])
        self.assertTrue(result['fits'])

    def test_reflink_query_calls_the_fixed_mounted_filesystem_tool(self):
        tool = Path('/usr/sbin/xfs_spaceman')
        with (patch.object(single_host_storage, 'trusted_path', return_value=tool) as trust,
              patch.object(single_host_storage, 'run', return_value='reflink=1\n') as run):
            self.assertTrue(single_host_storage.reflink_enabled({'target': str(self.root)}))
        trust.assert_called_once_with(tool)
        run.assert_called_once_with([str(tool), '-c', 'info', str(self.root)])

    def test_reopen_rejects_wrong_mounted_backing_without_mounting_or_adjusting_quota(self):
        data = self.root / 'data'
        data.mkdir(mode=0o700)
        image = dict(backing_uuid='backing', inode=12, size_bytes=1024**3)
        project = dict(project_id=20, hard_bytes=1024**3, hard_inodes=1000)
        control = self.root / 'control'
        control.mkdir(mode=0o700)
        receipt = control / 'storage.json'
        receipt.write_text(json.dumps(dict(version=1, data_inode=data.stat().st_ino,
                                           uuid='original', image=image, project=project)))
        receipt.chmod(0o600)
        mounted = dict(target=str(data), source='/dev/loop7', uuid='original')
        observed = dict(loopdevices=[{'back-file': str(self.root / 'other'), 'offset': 0, 'sizelimit': 0}])
        with (patch.object(single_host_storage, 'trusted_path'),
              patch.object(single_host_storage, 'image_identity', return_value=image),
              patch.object(single_host_storage, 'mount_info', return_value=mounted),
              patch.object(single_host_storage, 'run', return_value=json.dumps(observed)),
              patch.object(single_host_storage, 'mount_image') as mount,
              patch.object(single_host_storage, 'quota_limits') as quota,
              self.assertRaisesRegex(ValueError, 'whole original image')):
            single_host_storage.reopen(self.root, project, remount=True)
        mount.assert_not_called()
        quota.assert_not_called()

    def test_prepared_runtime_rechecks_the_installed_quota_and_both_role_mounts(self):
        data = self.root / 'data'
        scratch, staging = data / 'scratch', data / 'services'
        project = dict(project_id=20, hard_bytes=1024**3, hard_inodes=1000)
        tool = dict(path='/usr/bin/chattr', sha256=[1] * 32)
        capture = dict(layout_parent=str(scratch / 'run' / '0' / 'p'), layout_binding=[1] * 32,
                       state_copy_bytes=1024, memory_copy_bytes=1024, disk_copy_bytes=1024,
                       api_timeout_ms=1000, worker_timeout_ms=1000,
                       material_project=dict(project, chattr=tool, lsattr=tool))
        receipt = dict(uuid='original', project=project)
        targets = {data: str(data), scratch: str(data), staging: str(data)}
        with (patch.object(single_host_storage, 'deployment_directory', return_value=self.root),
              patch.object(single_host_storage, 'trusted_path', side_effect=lambda path: path),
              patch.object(single_host_storage, 'reopen', return_value=receipt) as reopen,
              patch.object(single_host_storage, 'mount_info', side_effect=lambda path: {'target': targets[path]})):
            self.assertEqual(single_host_storage.check_acceptance_volume(
                self.root, [capture], scratch, staging), receipt)
            reopen.assert_called_once_with(self.root, project)
            targets[staging] = str(staging)
            with self.assertRaisesRegex(ValueError, 'same original XFS mount'):
                single_host_storage.check_acceptance_volume(self.root, [capture], scratch, staging)

    def test_absent_null_or_partial_profiles_always_refuse(self):
        for missing in ('absent', 'null', 'one_pool', 'capacity'):
            runtime, builder = copy.deepcopy((self.runtime, self.builder))
            if missing in ('absent', 'null'):
                for pool in (runtime, builder):
                    pool['bounded_host'].pop('physical_storage')
                    pool['maintenance'].pop('capacity')
                    if missing == 'null':
                        pool['bounded_host']['physical_storage'] = None
                        pool['maintenance']['capacity'] = None
            elif missing == 'one_pool':
                builder['bounded_host'].pop('physical_storage')
            else:
                builder['maintenance'].pop('capacity')
            with self.subTest(missing=missing), self.assertRaisesRegex(ValueError, 'identical explicit'):
                validate_configuration(runtime, builder, self.public, file_size=lambda _: 100)
        self.assertEqual((self.root / 'physical-profile').read_bytes(), b'')

    def test_shared_peak_includes_old_sparse_copies_registry_and_workspace(self):
        _, peak, inodes = self.validate()
        self.assertEqual(peak, 2 * 1024 * 1024 + 65536 + 2 * (1000 + 2 * (200 + 100) + 200) + 2000 + 1000 + 65536 + 87)
        self.assertEqual(inodes, 512)
        activate_for_test(self.profile)
        lease = PhysicalProfileLease(self.profile)
        # Rootfs allocation is not inferred from current sparse block count.
        # Full growth leaves the largest operation headroom, including cleanup.
        for allocated in (0, 1, peak // 2, peak):
            self.assertTrue(lease.admit(activation_budget(self.profile)['required_bytes'] - allocated))
        self.assertFalse(lease.admit(publication_headroom(self.profile) - 1))
        lease.close()

    def test_cache_shares_payload_peak_and_retains_temporary_and_metadata_checks(self):
        baseline, _ = envelope(self.profile)
        cache = dict(namespace=self.runtime['namespace'], root=str(self.root / 'cache'), max_entries=2, max_downloads=1,
            max_entry_bytes=1000, artifact_bytes=2000, temporary_bytes=1000,
            metadata_bytes=4096 + 2 * 2 * (64 * 1024 + 4096), inode_budget=19)
        self.profile['host_template_caches'] = [cache]
        peak, _ = envelope(self.profile)
        self.assertEqual(peak - baseline, cache['artifact_bytes'] + cache['metadata_bytes'])
        for name, value in (('temporary_bytes', 999), ('metadata_bytes', cache['metadata_bytes'] - 1),
                            ('inode_budget', 18), ('max_downloads', 3),
                            ('max_entry_bytes', 2001), ('artifact_bytes', True)):
            changed = copy.deepcopy(self.profile)
            changed['host_template_caches'][0][name] = value
            with self.subTest(field=name), self.assertRaises(ValueError):
                envelope(changed)
        changed = copy.deepcopy(self.profile)
        changed['host_template_caches'][0]['root'] = self.profile['public_build']['registry_root']
        with self.assertRaisesRegex(ValueError, 'overlap'):
            envelope(changed)

    def test_cache_inode_and_byte_overflow_cannot_hide_in_original_overhead(self):
        self.profile['host_template_caches'] = [dict(namespace=self.runtime['namespace'], root=str(self.root / 'cache'),
            max_entries=2, max_downloads=1, max_entry_bytes=1, artifact_bytes=1,
            temporary_bytes=1, metadata_bytes=4096 + 2 * 2 * (64 * 1024 + 4096), inode_budget=512)]
        with self.assertRaisesRegex(ValueError, 'inode provision'):
            envelope(self.profile)
        self.profile['filesystem_overhead_inodes'] = 1024
        self.profile['host_template_caches'][0]['artifact_bytes'] = 2**63 - 1
        with self.assertRaisesRegex(ValueError, 'overflow'):
            envelope(self.profile)

    def test_each_pool_has_a_distinct_finite_cache_and_all_copies_are_charged(self):
        baseline, _ = envelope(self.profile)
        caches = [dict(namespace=settings['namespace'], root=str(self.root / ('cache-' + role)),
            max_entries=1, max_downloads=1, max_entry_bytes=1000, artifact_bytes=1000,
            temporary_bytes=1000, metadata_bytes=4096 + 2 * (64 * 1024 + 4096), inode_budget=14)
            for role, settings in (('runtime', self.runtime), ('builder', self.builder))]
        self.profile['host_template_caches'] = caches
        peak, _ = envelope(self.profile)
        self.assertEqual(peak - baseline, sum(c['artifact_bytes'] + c['metadata_bytes'] for c in caches))
        for invalid in (None, caches * 2, [caches[0], caches[0]],
                        [dict(caches[0], namespace='f' * 16)],
                        [caches[0], dict(caches[1], root=caches[0]['root'])]):
            candidate = dict(self.profile, host_template_caches=invalid)
            with self.subTest(caches=invalid), self.assertRaises(ValueError):
                envelope(candidate)
        old = dict(self.profile)
        old['host_template_cache'] = old.pop('host_template_caches')
        with self.assertRaisesRegex(ValueError, 'fixed physical profile'):
            envelope(old)

    def test_original_private_cache_lock_cannot_be_missing_exposed_or_aliased(self):
        cache_root = self.root / 'cache'
        cache_root.mkdir(mode=0o700)
        self.profile['host_template_caches'] = [dict(namespace=self.runtime['namespace'],
            root=str(cache_root), max_entries=1, max_downloads=1, max_entry_bytes=1000,
            artifact_bytes=1000, temporary_bytes=1000,
            metadata_bytes=4096 + 2 * (64 * 1024 + 4096), inode_budget=14)]
        activate_for_test(self.profile)
        lock = cache_root / '.cache.lock'
        with self.assertRaises(FileNotFoundError):
            PhysicalProfileLease(self.profile)
        lock.touch(mode=0o600)
        lease = PhysicalProfileLease(self.profile)
        lock.chmod(0o644)
        with self.assertRaisesRegex(ValueError, 'cache lock'):
            lease.validate()
        lock.chmod(0o600)
        lock.write_bytes(b'not an empty lock')
        with self.assertRaisesRegex(ValueError, 'cache lock'):
            lease.validate()
        lock.write_bytes(b'')
        os.link(lock, cache_root / 'extra-link')
        with self.assertRaisesRegex(ValueError, 'cache lock'):
            lease.validate()
        lease.close()

    def test_public_owner_is_explicit_and_not_a_general_private_path_exception(self):
        for name in ('workspace_owner_uid','registry_owner_uid'):
            for owner in (None, True, -1, 2**32):
                changed = copy.deepcopy(self.profile)
                changed['public_build'][name] = owner
                with self.subTest(field=name,owner=owner), self.assertRaisesRegex(ValueError, 'owner'):
                    envelope(changed)
        # A foreign owner is allowed only for the exact public roots. It does
        # not permit the coordination file or native pool to change owner.
        self.profile['public_build']['registry_owner_uid'] = os.geteuid() + 1
        activate_for_test(self.profile)
        with self.assertRaisesRegex(ValueError, 'private'):
            PhysicalProfileLease(self.profile)

    def test_single_runtime_snapshot_quota_is_not_a_startup_allocation(self):
        profile = dict(self.profile, public_build=None)
        profile['pools'] = [dict(profile['pools'][0], chroot_base='/sandbox-material/v')]
        fixed_bytes, inodes = envelope(profile)
        service = dict(root='/sandbox-material/s', owner_uid=0, peak_bytes=29 * 1024**3,
                       inode_budget=8, on_demand_capture=True)
        self.assertEqual(envelope(dict(profile, service_data=[service])), (fixed_bytes, inodes))
        with self.assertRaises(ValueError):
            envelope(dict(profile, service_data=[dict(service, root='/unexpected')]))

    def test_two_slot_declaration_separates_project_and_full_filesystem_inodes(self):
        native = self.runtime
        profile = dict(self.profile, public_build=None, filesystem_overhead_inodes=4096)
        profile['pools'] = [dict(self.profile['pools'][0], host_metadata_inodes=2048,
                                 chroot_base=str(self.root/'p/v'))]
        native['bounded_host']['physical_storage'] = profile
        catalog = dict(templates=[dict(kernel=dict(size_bytes=45435440),
                                       rootfs=dict(size_bytes=10*1024**3))])
        layout = dict(hosts=[self.root], registry=self.root/'registry', center_identity=(0, 0))
        registry = dict(max_artifact_bytes_global=11*1024**3, max_templates_global=1)
        material = dict(root=str(self.root/'p/s'), owner_uid=0, peak_bytes=64*1024**3,
                        inode_budget=8192, on_demand_capture=True)
        role_names = ('center-control', 'center-assets', 'writer', 'redis', 'logs', 'host-control')
        role_inodes = (32, 32, 16, 64, 64, 32)
        services = [dict(root=str(self.root/name), owner_uid=0, peak_bytes=4096, inode_budget=amount)
                    for name, amount in zip(role_names, role_inodes, strict=True)]
        services.append(material)
        with self.assertRaisesRegex(ValueError, 'insufficient inode provision'):
            profile_declaration([native], [catalog], layout, registry=registry,
                                service_peaks=copy.deepcopy(services), physical_inodes=8192)
        declared = profile_declaration([native], [catalog], layout, registry=registry,
                                       service_peaks=copy.deepcopy(services), derive_physical_inodes=True)
        self.assertEqual(declared['filesystem_overhead_inodes'], 10539)
        self.assertEqual(activation_budget(declared)['required_inodes'], 21078)
        self.assertEqual(declared['service_data'][-2], material)
        explicit = profile_declaration([native], [catalog], layout, registry=registry,
                                       service_peaks=services, physical_inodes=10539)
        self.assertEqual(explicit, declared)

    def test_service_data_has_explicit_roots_owners_and_separate_peak_not_hidden_overhead(self):
        baseline, _ = envelope(self.profile)
        for name in ('center-material','redis-data'):
            (self.root/name).mkdir(mode=0o700)
        services = [dict(root=str(self.root/name),owner_uid=os.geteuid(),
            peak_bytes=1024*1024,inode_budget=8) for name in ('center-material','redis-data')]
        self.profile['service_data'] = services
        self.assertEqual(envelope(self.profile)[0]-baseline,2*1024*1024)
        self.assertEqual(self.profile['filesystem_overhead_bytes'],2*1024*1024+65536)
        activate_for_test(self.profile)
        lease = PhysicalProfileLease(self.profile)
        lease.close()
        for invalid in (None,services*5,[services[0],services[0]],
                        [dict(services[0],owner_uid=True)], [dict(services[0],peak_bytes=0)],
                        [dict(services[0],root=self.profile['public_build']['registry_root'])],
                        [dict(services[0],root=str(self.root/'runtime'))],
                        [dict(services[0],root=str(self.root/'center-material/sub')) , services[0]],
                        [dict(services[0],peak_bytes=2**63-1)]):
            with self.subTest(services=invalid),self.assertRaises(ValueError):
                envelope(dict(self.profile,service_data=invalid))
        services[0]['owner_uid'] += 1
        activate_for_test(self.profile)
        with self.assertRaisesRegex(ValueError,'private'):
            PhysicalProfileLease(self.profile)

    def test_peer_mismatch_rollback_roles_and_copy_bounds_refuse(self):
        self.builder["max_disk_bytes_global"] += 1
        with self.assertRaisesRegex(ValueError, "pool budget"):
            self.validate()
        self.builder["max_disk_bytes_global"] -= 1
        self.builder["bounded_host"].pop("physical_storage")
        with self.assertRaisesRegex(ValueError, "identical explicit"):
            self.validate()
        self.builder["bounded_host"]["physical_storage"] = copy.deepcopy(self.profile)
        self.profile["pools"][1]["role"] = "runtime"
        with self.assertRaisesRegex(ValueError, "roles"):
            envelope(self.profile)
        self.profile["pools"][1]["role"] = "builder"
        for settings in (self.runtime, self.builder):
            settings["bounded_host"]["physical_storage"]["pools"][0]["kernel_copy_bytes"] = 199
        with self.assertRaisesRegex(ValueError, "copy maximum"):
            self.validate()

    def test_unactivated_replaced_or_altered_marker_refuses(self):
        with self.assertRaises((ValueError, json.JSONDecodeError)):
            PhysicalProfileLease(self.profile)
        activate_for_test(self.profile)
        lease = PhysicalProfileLease(self.profile)
        path = Path(self.profile["coordination_file"])
        contents = path.read_bytes()
        path.rename(self.root / "previous")
        path.write_bytes(contents)
        path.chmod(0o600)
        with self.assertRaisesRegex(ValueError, "identity changed"):
            lease.admit(envelope(self.profile)[0])
        lease.close()
        with self.assertRaisesRegex(ValueError, "unactivated or changed"):
            PhysicalProfileLease(self.profile)

    def test_known_inode_universe_and_rounding_cannot_be_omitted(self):
        self.profile["filesystem_overhead_inodes"] = 1
        with self.assertRaisesRegex(ValueError, "inode provision"):
            envelope(self.profile)
        self.profile["filesystem_overhead_inodes"] = 512
        self.profile["filesystem_overhead_bytes"] = 1
        activate_for_test(self.profile)
        with self.assertRaisesRegex(ValueError, "rounding"):
            PhysicalProfileLease(self.profile)

    def test_public_journal_cannot_initialize_outside_workspace(self):
        self.public["bounded_builds"]["database_bytes"] = self.public["limits"]["workspace_bytes"]
        with self.assertRaisesRegex(ValueError, "complete public journal"):
            self.validate()
        self.assertEqual(list((self.root / "public").iterdir()), [])

    def test_noncanonical_path_spellings_are_rejected(self):
        for spelling in ("/root/./physical", "/root//physical", "/root/physical/"):
            candidate = copy.deepcopy(self.profile)
            candidate["coordination_file"] = spelling
            with self.assertRaisesRegex(ValueError, "canonical"):
                envelope(candidate)

    def test_direct_store_rejects_journal_and_budget_mismatch_before_mutation(self):
        from tools.template_build_store import BuildStore, MIB
        from tools.tests.test_template_build_service import limits
        bounded = {"namespace": 17, "windows": {"max_open_windows": 4, "max_duration_ms": 600000},
                   "retention_ms": 1000, "max_request_bytes": 2048, "max_result_bytes": 8192,
                   "max_record_bytes": 65536, "database_bytes": 8 * MIB, "wal_bytes": 17 * MIB,
                   "recovery_reserve_bytes": 8 * MIB,
                   "helper": {"path": "/explicit-test-helper", "sha256": "a" * 64, "owner_uid": os.geteuid(),
                              "max_input_bytes": 65536, "max_output_bytes": 65536, "timeout_seconds": 5}}
        values = limits()
        values.update(workspace_bytes=2000, max_jobs=2)
        with self.assertRaisesRegex(ValueError, "complete public journal"):
            BuildStore(self.root / "public", values, bounded=bounded, physical_profile=self.profile)
        self.assertEqual(list((self.root / "public").iterdir()), [])
        values["workspace_bytes"] = 40 * MIB
        with self.assertRaisesRegex(ValueError, "exact bounded build root and budgets"):
            BuildStore(self.root / "public", values, bounded=bounded, physical_profile=self.profile)
        self.assertEqual(list((self.root / "public").iterdir()), [])

    def test_uncertain_matching_marker_durability_fails_before_build_writes(self):
        from unittest.mock import patch
        activate_for_test(self.profile)
        with patch("tools.template_physical_storage.os.fsync", side_effect=OSError("injected sync failure")):
            with self.assertRaisesRegex(OSError, "sync failure"):
                PhysicalProfileLease(self.profile)
        self.assertEqual(list((self.root / "public").iterdir()), [])
        lease = PhysicalProfileLease(self.profile)
        lease.close()

    def test_null_pool_options_refuse_before_physical_writes(self):
        for settings in (self.runtime, self.builder):
            settings["bounded_host"] = None
            settings["maintenance"] = None
        with self.assertRaisesRegex(ValueError, "identical explicit"):
            self.validate()
        self.assertEqual(Path(self.profile["coordination_file"]).read_bytes(), b"")
        self.runtime["maintenance"] = ["invalid"]
        with self.assertRaisesRegex(ValueError, "optional physical"):
            self.validate()

    def test_missing_capacity_and_profiles_refuse_without_activation(self):
        for settings in (self.runtime, self.builder):
            settings.pop("maintenance")
            settings["bounded_host"].pop("physical_storage")
        with self.assertRaisesRegex(ValueError, "identical explicit"):
            self.validate()
        self.assertEqual(Path(self.profile["coordination_file"]).read_bytes(), b"")

    def test_overflow_and_public_untracked_history_refuse(self):
        self.profile["pools"][0]["max_host_slots"] = 2**63 - 1
        with self.assertRaisesRegex(ValueError, "overflow"):
            envelope(self.profile)
        self.public["limits"]["max_jobs"] = 10000
        with self.assertRaisesRegex(ValueError, "workspace/registry"):
            self.validate()


if __name__ == "__main__":
    unittest.main()
