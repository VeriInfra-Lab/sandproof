"""Validate the isolated Save probe inputs before staging real roles."""
from pathlib import Path
import re

from gate_a_guest_bundle import WORKLOAD


POLICY_FIELDS = {'scope', 'storage_bytes', 'limits', 'root', 'tool_sha256',
                 'max_checkpoints', 'max_bytes', 'stream_timeout_ms'}
LIMIT_FIELDS = {'max_operations', 'max_storage_bytes_per_owner', 'max_executions_per_owner',
                'default_retention_ms', 'max_retention_ms', 'result_retention_ms'}


def value_or_error(condition, message):
    if not condition:
        raise ValueError(message)


def positive(value, upper=2**63 - 1):
    return type(value) is int and 0 < value <= upper


def validate_profile(profile):
    value_or_error(type(profile) is dict and set(profile) == POLICY_FIELDS | {'workload', 'guest_bundle_sha256'},
                   'exact approved Gate A profile required')
    value_or_error(profile['scope'] == 'training-workspace' and profile['workload'] == WORKLOAD
                   and type(profile['root']) is str and Path(profile['root']).is_absolute()
                   and type(profile['tool_sha256']) is str
                   and re.fullmatch('[0-9a-f]{64}', profile['tool_sha256'])
                   and type(profile['guest_bundle_sha256']) is str
                   and re.fullmatch('[0-9a-f]{64}', profile['guest_bundle_sha256']),
                   'approved isolated workload, scope, material root and tool pin required')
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

    return {name: profile[name] for name in POLICY_FIELDS}
