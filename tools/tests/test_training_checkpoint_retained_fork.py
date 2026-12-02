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
    carrier_map, require_unpublished, selected_create, selection_plan, wrong_retained_descriptor,
)


def phase():
    bindings = []
    profiles = []
    for template, version in (('workcheckpoint', 'work-mode'), ('wholecheckpoint', 'stable-memcg-capture-diag-v6')):
        asset = dict(path='/protected/artifact', sha256='b'*64, size_bytes=20)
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


class RetainedFork(unittest.TestCase):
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
