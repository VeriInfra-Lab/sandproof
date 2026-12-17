"""Validate the isolated Save probe inputs before staging real roles."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from pathlib import Path
import re

from _gate_a_guest_assets import MEMCG_REVISION, MEMCG_SDK_REVISION, WORKLOAD
from _hot_fanout_config import (WHOLE_ROOT_GATE_C_REVISIONS, WHOLE_ROOT_REVISIONS,
                                WHOLE_ROOT_SCOPE, WHOLE_ROOT_TEMPLATE_ID)


WORKSPACE_SCOPE = 'training-workspace'
ABC_COPIES = 3
ABC_SESSIONS = 3  # One original, two sequential managed cold carriers.
ABC_OPERATIONS = 12
ABC_A_RETENTION_MS = 600_000
ABC_RETAINED_MS = 1_200_000


def abc_material_budget(mode, scope, single_save, standard_store, *, gate_b, cold_fork, matrix, fault, other_slice=False):
    if mode is None:
        return standard_store
    value_or_error(mode in ('delete', 'expiry') and scope == WHOLE_ROOT_SCOPE
                   and gate_b and cold_fork and not (matrix or fault or other_slice),
                   'A/B/C requires one ordinary protected whole-root Gate B deployment')
    return ABC_COPIES * single_save


POLICY_FIELDS = {'scope', 'storage_bytes', 'limits', 'root', 'tool_sha256',
                 'max_checkpoints', 'max_bytes', 'stream_timeout_ms'}
LIMIT_FIELDS = {'max_operations', 'max_storage_bytes_per_owner', 'max_executions_per_owner',
                'default_retention_ms', 'max_retention_ms', 'result_retention_ms'}


def value_or_error(condition, message):
    if not condition:
        raise ValueError(message)


def validate_delete_shared_selection(enabled, *, gate_b, cold_fork, package_inputs, matrix, fault_inputs):
    value_or_error(not enabled or (gate_b and cold_fork and all(package_inputs) and matrix is None
                   and not any(fault_inputs)),
                   'delete-shared requires the ordinary isolated Gate B whole-root cold configuration')


def validate_gate_selection(*, gate_b, cold_fork, live_restore, revision=None, gate_c=False, branch_restore=False):
    if branch_restore:
        value_or_error(gate_b and not (cold_fork or live_restore or gate_c)
                       and revision not in WHOLE_ROOT_GATE_C_REVISIONS
                       and (revision is None or revision in WHOLE_ROOT_REVISIONS),
                       'branch Restore requires a separate Gate B whole-root deployment')
        return
    if gate_c:
        value_or_error(not (gate_b or cold_fork or live_restore)
                       and (revision is None or revision in WHOLE_ROOT_GATE_C_REVISIONS),
                       'Gate C requires its dedicated isolated whole-root donor')
        return
    value_or_error(revision not in WHOLE_ROOT_GATE_C_REVISIONS,
                   'the Gate C donor requires explicit Gate C selection')
    value_or_error(live_restore == (gate_b and not cold_fork),
                   'select exactly one Gate B live Restore or cold Fork slice')
    if gate_b and revision is not None:
        approved = MEMCG_SDK_REVISION if live_restore else MEMCG_REVISION
        value_or_error(revision in (approved, *WHOLE_ROOT_REVISIONS), 'registered donor belongs to a different Gate B scenario')


def positive(value, upper=2**63 - 1):
    return type(value) is int and 0 < value <= upper


def checkpoint_geometry(receipt):
    """Read the protected donor's scope and exact full-copy material sizes."""
    binding = receipt['binding']
    template, revision = binding['template_id'], binding['revision']
    if template != WHOLE_ROOT_TEMPLATE_ID:
        value_or_error(revision not in WHOLE_ROOT_REVISIONS and 'whole_root' not in receipt,
                       'whole-root scope requires its exact registered donor')
        return WORKSPACE_SCOPE, 128 * 1024**2, 256 * 1024**2
    value_or_error(revision in WHOLE_ROOT_REVISIONS, 'unregistered whole-root template revision')
    whole = receipt.get('whole_root')
    value_or_error(type(whole) is dict, 'exact whole-root material geometry required')
    layer, process = whole.get('file_layer_bytes'), whole.get('process_bytes')
    value_or_error(whole.get('scope') == whole.get('mount_policy') == WHOLE_ROOT_SCOPE
                   and whole.get('workspace') == '/' and whole.get('filesystem') == 'ext4-overlayfs-full-v1'
                   and type(layer) is int and 1024**3 <= layer <= 3 * 1024**3 and layer % 4096 == 0
                   and type(process) is int and process == 64 * 1024**2,
                   'exact whole-root material geometry required')
    return WHOLE_ROOT_SCOPE, process + layer, 2 * (process + layer)


def validate_profile(profile, *, expected_scope=WORKSPACE_SCOPE):
    value_or_error(type(profile) is dict and set(profile) == POLICY_FIELDS | {'workload'},
                   'exact approved Gate A profile required')
    value_or_error(expected_scope in (WORKSPACE_SCOPE, WHOLE_ROOT_SCOPE) and profile['scope'] == expected_scope
                   and profile['workload'] == WORKLOAD
                   and type(profile['root']) is str and Path(profile['root']).is_absolute()
                   and type(profile['tool_sha256']) is str
                   and re.fullmatch('[0-9a-f]{64}', profile['tool_sha256']),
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
