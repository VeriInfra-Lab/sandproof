"""Add the isolated Save registration to the original #1030 staged roles."""
from pathlib import Path
import re

from _hot_fanout_config import descriptor_digest


PROFILE_FIELDS = {'scope', 'workload', 'storage_bytes', 'limits', 'root', 'template', 'tool',
                  'runtime', 'max_checkpoints', 'max_bytes', 'stream_timeout_ms'}
LIMIT_FIELDS = {'max_operations', 'max_storage_bytes_per_owner', 'max_executions_per_owner',
                'default_retention_ms', 'max_retention_ms', 'result_retention_ms'}


def value_or_error(condition, message):
    if not condition:
        raise ValueError(message)


def digest_bytes(value):
    return (type(value) is list and len(value) == 32 and
            all(type(item) is int and 0 <= item <= 255 for item in value))


def positive(value, upper=2**63 - 1):
    return type(value) is int and 0 < value <= upper


def validate_profile(profile):
    value_or_error(type(profile) is dict and set(profile) == PROFILE_FIELDS,
                   'exact approved Gate A profile required')
    value_or_error(type(profile['scope']) is str and re.fullmatch(r'[A-Za-z0-9_.-]{1,64}', profile['scope'])
                   and type(profile['workload']) is str and re.fullmatch('[0-9a-f]{32}', profile['workload'])
                   and type(profile['runtime']) is str and re.fullmatch(r'vm-[0-9a-f]{16}-[1-9][0-9]*',
                       profile['runtime'])
                   and type(profile['root']) is str and Path(profile['root']).is_absolute()
                   and digest_bytes(profile['template']) and digest_bytes(profile['tool']),
                   'approved workload, runtime, absolute material root and asset pins required')
    limits = profile['limits']
    value_or_error(type(limits) is dict and set(limits) == LIMIT_FIELDS
                   and all(positive(value) for value in limits.values())
                   and all(positive(limits[key], 65535) for key in ('max_operations', 'max_executions_per_owner'))
                   and limits['default_retention_ms'] <= limits['max_retention_ms'],
                   'invalid original checkpoint limits')
    value_or_error(positive(profile['max_checkpoints'], 2**32 - 1)
                   and positive(profile['max_bytes'])
                   and positive(profile['storage_bytes'], min(profile['max_bytes'], limits['max_storage_bytes_per_owner']))
                   and positive(profile['stream_timeout_ms'], 86400000), 'invalid original checkpoint byte/time bounds')


def protected_checkpoint_save(center, hosts, profile):
    validate_profile(profile)
    [host] = hosts
    [template] = center['templates']['templates']
    [credential] = center['credentials']
    [tenant] = center['tenants']
    pin = host['native']['hot_fanout']['template']
    revision = f"{template['template_id']}-{template['revision']}"
    value_or_error(credential['tenant'] == template['owner'] == 1 and tenant['tenant'] == '1'
                   and center['bind'].startswith('127.0.0.1:')
                   and center['deployment_id'] == host['inbox']['node']['deployment_id']
                   and center['template_registrations'] == [
                       {'template_id': template['template_id'], 'revision': revision}]
                   and center['branching']['template_revisions'] == [revision]
                   and profile['runtime'].startswith(f"vm-{host['native']['namespace']}-")
                   and digest_bytes(pin['descriptor_digest'])
                   and 'checkpoint_save' not in center and 'checkpoint_save' not in host,
                   'Gate A requires one original staged owner, template, deployment and native pin')
    grant = dict(deployment=center['deployment_id'], tenant=1,
                 descriptor_digest=list(descriptor_digest(template)))
    center['checkpoint_save'] = dict(revision=revision, scope=profile['scope'],
        storage_bytes=profile['storage_bytes'], limits=dict(profile['limits']), isolated_validation=grant)
    host['checkpoint_save'] = dict(revision=revision, scope=profile['scope'],
        root=profile['root'], template=profile['template'], tool=profile['tool'], runtime=profile['runtime'],
        native_pin=pin['checkpoint_id'], local_descriptor_digest=pin['descriptor_digest'],
        max_checkpoints=profile['max_checkpoints'], max_bytes=profile['max_bytes'],
        stream_timeout_ms=profile['stream_timeout_ms'], isolated_validation=dict(grant))
