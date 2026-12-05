"""Exact protected registration and actual managed Create verification."""
from copy import deepcopy
import hashlib
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))

from _hot_fanout_config import descriptor_digest, WHOLE_ROOT_SDK_DEFAULTS
from _retained_fork_acceptance import (
    REVISIONS, carrier_map, matrix_plan, require_unpublished, selected_create, selection_plan,
    wrong_retained_descriptor,
)


def phase(*, matrix=False):
    bindings = []
    profiles = []
    revisions = (tuple(('wholecheckpoint', revision.removeprefix('wholecheckpoint-')) for revision in REVISIONS)
                 if matrix else (('workcheckpoint', 'work-mode'),
                                 ('wholecheckpoint', 'stable-memcg-capture-diag-v6')))
    for ordinal, (template, version) in enumerate(revisions):
        asset = dict(path=f'/protected/artifact-{ordinal}', sha256=str(ordinal+1)*64, size_bytes=20)
        shape = dict(cpu_count=2, memory_mib=2048, disk_bytes=20, host_memory_bytes=4096)
        binding = dict(template_id=template, revision=version, owner=1, kernel=asset, rootfs=asset,
                       resources=shape, envd_version='0.1.0')
        if template == 'wholecheckpoint':
            binding['startup'] = deepcopy(WHOLE_ROOT_SDK_DEFAULTS)
        bindings.append(binding)
        profiles.append(dict(template_revision=f'{template}-{version}', template_digest=list(descriptor_digest(binding)),
                             resources=dict(instances=1, cpu=2, memory_bytes=4096, disk_bytes=20),
                             options=[123, 125], timeout_ms=1000, max_lifetime_ms=2000, startup_timeout_ms=2000))
    revisions = [profile['template_revision'] for profile in profiles]
    baseline = dict(deployment_id='one', templates=dict(templates=bindings),
                    template_registrations=[dict(template_id=binding['template_id'], revision=revision)
                                            for binding, revision in zip(bindings, revisions)],
                    nodes=[dict(node='one')], redis=dict(address='127.0.0.1:1000'), bind='127.0.0.1:2000',
                    credentials=[], tenants=[], bounds={}, branching=dict(template_revisions=revisions))
    configurations = []
    for primary, other in (profiles, profiles[::-1]):
        configuration = deepcopy(baseline)
        configuration['checkpoint_save'] = dict(revision=primary['template_revision'],
            isolated_validation=dict(descriptor_digest=primary['template_digest'], tenant=1),
            historical_fork=dict(cold_create=primary, retained_cold_creates=[other], trust_domain='original'))
        configurations.append(deepcopy(configuration))
    return configurations


def whole_matrix():
    centers = phase(matrix=True)
    versions, readers, materials, pins = [], [], [], []
    for ordinal, binding in enumerate(centers[0]['templates']['templates']):
        revision = REVISIONS[ordinal]
        digest = descriptor_digest(binding)
        material = dict(template=list(digest), base=list(bytes.fromhex(binding['rootfs']['sha256'])),
                        tool=[ordinal+1]*32, writer_runtime=[ordinal+2]*32, mount_rules=[3]*32, capture_policy=[4]*32)
        materials.append(dict(revision=revision, material=material))
        key = dict(template_revision=revision, scope='training-whole-root-v1',
                   template=material['template'], tool=material['tool'])
        versions.append(dict(key=key, format='whole_root_v1', verified_readers=[],
                             **{name:material[name] for name in ('base','writer_runtime','mount_rules','capture_policy')}))
        readers.append(dict(revision=revision, descriptor=key['template'], runtime=material['writer_runtime']))
        local = deepcopy(binding)
        cache = Path('/cache/artifacts')/hashlib.sha256(revision.encode() + b'\0' + digest).hexdigest()
        local['kernel']['path'], local['rootfs']['path'] = str(cache/'kernel'), str(cache/'rootfs.ext4')
        pins.append(dict(descriptor_digest=list(descriptor_digest(local)), checkpoint_bootstrap=True,
                         checkpoint_scope=key['scope'], max_branches=4, checkpoint_id='workspace-start'))
    result = []
    for ordinal, center in enumerate(centers):
        key, material = versions[ordinal]['key'], materials[ordinal]['material']
        center['checkpoint_save'].update(scope=key['scope'], whole_root_material=material,
                                         registered_whole_roots=materials, limits=dict(max_executions_per_owner=4))
        host_save = dict(revision=REVISIONS[ordinal], template=key['template'], scope=key['scope'],
                         tool=key['tool'], local_descriptor_digest=pins[ordinal]['descriptor_digest'],
                         native_pin='workspace-start', root='/material')
        host = dict(native=dict(hot_fanout=dict(template=pins[0], retained_templates=[pins[1]],
                                                max_branches_per_vm=4)),
                    checkpoint_save=host_save, template_cache=dict(root='/cache'),
                    checkpoint_preparation=dict(root='/material', readers=readers, material_versions=versions))
        result.extend([deepcopy(center), deepcopy(host)])
    return result


class RetainedFork(unittest.TestCase):
    def test_maintenance_single_registration_preserves_exact_native_and_physical_budget(self):
        from _checkpoint_carrier_maintenance import single_carrier_configs

        center, host, _, _ = whole_matrix()
        node = dict(deployment_id='one', node_id='host-runtime', node_generation=1)
        center['nodes'] = [dict(registration=dict(identity=node, templates=[]))]
        host['inbox'] = dict(node=node)
        original_center, original_host = deepcopy(center), deepcopy(host)
        single_center, single_host = single_carrier_configs(center, host)
        self.assertEqual((center, host), (original_center, original_host))
        self.assertEqual(set(carrier_map(single_center)), {REVISIONS[0]})
        self.assertEqual(single_host['native'], host['native'])
        self.assertEqual(single_host['template_cache'], host['template_cache'])
        self.assertEqual(single_host['checkpoint_preparation']['readers'],
                         host['checkpoint_preparation']['readers'][:1])
        self.assertEqual(len(single_host['checkpoint_preparation']['material_versions']), 1)

    def test_maintenance_single_registration_rejects_static_retirement_carrier(self):
        from _checkpoint_carrier_maintenance import single_carrier_configs

        center, host, _, _ = whole_matrix()
        node = dict(deployment_id='one', node_id='host-runtime', node_generation=1)
        center['nodes'] = [dict(registration=dict(identity=node, templates=[dict(revision=REVISIONS[0])]))]
        host['inbox'] = dict(node=node)
        with self.assertRaisesRegex(ValueError, 'dynamically cached carrier'):
            single_carrier_configs(center, host)

    def test_original_work_moves_to_retained(self):
        original, upgraded = phase()
        self.assertEqual(selection_plan(original, upgraded),
                         original['checkpoint_save']['historical_fork']['cold_create'])

    def test_reject_duplicate_wrong_binding_or_changed_resources(self):
        original, upgraded = phase()
        retained = selection_plan(original, upgraded)
        with self.assertRaisesRegex(ValueError, 'owner, digest or resources'):
            carrier_map(wrong_retained_descriptor(upgraded, retained))
        history = upgraded['checkpoint_save']['historical_fork']
        history['retained_cold_creates'][0]['startup_timeout_ms'] += 1
        with self.assertRaisesRegex(ValueError, 'exact carrier set'):
            selection_plan(original, upgraded)
        history['retained_cold_creates'].append(deepcopy(history['cold_create']))
        with self.assertRaisesRegex(ValueError, 'one registered revision'):
            carrier_map(upgraded)

    def test_selected_create_rejects_wrong_original_operation_or_template(self):
        original, upgraded = phase()
        retained = selection_plan(original, upgraded)
        key = dict(deployment='same', owner='1', window=1, sequence=5)
        create = {field: retained[field] for field in
                  ('template_revision', 'template_digest', 'resources', 'timeout_ms', 'max_lifetime_ms')}
        create.update(binding=dict(key=key), options_sha256=hashlib.sha256(bytes(retained['options'])).hexdigest())
        audit = dict(sandboxes=[dict(create=create)])
        self.assertEqual(selected_create(audit, key, retained)['binding']['key'], key)
        with self.assertRaises(ValueError):
            selected_create(audit, dict(key, sequence=6), retained)
        with self.assertRaisesRegex(ValueError, 'different registered carrier'):
            selected_create(audit, key, upgraded['checkpoint_save']['historical_fork']['cold_create'])

    def test_lifecycle_404_does_not_hide_a_published_sdk_connect(self):
        class SandboxNotFoundException(Exception):
            pass

        client = SimpleNamespace(owner_key='test', call=lambda *_args, **_kwargs: (404, None))
        modules = {'e2b.exceptions': SimpleNamespace(SandboxNotFoundException=SandboxNotFoundException)}
        with patch.dict(sys.modules, modules):
            with patch('_retained_fork_acceptance.connect', side_effect=SandboxNotFoundException) as connect:
                require_unpublished(client, ['branch-1', 'branch-2'])
                self.assertEqual(connect.call_count, 2)
            with patch('_retained_fork_acceptance.connect', return_value=object()):
                with self.assertRaisesRegex(ValueError, 'SDK Connect could reach'):
                    require_unpublished(client, ['branch-1'])

    def test_same_name_whole_root_phases_preserve_both_readers_and_pin_order(self):
        configs = whole_matrix()
        self.assertEqual(set(matrix_plan(*configs)), set(REVISIONS))
        v6_center, v6_host, v7_center, v7_host = configs
        for host in (v6_host, v7_host):
            host['native']['hot_fanout']['retained_templates'][0]['descriptor_digest'][0] ^= 1
        with self.assertRaisesRegex(ValueError, 'cached descriptor'):
            matrix_plan(v6_center, v6_host, v7_center, v7_host)

    def test_reject_reordered_native_pins_and_wrong_save_pin(self):
        v6_center, v6_host, v7_center, v7_host = whole_matrix()
        reordered = deepcopy(v7_host)
        hot = reordered['native']['hot_fanout']
        hot['template'], hot['retained_templates'][0] = hot['retained_templates'][0], hot['template']
        with self.assertRaisesRegex(ValueError, 'resource envelope'):
            matrix_plan(v6_center, v6_host, v7_center, reordered)
        v7_host['checkpoint_save']['local_descriptor_digest'] = v6_host['checkpoint_save']['local_descriptor_digest']
        with self.assertRaisesRegex(ValueError, 'Save writer differs'):
            matrix_plan(v6_center, v6_host, v7_center, v7_host)

    def test_reject_changed_reader_and_insufficient_branch_budget(self):
        configs = whole_matrix()
        configs[3]['checkpoint_preparation']['readers'][0]['runtime'] = [7]*32
        with self.assertRaises(ValueError):
            matrix_plan(*configs)
        configs = whole_matrix()
        for center in configs[::2]:
            center['checkpoint_save']['limits']['max_executions_per_owner'] = 3
        with self.assertRaisesRegex(ValueError, 'admit N=4'):
            matrix_plan(*configs)
