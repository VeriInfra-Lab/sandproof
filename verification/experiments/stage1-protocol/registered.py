"""Finite V3 wiring around the original drivers and shared native receipts.

The existing retained component and all original V0 targets remain separate.
Full native runs can set SANDPROOF_STAGE1_NATIVE_JOBS to 1–16 (default 1).
Only drivers with private builds run together, each on four exclusive CPUs.
This module neither implements a proof nor issues a shared native seal.
"""
import argparse
import ast
import copy
import fcntl
from concurrent.futures import FIRST_COMPLETED, FIRST_EXCEPTION, ThreadPoolExecutor, wait
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import time

ROOT = Path(__file__).resolve().parents[3]
HERE = Path('verification/experiments/stage1-protocol')
sys.path.insert(0, str(ROOT))
from tools.workspace_paths import source_path

def _convergence(root=ROOT):
    spec = importlib.util.spec_from_file_location('stage1_finite_convergence', root/HERE/'convergence.py')
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value


CONVERGENCE = _convergence()
_unload_spec = importlib.util.spec_from_file_location('stage1_unload_audits', ROOT/HERE/'unload_audits.py')
UNLOAD = importlib.util.module_from_spec(_unload_spec)
_unload_spec.loader.exec_module(UNLOAD)
CPU_PINNED_UNLOAD_JOBS = (UNLOAD.LABEL, UNLOAD.PARENT_LABEL)
PROFILES = ('full', 'create-delivery', CONVERGENCE.PROFILE)
CREATE_SCOPE = 'stage1-create-delivery'
CREATE_SOURCE_ENV = 'SANDPROOF_STAGE1_CREATE_SOURCE_ARCHIVE'
FORMAL_CPU_BUDGET = 64
FULL_WORKERS = (1, 2, 4, 8, FORMAL_CPU_BUDGET)
CREATE_WORKERS = (1, 2, 4, 8, 12)
CREATE_CPUS_PER_JOB = 4
# These original full-profile drivers have no minimum physical-affinity
# contract. Keep their original tool threads, commands and timeouts. New
# driver paths remain on four CPUs until their resource requirements are read.
FORMAL_SINGLE_CPU_DRIVERS = frozenset(str(HERE/driver) for driver in (
    'replay_formal.py', 'manifest_validation_formal.py',
    'create-observation/conversion_candidate.py', 'create-observation/guard_candidate.py',
    'serde-binding/admit.py', 'serde-binding/negative.py', 'parser-binding/negative.py',
    'decode-assembly/admit.py', 'decode-assembly/negative.py',
    *(f'{name}/formal.py' for name in (
        'result-confirmation', 'observation-bindings', 'resume-observation', 'unload-observation',
        'access-identity', 'renewal-confirmation', 'create-observation', 'json-wire',
        'schema-leaves', 'envelope-schema', 'envelope-bytes', 'envelope-budget',
        'envelope-writer', 'parser-binding', 'inbox-lookup', 'inbox-admission', 'inbox-record',
        'inbox-record-total', 'inbox-state', 'inbox-position', 'inbox-lineage', 'inbox-retained',
        'inbox-lifetimes', 'inbox-renewal-session', 'inbox-unload-resolution', 'inbox-entry-validation',
        'inbox-retired-identities', 'inbox-origin-selection', 'inbox-config', 'inbox-config-validation',
        'terminal-binding', 'retention-lane', 'native-retirement', 'session-shape', 'inbox-validation',
        'inbox-save', 'inbox-record-validation', 'inbox-load')),
))
ROOT_PROVIDER_PACKAGES = (
    'digest-uses', 'record-reply', 'standard-blob', 'standard-digest', 'standard-save-digest',
)
SOURCE_GUARD_PACKAGES = frozenset(('lifetime-row', 'pause-request', 'source-origin', 'source-question'))


def _original_reader(root=ROOT):
    spec = importlib.util.spec_from_file_location('stage1_fixed_original_readback', root/HERE/'original_readback.py')
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value

# This runs in a fresh child, before exec of the original driver. The threaded
# parent never changes its own affinity and never uses preexec_fn.
CPU_BOOTSTRAP = """import json, os, sys
requested = [int(n) for n in sys.argv[1].split(',')]
before = sorted(os.sched_getaffinity(0))
if (len(requested) not in (1, 4) or len(requested) != len(set(requested))
        or not set(requested) <= set(before)):
    raise RuntimeError('invalid admitted child CPU slot')
os.sched_setaffinity(0, set(requested))
actual = sorted(os.sched_getaffinity(0))
if actual != sorted(requested):
    raise RuntimeError('child CPU affinity differs from admission')
with open(sys.argv[2], 'x') as stream:
    kind = 'stage1-create-four-cpu-admission' if len(requested) == 4 else 'stage1-single-cpu-admission'
    json.dump(dict(kind=kind, requested=sorted(requested),
                   actual=actual, parent_allowed=before, pid=os.getpid()), stream)
os.execv(sys.argv[3], sys.argv[3:])
"""
NATIVE_ADMISSION_BOOTSTRAP = """import sys
from tools.acceptance_receipts import _run_registered_native_child
_run_registered_native_child(int(sys.argv[1]), sys.argv[2:])
"""
CREATE_SOURCE_MEMBERS = tuple('aeneas/backends/lean/Aeneas/'+name for name in (
    'Std/Scalar/CoreConvertNum.lean', 'Std/Scalar/Ops/Mul.lean', 'Std/Scalar/Ops/Add.lean',
    'Std/Scalar/Core.lean', 'Std/Core/Result.lean', 'Data/Discriminant.lean'))
# Fixed published package order. This is a complete delivery profile, not an
# operator-supplied subset of the full V3 obligations.
CREATE_CASES = {
    'create-selection': ('candidate', 'wrong-terminal', 'wrong-refusal',
                         'wrong-version', 'wrong-local', 'wrong-deadline'),
    'create-owner-successor': ('candidate', 'wrong-exclusion', 'wrong-sandbox-field',
                               'wrong-high-water', 'wrong-overflow'),
    'adopted-create': ('owners', 'selection'),
    'create-install': ('actual', 'wrong-sandbox', 'wrong-operation', 'wrong-high-water', 'wrong-frame'),
    'create-owner-check': ('actual', 'omit-local', 'skip-first-conflict', 'exclude-owner', 'retag-exhaustion'),
    'create-load-capacity': ('actual', 'wrong-owner-limit'),
    'create-high-water': ('actual', 'wrong-seed', 'wrong-write'),
    'create-deadline': ('actual', 'unchecked-cast', 'wrong-error'),
    'create-attachment-flow': ('actual', 'skip-save', 'eager-world'),
    'create-fixed-identity': ('actual', 'empty-namespace', 'truncate-number'),
    'create-lifetime-sql': ('actual', 'zero-deadline', 'empty-sandbox'),
    'create-standard-adapter': ('actual', 'default-world'),
}
CREATE_KINDS = {
    name: 'actual-'+name+'-development-batch' for name in CREATE_CASES
}
CREATE_KINDS.update({
    'adopted-create': 'adopted-v3-create-positive-correspondence-batch',
    'create-attachment-flow': 'actual-create-complete-flow-development',
    'create-fixed-identity': 'actual-fixed-identity-development-batch',
    'create-lifetime-sql': 'actual-lifetime-sql-development-batch',
    'create-standard-adapter': 'actual-standard-adapter-development-batch',
})
CREATE_NATIVE_COUNTS = dict(zip(CREATE_CASES, (9, 9, 28, 4, 12, 3, 3, 3, 6, 5, 6, 3)))
CREATE_RESTORED = {
    name: ('restored-candidate' if name in ('create-selection', 'create-owner-successor')
           else 'restored-actual' if name in ('adopted-create', 'create-install', 'create-owner-check',
                                             'create-fixed-identity', 'create-lifetime-sql') else 'restored')
    for name in CREATE_CASES
}
CREATE_ADOPTED_MUTANTS = (
    'owner-wrong-owner-guard', 'owner-wrong-world-maximum', 'owner-wrong-high-water', 'owner-wrong-overflow',
    'selection-wrong-terminal', 'selection-wrong-refusal', 'selection-wrong-version',
    'selection-wrong-local', 'selection-wrong-deadline',
    'successor-wrong-exclusion', 'successor-wrong-sandbox-field',
    'successor-wrong-high-water', 'successor-wrong-overflow',
)
CREATE_NATIVE_DRIVERS = tuple(('stage1-'+name, str(HERE/name/'native.py'), False)
                              for name in CREATE_CASES)


def check_profile(profile):
    if profile not in PROFILES:
        raise ValueError('unknown fixed Stage1 profile: '+str(profile))
    return profile


def native_scope(profile):
    check_profile(profile)
    if profile == CONVERGENCE.PROFILE:
        return CONVERGENCE.SCOPE
    return CREATE_SCOPE if profile == 'create-delivery' else 'stage1-protocol'


def _create_native_plan(name, data, root=ROOT):
    cases = (('actual', *CREATE_ADOPTED_MUTANTS) if name == 'adopted-create' else CREATE_CASES[name])
    expected = (*cases, CREATE_RESTORED[name])
    if name in ('create-selection', 'create-owner-successor'):
        original = data['native_plan']
        if set(original['expected_failures']) != set(cases[1:]):
            raise ValueError('missing/extra Create native rejection case: '+name)
        if (not isinstance(original.get('expected_clippy_errors', {}), dict)
                or set(original.get('expected_clippy_errors', {}))-set(cases[1:])):
            raise ValueError('unknown or positive Create mutant-lint case: '+name)
        result = {case: dict(test_count=original['test_count'],
                            expected_failures=original['expected_failures'].get(case, []),
                            expected_clippy_errors=original.get('expected_clippy_errors', {}).get(case, [])) for case in expected}
    else:
        result = copy.deepcopy(data['native_variants'])
    if name == 'adopted-create':
        # The same derived successor Rust file uses one provider's lint rule.
        # It still has its own native tests and must reach their exact failures.
        provider = _read(root/HERE/'create-owner-successor/inventory.json')
        canonical = _create_native_plan('create-owner-successor', provider, root)
        for case in CREATE_ADOPTED_MUTANTS:
            if case.startswith('successor-'):
                result[case]['expected_clippy_errors'] = copy.deepcopy(
                    canonical[case.removeprefix('successor-')]['expected_clippy_errors'])
    if tuple(result) != expected:
        raise ValueError('missing, extra or reordered Create native variant: '+name)
    for case, row in result.items():
        count = (10 if case.startswith('owner-') else 9) if name == 'adopted-create' and case in CREATE_ADOPTED_MUTANTS else CREATE_NATIVE_COUNTS[name]
        failures = row.get('expected_failures')
        errors = row.get('expected_clippy_errors', [])
        correct = case in (cases[0], CREATE_RESTORED[name])
        if (type(row.get('test_count')) is not int or row['test_count'] != count
                or not isinstance(failures, list) or any(not isinstance(n, str) for n in failures)
                or len(failures) != len(set(failures)) or len(failures) > count
                or bool(failures) != (not correct)):
            raise ValueError('Create native assertion inventory changed: '+name+':'+case)
        if (not isinstance(errors, list) or (correct and errors)
                or any(not isinstance(e, dict) or set(e) != {'code','message','source','line'}
                    or any(not isinstance(e[k], str) or not e[k] for k in ('code','message','source'))
                    or type(e['line']) is not int or e['line'] <= 0 for e in errors)):
            raise ValueError('invalid per-mutant Clippy inventory: '+name+':'+case)
        row['expected_clippy_errors'] = sorted(errors, key=lambda e:json.dumps(e, sort_keys=True))
    return result


def check_native_clippy(row, text, project, expected_errors):
    """Existing strict mutant diagnostics, preserving every duplicate error."""
    errors = []
    for line in text.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get('reason') != 'compiler-message' or message['message']['level'] != 'error':
            continue
        diagnostic = message['message']
        primary = [span for span in diagnostic['spans'] if span['is_primary']]
        if len(primary) != 1:
            raise ValueError('unexpected Clippy primary diagnostic')
        span = primary[0]
        source = Path(span['file_name'])
        if not source.is_absolute():
            source = project/source
        errors.append(dict(code=(diagnostic.get('code') or {}).get('code'),
            message=diagnostic['message'], source=str(source.relative_to(project)), line=span['line_start']))
    # Lib/test diagnostics may arrive in different orders; counts and every
    # field remain exact. A set would incorrectly lose duplicate diagnostics.
    errors.sort(key=lambda e:json.dumps(e, sort_keys=True))
    wanted = sorted(expected_errors, key=lambda e:json.dumps(e, sort_keys=True))
    if errors != wanted or row['exit_code'] != (101 if wanted else 0):
        raise ValueError('strict Clippy differs from the exact mutant-lint inventory')
    row['expected_mutant_lint_rejection'] = bool(wanted)
    row['clippy_errors'] = errors
    # This never records property_rejected: only the original Rust assertions do.


def create_profile(root=ROOT):
    """Bind the fixed 12 packages and every declared correct/mutant view."""
    if len(CREATE_CASES) != 12 or sum(map(len, CREATE_CASES.values())) != 42:
        raise ValueError('Create delivery must retain all 12 packages and 42 formal views')
    packages = []
    for name, cases in CREATE_CASES.items():
        path = root/HERE/name/'inventory.json'
        data = _read(path)
        views = data['views'] if name == 'adopted-create' else data['variants']
        if tuple(views) != cases:
            raise ValueError('Create formal view inventory changed: '+name)
        native = _create_native_plan(name, data, root)
        packages.append(dict(name=name, native_label='stage1-'+name,
            inventory_sha256=_sha(path), formal_cases=list(cases),
            native_views={case: dict(test_count=row['test_count'],
                expected_failures=row['expected_failures'],
                expected_clippy_errors=row.get('expected_clippy_errors', [])) for case, row in native.items()}))
    if sum(len(row['native_views']) for row in packages) != 66:
        raise ValueError('Create delivery must retain all 66 native views')
    return dict(profile='create-delivery', scope=CREATE_SCOPE, packages=packages,
                source_only=source_definition(root),
                cpus_per_job=CREATE_CPUS_PER_JOB, explicit_workers=list(CREATE_WORKERS), default_workers=1,
                formal_view_count=42, native_view_count=66, whole_v3=False)


def source_definition(root=ROOT):
    path = root/HERE/'native-source-inputs.json'
    data = _read(path)
    if (data.get('schema') != 1 or data.get('kind') != 'stage1-create-fixed-readonly-sources'
            or data.get('environment') != CREATE_SOURCE_ENV
            or data.get('contains_tool_binaries') is not False
            or set(data.get('files', {})) != set(CREATE_SOURCE_MEMBERS)
            or re.fullmatch('[0-9a-f]{64}', str(data.get('archive_sha256'))) is None
            or type(data.get('archive_bytes')) is not int or data['archive_bytes'] <= 0):
        raise ValueError('Create requires exactly its six fixed readonly source members')
    for row in data['files'].values():
        if (re.fullmatch('[0-9a-f]{64}', str(row.get('sha256'))) is None
                or type(row.get('bytes')) is not int or row['bytes'] <= 0):
            raise ValueError('invalid fixed readonly source identity')
    return dict(data, definition_sha256=_sha(path))


def _create_source_bytes(root=ROOT):
    definition = source_definition(root)
    value = os.environ.get(CREATE_SOURCE_ENV)
    if not value:
        raise ValueError('missing fixed source-only archive: '+CREATE_SOURCE_ENV)
    archive = Path(value)
    if (archive.is_symlink() or not archive.is_file()
            or archive.stat().st_size != definition['archive_bytes']
            or _sha(archive) != definition['archive_sha256']):
        raise ValueError('fixed Create source-only archive changed or missing')
    payload = {}
    with tarfile.open(archive, 'r:') as tar:
        for member in tar:
            name = member.name
            if name in payload or name not in definition['files'] or not member.isfile():
                raise ValueError('extra/duplicate/non-regular Create source member')
            data = tar.extractfile(member).read()
            wanted = definition['files'][name]
            if member.size != wanted['bytes'] or hashlib.sha256(data).hexdigest() != wanted['sha256']:
                raise ValueError('Create archived source bytes differ: '+name)
            payload[name] = data
    if set(payload) != set(CREATE_SOURCE_MEMBERS):
        raise ValueError('missing fixed Create source member')
    return definition, payload


def check_create_sources(root=ROOT):
    """Verify declared source bytes only; never install or execute a proof tool."""
    definition, _ = _create_source_bytes(root)
    for name, wanted in definition['files'].items():
        actual = root/'.tools'/name
        if (actual.is_symlink() or not actual.is_file() or actual.stat().st_size != wanted['bytes']
                or _sha(actual) != wanted['sha256']):
            raise ValueError('Create readonly source bytes differ: '+name)
    return definition


def prepare_create_sources(root=ROOT):
    """Native-only, six fixed text leaves; never overwrite an installed tool."""
    if os.environ.get('SANDPROOF_ACCEPTANCE_ROLE') != 'native':
        raise ValueError('source-only preparation belongs to the native host')
    definition, payload = _create_source_bytes(root)
    for name, content in payload.items():
        target = root/'.tools'/name
        if target.is_symlink() or (target.exists() and (not target.is_file()
                or _sha(target) != definition['files'][name]['sha256'])):
            raise ValueError('existing source/tool leaf differs; never overwrite it: '+name)
        if target.exists():
            continue
        for parent in target.parents:
            if parent == root:
                break
            if parent.is_symlink() or (parent.exists() and not parent.is_dir()):
                raise ValueError('do not create a source leaf through an existing tool alias')
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open('xb') as stream:
            stream.write(content)
        target.chmod(0o444)
    return check_create_sources(root)


# The inbox labels are the exact labels consumed by the existing formal.py.
TYPE_CASES = ('result-confirmation', 'observation-bindings', 'resume-observation',
              'unload-observation', 'access-identity', 'renewal-confirmation',
              'create-observation')
INBOX_CASES = {
    'inbox-lookup': ('correct', 'key-only'),
    'inbox-admission': ('correct', 'skip-node', 'skip-envelope'),
    'inbox-record': ('correct', 'skip-retention-window', 'wrong-recorded-version'),
    'inbox-append': ('correct', 'skip-sdk-gate', 'skip-prior-capture'),
    'inbox-record-total': ('correct', 'skip-sdk-gate', 'skip-prior-capture'),
    'inbox-state': ('correct', 'always-current', 'drop-operation'),
    'inbox-position': ('correct', 'always-current', 'drop-operation'),
    'inbox-lineage': ('correct', 'advance-unattached-resume', 'repeat-capture', 'skip-final-incarnation'),
    'inbox-retained': ('correct', 'reverse-compaction-bound', 'reverse-confirmation-bound', 'zero-version-adjacency'),
    'inbox-lifetimes': ('correct', 'skip-predecessor', 'keep-gap-predecessor', 'skip-final-deadline'),
    'inbox-renewal-session': ('correct', 'key-only-checkpoint', 'ignore-retained-frontier', 'ignore-unapplied-sdk'),
    'inbox-unload-resolution': ('correct', 'ignore-snapshot-phase', 'ignore-capture-operation', 'ignore-result-maximum'),
    'inbox-entry-validation': ('correct', 'duplicate-cap', 'key-sequence-only', 'requested-deadline-only'),
    'inbox-retired-identities': ('correct', 'key-sequence-only', 'ignore-active-conflicts', 'ignore-prior-session'),
    'inbox-origin-selection': ('correct', 'skip-resume', 'require-local-operation', 'return-first-slot'),
    'inbox-config': ('correct', 'halve-options-reservation', 'omit-manifest-copy', 'omit-global-reserve'),
    'inbox-config-validation': ('correct', 'host-version-range', 'omit-profile-bound', 'double-budget-limit'),
    'terminal-binding': ('correct', 'key-only-observation', 'allow-unload', 'omit-retention-shape', 'omit-version-relation'),
    'retention-lane': ('correct', 'ignore-successor', 'allow-pending', 'ignore-context', 'omit-slot', 'omit-window', 'oversize-encoding'),
    'native-retirement': ('correct', 'local-presence-only', 'omit-intent-binding', 'omit-worker-status', 'omit-quiescence-epoch', 'early-intent-encoding', 'oversize-encoding'),
    'session-shape': ('correct', 'wrong-first-lane', 'wrong-physical', 'wrong-refusal-field', 'wrong-last-session'),
    'inbox-validation': ('correct', 'wrong-owner-result', 'wrong-lane-guard', 'wrong-session-result'),
    'inbox-save': ('correct', 'wrong-validation', 'wrong-budget', 'wrong-zero-row', 'wrong-hash'),
    'inbox-record-validation': ('correct', 'wrong-validation', 'wrong-budget', 'wrong-zero-row', 'wrong-hash'),
    'inbox-load': ('correct', 'wrong-digest', 'wrong-canonical', 'wrong-validation', 'wrong-policy'),
}
V3_SLICE_NATIVE_DRIVERS = (
    ('stage1-create-transaction-link', str(HERE.parent/'create-transaction-link/native.py'), False),
    ('stage1-original-source-rows', str(HERE/'original-source-rows/native.py'), False),
)

NATIVE_DRIVERS = (
    ('stage1-protocol-manifest', 'verification/experiments/stage1-manifest/native.py', True),
    *((('stage1-protocol-' + name), str(HERE/name/'native.py'), True) for name in TYPE_CASES),
    *((('stage1-protocol-' + name), str(HERE/name/'native.py'), False) for name in
      ('envelope-budget', 'envelope-writer', 'serde-binding', 'parser-binding', 'decode-assembly')),
    *((('stage1-' + name), str(HERE/name/'native.py'), False) for name in INBOX_CASES
      if name != 'inbox-record-total'),
    ('source-live', 'tools/check_source_live_components.py', False),
    *V3_SLICE_NATIVE_DRIVERS,
    (UNLOAD.LABEL, str(UNLOAD.DRIVER), False),
    (UNLOAD.PARENT_LABEL, str(UNLOAD.PARENT_DRIVER), False),
    *CREATE_NATIVE_DRIVERS,
    *(row for row in CONVERGENCE.NATIVE_DRIVERS if row[0] not in {v[0] for v in CREATE_NATIVE_DRIVERS}),
)
CRATE_CASES = ('schema-leaves', 'envelope-schema', 'envelope-bytes', 'json-wire')
NATIVE_CASES = tuple(label for label, _, _ in NATIVE_DRIVERS) + tuple(
    'stage1-protocol-'+name for name in CRATE_CASES)
AUDIT_TEMPLATE_COUNT = 698
AUDIT_DECLARATION_COUNT = 3075


def native_labels(profile='full'):
    if check_profile(profile) == CONVERGENCE.PROFILE:
        return tuple(row[0] for row in CONVERGENCE.NATIVE_DRIVERS)
    return (tuple(label for label, _, _ in CREATE_NATIVE_DRIVERS)
            if check_profile(profile) == 'create-delivery' else NATIVE_CASES)


def _shared():
    from tools import acceptance_receipts
    return acceptance_receipts


def _read(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError('missing original regular result: ' + str(path))
    result = json.loads(path.read_text())
    if not isinstance(result, dict):
        raise ValueError('original result must be a JSON object: ' + str(path))
    return result


def _sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _invoke(root, driver, args, env=None, *, log=None, pass_fds=(), cpu_affinity=None, cpu_admission=None,
            cpu_width=CREATE_CPUS_PER_JOB, native_admission_fd=None):
    # Inherit stdout: only the original actual_files checker emits Checked lines.
    argv = [sys.executable, str(root/driver), *map(str, args)]
    if native_admission_fd is not None:
        argv = [sys.executable, '-c', NATIVE_ADMISSION_BOOTSTRAP, str(native_admission_fd), *argv[1:]]
        pass_fds = (*pass_fds, native_admission_fd)
    if cpu_affinity is not None:
        if (cpu_width not in (1, CREATE_CPUS_PER_JOB) or len(cpu_affinity) != cpu_width
                or len(set(cpu_affinity)) != cpu_width
                or any(type(n) is not int or n < 0 for n in cpu_affinity)
                or cpu_admission is None):
            raise ValueError('child requires an explicit CPU slot of the admitted width and an admission path')
        argv = [sys.executable, '-c', CPU_BOOTSTRAP, ','.join(map(str, cpu_affinity)),
                str(cpu_admission), *argv]
    if log is None:
        subprocess.run(argv, cwd=root, env=env, stdin=subprocess.DEVNULL, check=True, pass_fds=pass_fds)
    else:
        with Path(log).open('xb') as stream:
            subprocess.run(argv, cwd=root, env=env, stdin=subprocess.DEVNULL,
                           stdout=stream, stderr=subprocess.STDOUT, check=True, pass_fds=pass_fds)
    return argv


def _evidence(receipt):
    shared = _shared()
    return Path(os.environ['SANDPROOF_NATIVE_EVIDENCE'])/'commands'/shared.digest(receipt['key'])/'evidence'


def _original_file(receipt, relative):
    path = _evidence(receipt)/relative
    wanted = receipt['files'].get('evidence/' + relative)
    if not wanted or path.is_symlink() or not path.is_file() or _sha(path) != wanted:
        raise ValueError('missing/changed sealed original native file: ' + relative)
    return path


def _check_prepared_source(root, project, inputs, changes):
    """Bind the full private copy, including files untouched by preparation."""
    if project.is_symlink() or not project.is_dir():
        raise ValueError('private preparation must be a regular directory')
    expected = dict(inputs)
    expected.update(changes)
    for name, wanted in inputs.items():
        relative = Path(name)
        if relative.is_absolute() or '..' in relative.parts:
            raise ValueError('invalid prepared input path')
        original = root/relative
        if original.is_symlink() or not original.is_file() or _sha(original) != wanted:
            raise ValueError('original preparation input changed: ' + name)
    actual = {}
    for path in project.rglob('*'):
        if path.is_symlink():
            raise ValueError('private preparation contains a symlink')
        if path.is_file():
            actual[str(path.relative_to(project))] = _sha(path)
    if actual != expected:
        raise ValueError('private prepared source differs from original inputs and allowed changes')
    return expected


def _role_preparation(root, output, prepared):
    """Use the original installer to derive its exact permitted changes."""
    inputs = prepared['inputs']
    reference = output/'preparation-reference'
    reference.mkdir(mode=0o700)
    # These are all inputs read by install(..., 'schema-leaves'). A changed
    # installer needing more inputs fails rather than silently broadening this.
    for name in ('verification/extract-foundations/src/lib.rs',
                 str(HERE/'local-view.toml.in'),
                 str(HERE/'schema-leaves/protocol_leaves.rs.in'),
                 str(HERE/'schema-leaves/RoleLeaves.lean.in')):
        source = root/name
        if name not in inputs or _sha(source) != inputs[name]:
            raise ValueError('original role preparation input differs: ' + name)
        destination = reference/name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, destination)
    helper = root/HERE/'local_view.py'
    if str(HERE/'local_view.py') not in inputs or _sha(helper) != inputs[str(HERE/'local_view.py')]:
        raise ValueError('original role preparation algorithm changed')
    spec = importlib.util.spec_from_file_location('registered_original_role_installer', helper)
    installer = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(installer)
    changes = installer.install(reference, 'schema-leaves')
    allowed = {'lakefile.toml', 'verification/extract-foundations/src/lib.rs',
               'verification/extract-foundations/src/protocol_leaves.rs',
               'SandboxModel/Lifecycle/Protocol/RoleLeaves.lean'}
    if set(changes) != allowed:
        raise ValueError('unregistered original role preparation changes')
    project = output/'preparation/source'
    _check_prepared_source(root, project, inputs, changes)
    return changes


def _crate_native(root, output, name):
    """Original README commands for the slices without a native.py driver."""
    shared = _shared()
    output.mkdir(mode=0o700, parents=True)
    project = root
    if name == 'schema-leaves':
        preparation = output/'preparation'
        _invoke(root, HERE/name/'formal.py', ['--prepare-only', '--output', preparation])
        prepared = _read(preparation/'result.json')
        if prepared.get('prepared') is not True or prepared.get('complete') is True:
            raise ValueError('role native preparation must not execute a proof')
        project = preparation/'source'
        changes = _role_preparation(root, output, prepared)
        manifest = project/'verification/extract-foundations/Cargo.toml'
    else:
        manifest = root/HERE/name/'Cargo.toml'
    args = ['--locked', '--offline', '--manifest-path', str(manifest)]
    commands = [('check' if name == 'json-wire' else 'test',
                 ['cargo', 'check' if name == 'json-wire' else 'test', *args])]
    if name == 'schema-leaves':
        commands[0][1].append('protocol_leaves::tests::')
    commands.append(('clippy', ['cargo', 'clippy', *args, '--all-targets', '--', '-D', 'warnings']))
    if name == 'envelope-bytes':
        commands.append(('driver-tests', [sys.executable, str(root/HERE/name/'test_formal.py')]))
    records = []
    for label, command in commands:
        log = output/(label+'.log')
        if name == 'schema-leaves':
            _check_prepared_source(root, project, prepared['inputs'], changes)
        shared.native_run('stage1-protocol-'+name+'-'+label, command, root, log)
        if name == 'schema-leaves':
            _check_prepared_source(root, project, prepared['inputs'], changes)
        if label == 'test':
            count = {'schema-leaves': 8, 'envelope-schema': 7, 'envelope-bytes': 4}[name]
            if not re.search(r'test result: ok\. '+str(count)+r' passed; 0 failed; 0 ignored;', log.read_text()):
                raise ValueError('missing original crate test inventory: ' + name)
        records.append(dict(argv=command, log_sha256=_sha(log)))
    result = dict(kind='registered-original-crate-native', complete=True, commands=records,
                  assertions_run=name != 'json-wire', production_modified=False,
                  role_preparation_only=name == 'schema-leaves')
    if name == 'schema-leaves':
        result['preparation_result_sha256'] = _sha(preparation/'result.json')
        result['allowed_preparation_changes'] = changes
        result['prepared_inputs_sha256'] = shared.digest(prepared['inputs'])
        result['prepared_rust_inputs'] = {name: _sha(project/name) for name in (
            'verification/extract-foundations/Cargo.toml',
            'verification/extract-foundations/src/lib.rs',
            'verification/extract-foundations/src/protocol_leaves.rs')}
        template = root/HERE/'schema-leaves/protocol_leaves.rs.in'
        result['original_eight_test_source'] = dict(path=str(template), sha256=_sha(template),
            private_path=str(project/'verification/extract-foundations/src/protocol_leaves.rs'),
            filter='protocol_leaves::tests::', required_passed=8)
    (output/'result.json').write_text(json.dumps(result, indent=2)+'\n')


def _variant_choices(path):
    tree = ast.parse(path.read_text())
    call, = [node for node in ast.walk(tree) if isinstance(node, ast.Call)
             and isinstance(node.func, ast.Attribute) and node.func.attr == 'add_argument'
             and node.args and isinstance(node.args[0], ast.Constant)
             and node.args[0].value == '--variant']
    choices, = [keyword.value for keyword in call.keywords if keyword.arg == 'choices']
    result = []
    for node in choices.elts:
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            result.append(node.value)
        elif (isinstance(node, ast.Starred) and isinstance(node.value, ast.Attribute)
                and node.value.attr in ('MUTATIONS', 'FAILURES')):
            # The complete inbox drivers keep their real mutation cases beside
            # the Rust mutation function; record-validation uses that same save
            # mutation set, with additional assertions for its composition.
            sources = {
                'inbox-validation': HERE/'inbox-validation/mutations.py',
                'inbox-save': HERE/'inbox-save/mutations.py',
                'inbox-record-validation': HERE/'inbox-save/mutations.py',
                'inbox-load': HERE/'inbox-load/mutations.py',
            }
            source = (path.parents[4]/sources[path.parent.name]
                      if path.parent.name in sources else path.parent/'prepare.py')
            preparation = ast.parse(source.read_text())
            mutations, = [statement.value for statement in preparation.body
                          if isinstance(statement, ast.Assign) and any(
                              isinstance(t, ast.Name) and t.id == node.value.attr for t in statement.targets)]
            if not isinstance(mutations, ast.Dict):
                raise ValueError('mutation cases must remain an explicit dictionary: ' + str(source))
            result += [ast.literal_eval(key) for key in mutations.keys]
        else:
            raise ValueError('unregistered original variant declaration: ' + str(path))
    return tuple(result)


def validate_metadata_inputs(root=ROOT, *, profile='full'):
    """Check explicit current input digests, not historical patches or globals."""
    check_profile(profile)
    directories = ({HERE/name for name in CONVERGENCE.CASES}
                   if profile == CONVERGENCE.PROFILE else {HERE/name for name in CREATE_CASES})
    if profile == 'full':
        directories.update((HERE, Path('verification/experiments/stage1-manifest')))
        directories.update(Path(path).parent for path in audit_template_paths(root))
        directories.update(Path(driver).parent for _, driver, _ in NATIVE_DRIVERS)
        directories.update(Path(job['driver']).parent for job in formal_plan(Path('/unused'), root=root))
    names = subprocess.check_output(['git', 'ls-files', '-z', '--',
        str(HERE), 'verification/experiments/stage1-manifest'], cwd=root).decode().split('\0')
    checked = {}
    for name in sorted(filter(None, names)):
        path = Path(name)
        if path.parent not in directories or path.name not in ('inventory.json', 'candidate.json', 'frozen.json'):
            continue
        data = _read(root/path)
        fields = ('inputs', 'base_sources', 'production_inputs')
        if path.parent in {HERE/name for name in (*CREATE_CASES, *CONVERGENCE.CASES)}:
            fields += ('source_inputs',)
        if path.name == 'inventory.json' and path.parent.parent == HERE:
            package = path.parent.name
            if package in ROOT_PROVIDER_PACKAGES or package in SOURCE_GUARD_PACKAGES:
                if 'providers' not in data:
                    raise ValueError('missing reviewed providers in registered inventory: ' + name)
                fields += ('providers',)
            if package in SOURCE_GUARD_PACKAGES:
                # Match the active source guards in these four native drivers.
                for field in ('inputs', 'templates', 'drivers'):
                    if field not in data:
                        raise ValueError('missing reviewed ' + field + ' in registered inventory: ' + name)
                fields += ('templates', 'drivers')
        if path.name == 'frozen.json':
            fields += ('extraction_inputs', 'native_rust_inputs')
        for field in fields:
            if field not in data:
                continue
            if not isinstance(data[field], dict):
                raise ValueError('invalid explicit source digest field: ' + name + ':' + field)
            for relative, wanted in data[field].items():
                source = Path(relative)
                if (source.is_absolute() or '..' in source.parts or not isinstance(wanted, str)
                        or re.fullmatch('[0-9a-f]{64}', wanted) is None):
                    raise ValueError('invalid explicit source digest entry: ' + name)
                actual = root/source
                if actual.is_symlink() or not actual.is_file() or _sha(actual) != wanted:
                    raise ValueError('registered source digest differs: ' + name + ':' + field + ':' + relative)
            checked[name+':'+field] = len(data[field])
    return checked


def validate_registration(root=ROOT, *, profile='full'):
    """Fail before execution if a required native case or Rust mutant was lost."""
    check_profile(profile)
    create_profile(root)
    if len(NATIVE_CASES) != 79 or len(set(NATIVE_CASES)) != 79:
        raise ValueError('duplicate native registration')
    if profile == 'full':
        for name, variants in INBOX_CASES.items():
            if variants != _variant_choices(root/HERE/name/'formal.py'):
                raise ValueError('missing/extra original variant: ' + name)
        if INBOX_CASES['inbox-append'] != INBOX_CASES['inbox-record-total']:
            raise ValueError('total must cover exactly the original append variants')
    for job in formal_plan(Path('/unused'), root=root, profile=profile):
        if not set(job['native']) <= set(NATIVE_CASES):
            raise ValueError('missing native registration: ' + job['name'])
        if not (root/job['driver']).is_file():
            raise ValueError('missing original driver: ' + job['driver'])
        if '--case' in job['args']:
            tree = ast.parse((root/job['driver']).read_text())
            for statement in tree.body:
                if isinstance(statement, ast.Assign) and any(
                        isinstance(t, ast.Name) and t.id == 'CASES' for t in statement.targets):
                    if set(job['cases']) != set(ast.literal_eval(statement.value)):
                        raise ValueError('missing/extra original CASES: ' + job['name'])
    if profile == 'full':
        templates = audit_templates(root)
        for package in UNLOAD.PACKAGES:
            UNLOAD.package_audits(templates, package)
    validate_metadata_inputs(root, profile=profile)


# Each of these original drivers builds every variant under its own output
# directory. Keep shared-target, locked and producer-dependent work in order.
_PRIVATE_NATIVE_COMPONENTS = frozenset("""
    inbox-lookup inbox-admission inbox-record inbox-append inbox-state inbox-position
    inbox-lineage inbox-retained inbox-lifetimes inbox-renewal-session inbox-unload-resolution
    inbox-entry-validation inbox-retired-identities inbox-origin-selection inbox-config
    inbox-config-validation terminal-binding retention-lane native-retirement session-shape
    inbox-validation inbox-save inbox-record-validation inbox-load
""".split())


def _native_worker_slots(profile):
    setting = os.environ.get('SANDPROOF_STAGE1_NATIVE_JOBS', '1')
    if not re.fullmatch(r'[1-9]|1[0-6]', setting):
        raise ValueError('SANDPROOF_STAGE1_NATIVE_JOBS must be an integer from 1 to 16')
    workers = int(setting)
    if workers == 1 or profile != 'full':
        return ()
    allowed = sorted(os.sched_getaffinity(0))
    needed = workers * CREATE_CPUS_PER_JOB
    if len(allowed) < needed:
        raise ValueError(f'{workers} native workers require {needed} admitted CPUs')
    return _cpu_slots(profile, workers, allowed)


def _native_batches(drivers, workers):
    batch = []
    for row in drivers:
        label, driver, needs_archive = row
        component = Path(driver).parent.name
        if (workers == 1 or needs_archive or component not in _PRIVATE_NATIVE_COMPONENTS
                or component in CONVERGENCE.LOCKED_NATIVE or component in CONVERGENCE.CASES
                or label != 'stage1-' + component or Path(driver) != HERE/component/'native.py'):
            if batch:
                yield batch
                batch = []
            yield [row]
            continue
        batch.append(row)
        if len(batch) == workers:
            yield batch
            batch = []
    if batch:
        yield batch


def _run_native_drivers(drivers, slots, run_driver):
    receipts = {}
    workers = len(slots) or 1
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for batch in _native_batches(drivers, workers):
            if len(batch) == 1:
                label, receipt = run_driver(batch[0])
                receipts[label] = receipt
                continue
            futures = [pool.submit(run_driver, row, slot)
                       for row, slot in zip(batch, slots[:len(batch)], strict=True)]
            done, pending = wait(futures, return_when=FIRST_EXCEPTION)
            for future in futures:
                if future in done and future.exception() is not None:
                    for remaining in pending:
                        remaining.cancel()
                    # Wait for running siblings on exit while propagating the
                    # original failure. No later batch reaches submission.
                    future.result()
            receipts.update(future.result() for future in futures)
    return receipts


def run_native(root, work, *, profile='full', scope=None):
    """Call after the retained Stage1 case, inside the original native suite."""
    if os.environ.get('SANDPROOF_ACCEPTANCE_ROLE') != 'native':
        raise ValueError('native registration must execute on the native host')
    slots = _native_worker_slots(profile)
    validate_registration(root, profile=profile)
    check_create_sources(root)
    scope = native_scope(profile) if scope is None else scope
    if scope not in ('all', native_scope(profile)):
        raise ValueError('native scope differs from the explicit Stage1 profile')
    shared = _shared()
    work = Path(work)/'stage1-registered'
    work.mkdir(parents=True, mode=0o700)
    # A second request for the *same* complete case uses the original cache.
    # Unlike formal consumption, native_case requires an action in native role.
    archive = None
    if profile == 'full':
        retained = shared.native_case('stage1-protocol', root, work/'retained', lambda:
            _invoke(root, HERE/'component.py', ['--native-only', '--output', work/'retained']), scope=scope)
        archive = _original_file(retained, 'source.tar')
    target = Path(os.environ['CARGO_TARGET_DIR'])/'stage1-protocol'
    drivers = (CREATE_NATIVE_DRIVERS if profile == 'create-delivery' else
               CONVERGENCE.NATIVE_DRIVERS if profile == CONVERGENCE.PROFILE else NATIVE_DRIVERS)

    def run_driver(row, slot=None):
        label, driver, needs_archive = row
        output = work/label
        args = ['--output', output]
        if label in ('stage1-sqlite-commit', 'source-live', *CPU_PINNED_UNLOAD_JOBS):
            args.insert(0, 'native')
        accepted_parser = label == 'stage1-accepted-json-parser'
        native_pass_fds = ()
        if accepted_parser or Path(driver).parent.name in CONVERGENCE.LOCKED_NATIVE:
            path = os.environ.get('SANDPROOF_PROOF_HEAVY_LOCK')
            descriptor = os.environ.get('SANDPROOF_PROOF_HEAVY_LOCK_FD')
            if path is None or descriptor is None:
                raise ValueError('component requires the original native coordination lock')
            fd = int(descriptor)
            actual, expected = os.fstat(fd), Path(path).stat()
            if (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino):
                raise ValueError('native inherited lock identifies another file')
            args += ['--lock', path, '--lock-fd', str(fd)]
            native_pass_fds = (fd,)
        if needs_archive:
            args += ['--source-archive', archive, '--target', target]

        success_field = ('success' if needs_archive else 'development_complete'
                         if accepted_parser else 'complete')
        def action(driver=Path(driver), args=args, output=output, pass_fds=native_pass_fds,
                   success_field=success_field, accepted_parser=accepted_parser):
            affinity = slot
            admission = work/(output.name+'-cpu-admission.json') if slot is not None else None
            if accepted_parser or profile == CONVERGENCE.PROFILE or driver.parent.name in CONVERGENCE.CASES:
                allowed = sorted(os.sched_getaffinity(0))
                if len(allowed) < CREATE_CPUS_PER_JOB:
                    raise ValueError('convergence native child requires four admitted CPUs')
                affinity = allowed[:CREATE_CPUS_PER_JOB]
                admission = work/(output.name+'-cpu-admission.json')
            _invoke(root, driver, args, pass_fds=pass_fds,
                    cpu_affinity=affinity, cpu_admission=admission)
            result = _read(output/'result.json')
            if result.get(success_field) is not True:
                raise ValueError('original native driver did not complete: ' + str(driver))
            if slot is not None:
                _check_cpu_admission(admission, expected=slot)
                (output/'cpu-admission.json').hardlink_to(admission)
                admission.unlink()
            if str(driver) in {path for _, path, _ in CREATE_NATIVE_DRIVERS}:
                _check_create_native_result(root, Path(driver).parent.name, output, result)
            if driver == HERE/'sqlite_convergence.py':
                CONVERGENCE.extra(root, 'sqlite-commit').check_native(result, root, output)

        receipt = shared.native_case(label, root, output, action, scope=scope)
        original = _original_file(receipt, 'result.json')
        if 'evidence/cpu-admission.json' in receipt['files']:
            _check_cpu_admission(_original_file(receipt, 'cpu-admission.json'))
        if driver in {path for _, path, _ in CREATE_NATIVE_DRIVERS}:
            name = Path(driver).parent.name
            admitted = ({'native_receipt': receipt} if profile == CONVERGENCE.PROFILE
                        and name == 'create-attachment-flow' else {})
            _check_create_native_result(root, name, original.parent, _read(original), **admitted)
        if label == 'stage1-sqlite-commit':
            CONVERGENCE.extra(root, 'sqlite-commit').check_native(_read(original), root, original.parent)
        return label, receipt

    receipts = _run_native_drivers(drivers, slots, run_driver)
    for name in CRATE_CASES if profile == 'full' else ():
        label = 'stage1-protocol-'+name
        output = work/label
        receipt = shared.native_case(label, root, output,
            lambda name=name, output=output: _crate_native(root, output, name), scope=scope)
        _original_file(receipt, 'result.json')
        receipts[label] = receipt
    check_create_sources(root)
    return receipts


def _check_create_native_result(root, name, folder, result, *, native_receipt=None):
    """Read every original log; an exit code alone is not a mutant witness."""
    plans = _create_native_plan(name, _read(root/HERE/name/'inventory.json'), root)
    shared = _shared()
    # Component reuse follows the existing complete native key. A changed
    # unrelated report needs a new functional receipt, not a relabelled source
    # snapshot or an unnecessary rebuild of unchanged Rust assertions.
    native_inputs = dict(shared.rust_inputs(root), **shared.rules(root), **shared.contract_inputs(root))
    if native_receipt is not None:
        if name != 'create-attachment-flow':
            raise ValueError('only the fixed convergence Flow admits an original Create receipt')
        label = 'stage1-create-attachment-flow'
        current = shared.native_key(label, ['component-case'], root)
        if native_receipt['key'] != current:
            cache = Path(os.environ['SANDPROOF_NATIVE_EVIDENCE'])
            relative = 'admissions/'+label+'.json'
            reference = dict(identity=shared.digest(native_receipt['key']), file=relative,
                             sha256=_sha(cache/relative))
            admitted, _ = shared.convergence_reuse_case(cache, label, current, reference=reference)
            if admitted != native_receipt:
                raise ValueError('Flow original receipt differs from its current admission')
            key = native_receipt['key']
            # Validate the old full snapshot against its own immutable key;
            # current applicability was independently admitted, not relabelled.
            native_inputs = dict(key['rust'], **key['rules'], **key['contracts']['source'])
    source = result.get('inputs', {})
    if (result.get('kind') != name+'-native-development' or result.get('complete') is not True
            or result.get('prepare_only') or tuple(result.get('variants', {})) != tuple(plans)
            or not isinstance(source, dict) or not source
            or any(source.get(n) != digest for n, digest in native_inputs.items()
                   if not n.startswith('@configuration:'))):
        raise ValueError('incomplete or changed Create native source/views: '+name)
    commands = result.get('commands', [])
    labels = (('format-instrumentation', 'format', 'test', 'clippy')
              if name == 'create-attachment-flow' else ('format', 'test', 'clippy'))
    if [(r.get('variant'), r.get('label')) for r in commands] != [
            (variant, label) for variant in plans for label in labels]:
        raise ValueError('missing/extra Create native command: '+name)
    for variant, plan in plans.items():
        checked = result['variants'][variant]
        if checked.get('complete') is not True or not checked.get('inputs'):
            raise ValueError('incomplete Create native view: '+name+':'+variant)
        failures = plan['expected_failures']
        for row in [r for r in commands if r['variant'] == variant]:
            label = row['label']
            log = folder/variant/(label+'.log')
            if log.is_symlink() or not log.is_file() or _sha(log) != row.get('log_sha256'):
                raise ValueError('changed original Create native log: '+str(log))
            code = 101 if ((label == 'test' and failures)
                           or (label == 'clippy' and plan.get('expected_clippy_errors'))) else 0
            if type(row.get('exit_code')) is not int or row['exit_code'] != code:
                raise ValueError('wrong original Create native exit: '+name+':'+variant+':'+label)
            if label != 'test' and row.get('property_rejected'):
                raise ValueError('only original Rust assertions can reject the business property')
            if label == 'test':
                text = log.read_text()
                tally = f"{plan['test_count']-len(failures)} passed; {len(failures)} failed; 0 ignored;"
                block = text.rsplit('\nfailures:\n', 1)[-1].split('\ntest result:', 1)[0]
                observed = [line.strip().rsplit('::', 1)[-1] for line in block.splitlines()
                            if line.startswith('    controller::')]
                if (tally not in text or sorted(observed) != sorted(failures)
                        or bool(row.get('property_rejected')) != bool(failures)):
                    raise ValueError('Create native mutant did not reach the same assertions: '+name+':'+variant)
            if label == 'clippy' and plan.get('expected_clippy_errors'):
                if (row.get('clippy_errors') != plan['expected_clippy_errors']
                        or row.get('expected_mutant_lint_rejection') is not True):
                    raise ValueError('Create mutant lint is not the declared separate diagnostic')


def _append_create_jobs(jobs, output, root, profile, *, names=None):
    definition = create_profile(root)
    for package in definition['packages']:
        name = package['name']
        if names is not None and name not in names:
            continue
        data = _read(root/HERE/name/'inventory.json')
        recipes = data['views'] if name == 'adopted-create' else data['variants']
        views = {}
        for case, recipe in recipes.items():
            audits = recipe.get('expected_audits', recipe.get('audits'))
            files = recipe.get('expected_files', recipe.get('files'))
            if (not isinstance(audits, list) or not audits or len(audits) != len(set(audits))
                    or any(not isinstance(a, str) for a in audits)):
                raise ValueError('missing/duplicate fixed Create view audits: '+name+':'+case)
            views[case] = dict(audits=audits, files=files,
                               seeds=recipe.get('seed_files', []),
                               property_rejected=name != 'adopted-create' and case != CREATE_CASES[name][0])
        args = [] if name in ('adopted-create', 'create-attachment-flow') else ['--variant', 'all']
        jobs.append(dict(name=name, driver=str(HERE/name/'formal.py'), args=args,
            output=str(output/name), native=[package['native_label']], cases=list(CREATE_CASES[name]),
            actual_files=True, create_package=name, profile=profile,
            expected_kind=CREATE_KINDS[name], inventory_sha256=package['inventory_sha256'], views=views))
    return jobs


def formal_plan(output, *, root=ROOT, profile='full'):
    """Concrete CLI entries; native evidence paths are supplied by admission."""
    output = Path(output)
    jobs = []
    check_profile(profile)

    def add(name, driver, args=(), *, native=(), cases=(), actual=True):
        jobs.append(dict(name=name, driver=str(driver), args=list(map(str, args)),
                         output=str(output/name), native=list(native), cases=list(cases),
                         actual_files=actual))

    if profile == 'create-delivery':
        return _append_create_jobs(jobs, output, root, profile)
    if profile == CONVERGENCE.PROFILE:
        CONVERGENCE.append_jobs(jobs, output, root, profile=profile)
        _append_create_jobs(jobs, output, root, profile,
                            names=('create-attachment-flow',))
        return CONVERGENCE.append_extra_jobs(jobs, output, root, profile=profile)
    for prop, wrong in [('replay', 'key-only-replay'), ('validation', 'same-incarnation'),
                        ('envelope', 'session-only-envelope')]:
        add('replay-'+prop, HERE/'replay_formal.py', ['--property', prop], cases=('correct', wrong))
    manifest = _read(root/HERE/'manifest-validation/inventory.json')
    add('manifest-validation', HERE/'manifest_validation_formal.py', ['--case', 'all'],
        native=('stage1-protocol-manifest',), cases=tuple(manifest['cases']))
    for name in TYPE_CASES:
        data = _read(root/HERE/name/'inventory.json')
        cases = ('correct', *data['mutations']) if name != 'create-observation' else ('correct',)
        args = ['--packages', str(root/'.lake/packages')]
        if name != 'create-observation':
            args += ['--case', 'all']
        add(name, HERE/name/'formal.py', args, native=('stage1-protocol-'+name,), cases=cases)
    for name, driver, cases in [
        ('create-conversion', 'conversion_candidate.py', ('correct',)),
        ('create-guard', 'guard_candidate.py', ('correct', 'create-response-key-only',
            'create-current-retention-omitted', 'create-refused-after-success', 'create-renewal-negative-wrap')),
    ]:
        args = ['--packages', str(root/'.lake/packages')]
        if name == 'create-guard':
            args += ['--case', 'all']
        add(name, HERE/'create-observation'/driver, args,
            native=('stage1-protocol-create-observation',), cases=cases)
    add('json-wire', HERE/'json-wire/formal.py', ['--case', 'all'],
        native=('stage1-protocol-json-wire',), cases=('correct', 'skip-envelope-guard'))
    for name in ('schema-leaves', 'envelope-schema', 'envelope-bytes', 'envelope-budget'):
        add(name, HERE/name/'formal.py', native=('stage1-protocol-'+name,), cases=('correct',))
    for variant in ('correct', 'swallow-error'):
        add('envelope-writer-'+variant, HERE/'envelope-writer/formal.py', ['--variant', variant],
            native=('stage1-protocol-envelope-writer',), cases=(variant,))
    for name in ('serde-binding', 'parser-binding', 'decode-assembly'):
        driver = 'formal.py' if name == 'parser-binding' else 'admit.py'
        add(name, HERE/name/driver, native=('stage1-protocol-'+name,), cases=('correct',),
            actual=name == 'parser-binding')
        add(name+'-negative', HERE/name/'negative.py', native=('stage1-protocol-'+name,),
            cases=('actual-source-rejection',), actual=False)
    for name, variants in INBOX_CASES.items():
        # Total invokes this same append checker with additional bound proofs.
        if name == 'inbox-append':
            continue
        labels = ('stage1-inbox-record', 'stage1-inbox-append') if name == 'inbox-record-total' else ('stage1-'+name,)
        for variant in variants:
            add(name+'-'+variant, HERE/name/'formal.py', ['--require-native', '--variant', variant],
                native=labels, cases=(variant,))
    add('source-live', Path('tools/check_source_live_components.py'),
        ['formal', '--scope', 'stage1-protocol'], native=('source-live',),
        cases=('correct', 'skip-version', 'allow-expired', 'ignore-startup'))
    add('v3-transaction-source', HERE/'v3-transaction-source.py',
        ['--scope', 'stage1-protocol'],
        native=('stage1-create-transaction-link', 'stage1-original-source-rows'),
        cases=('transaction', 'source-rows'))
    add(UNLOAD.LABEL, UNLOAD.DRIVER, ['formal'], native=(UNLOAD.LABEL,), cases=UNLOAD.PACKAGES)
    add(UNLOAD.PARENT_LABEL, UNLOAD.PARENT_DRIVER, ['formal'],
        native=(UNLOAD.PARENT_LABEL,), cases=UNLOAD.PARENT_CASES)
    CONVERGENCE.append_jobs(jobs, output, root, profile=profile)
    _append_create_jobs(jobs, output, root, profile)
    CONVERGENCE.append_extra_jobs(jobs, output, root, profile=profile)
    add('coordinator-revocation', HERE/'coordinator-revocation/check.py',
        ['--tools', root/'.tools', '--packages', root/'.lake/packages'],
        native=('stage1-inbox-lookup', 'stage1-inbox-state', 'stage1-create-transaction-link'), cases=('correct',))
    return jobs


def _actuals(result):
    if result.get('kind') == 'coordinator-revocation':
        return [result['physical'], result['codec_read']['actual']]
    if result.get('kind') == 'source-live-four-view-proof-component':
        return [row['actual'] for row in result['views'].values()]
    if result.get('kind') == 'fixed-original-proof-readback':
        return result['actuals']
    convergence = CONVERGENCE.actuals(result)
    if convergence is not None:
        return convergence
    if result.get('kind') in CREATE_KINDS.values():
        return [row.get('actual', {}) for row in result.get('views', result.get('variants', {})).values()]
    if 'cases' in result:
        return list(result['cases'].values())
    return [result.get('actual', {})]


def _check_fixed_create_flow(result, originals, job):
    """Admit three real original views without inventing a completed parent."""
    cases = ('actual', 'skip-save', 'eager-world')
    views = result.get('views', [])
    certificates = (
        'SandboxModel.Stage1Protocol.CreateAttachmentFlow.full_flow_contract',
        'SandboxModel.Stage1Protocol.CreateAttachmentFlow.SkipSaveCounter.not_full_contract',
        'SandboxModel.Stage1Protocol.CreateAttachmentFlow.EagerWorldCounter.not_full_contract',
    )
    if (job['name'] != 'create-attachment-flow' or tuple(job['cases']) != cases
            or len(originals) != len(cases) or [v.get('case') for v in views] != list(cases)
            or result.get('actuals') != [v.get('actual') for v in views]):
        raise ValueError('independent Create flow originals are missing or out of order')
    for case, certificate, original, view in zip(cases, certificates, originals, views):
        recipe = job['views'][case]
        actual = original.get('actual') or {
            k: original.get(k) for k in ('files', 'audits', 'service_log_sha256')}
        # Some original diagnostic objects have no aggregate Boolean. Their
        # exact original full-contract/refutation certificate is still required.
        if (original.get('complete') is not True or actual != view.get('actual')
                or ('property_rejected' in original and
                    original['property_rejected'] is not recipe['property_rejected'])
                or not actual.get('files') or not actual.get('service_log_sha256')
                or sorted(actual.get('audits', [])) != sorted(recipe['audits'])
                or certificate not in actual.get('audits', [])
                or (recipe['files'] is not None and set(actual['files']) != set(recipe['files']))
                or not set(recipe['seeds']) <= actual['files'].keys()):
            raise ValueError('incomplete independent Create flow view: '+case)


def _check_fixed_protocol_record(original, job):
    """Keep the historical caller producer's exact positive/refutation format."""
    variant, = job['cases']
    recipe = job['views'][variant]
    actual = original.get('actual') or {
        k: original.get(k) for k in ('files', 'audits', 'service_log_sha256')}
    rejection = variant != 'correct'
    if (original.get('complete') is not True
            or set(actual.get('files') or {}) != set(recipe['files'])
            or sorted(actual.get('audits') or []) != sorted(recipe['audits'])
            or not actual.get('service_log_sha256')
            or ('property_rejected' in original and
                original['property_rejected'] is not rejection)):
        raise ValueError('incomplete original caller physical evidence: '+variant)
    if not rejection:
        if original.get('kind') != 'actual-host24-caller-complete-physical-file-development-check':
            raise ValueError('different original correct caller producer')
    elif any(original.get(flag) is not True for flag in (
            'formal_counterexample_complete', 'same_full_flow_contract', 'same_full_load_contract')):
        raise ValueError('missing original caller same-property refutation: '+variant)


def _decoder_receipt(root=ROOT):
    path = root/HERE/'coordinator-revocation/codec_receipt.py'
    spec = importlib.util.spec_from_file_location('stage1_codec_receipt', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _coordinator_entry(result):
    inbox = 'sandproof_controller_service::controller::lifecycle_inbox'
    recording = inbox+'::recording'
    parent = result.get('candidate_parent', {})
    view = result.get('public_journal', {})
    entry = parent.get('journal_entry', {})
    symbols = {'public': inbox+'::{impl}::record_lifecycle_intent',
               'record': recording+'::record_transaction_using', 'provider': recording+'::proof_record_actual_parent',
               'codec': recording+'::StandardRecordCodec',
               'encodings': [inbox+'::'+name for name in ('native_retirement::StandardRetirementEncoding',
                            'model::StandardTerminalEncoding', 'renewal_confirmation::StandardRenewalEncoding',
                            'unload_resolution::StandardUnloadEncoding')] + ['sandproof_controller_service::capture::StandardGraphicBytes']}
    paths = {'recording_sha256': 'controller-service/src/controller/lifecycle_inbox/recording.rs',
             'journal_sha256': 'controller-service/src/controller/lifecycle_inbox.rs',
             'root_sha256': 'verification/experiments/create-transaction-link/current/caller-root.rs.in'}
    generated = 'SandproofActualRecordRust.controller.lifecycle_inbox.'
    wrapper = recording+'::proof_public_journal'
    translated = {symbols['public']: generated+'ControllerJournal.record_lifecycle_intent',
                  **{name: generated+'recording.'+name.rsplit('::', 1)[1]
                     for name in (symbols['record'], symbols['provider'], wrapper)}}
    original = result.get('original_parent', {}).get('journal_entry', {})
    if (entry != symbols | {key: _sha(source_path(ROOT, path)) for key, path in paths.items()}
            or any(original.get(key) != value for key, value in symbols.items())
            or view.get('journal_entry') != entry or view.get('kernel_checked') is not False
            or view.get('translated') != translated
            or parent.get('rejected_entry_metadata') != ['begin-input', 'residual-exit', 'record-fields',
                                                        'encoding-argument', 'provider-argument']):
        raise ValueError('missing or detached public journal entry evidence')


def _coordinator_generated(folder, view, evidence):
    generated = folder/'public-journal/generated'
    expected = {'translation.json', *('SandproofActualRecord/'+name+'.lean' for name in
                ('Funs', 'Types', 'FunsExternal_Template', 'TypesExternal_Template'))}
    files = view.get('generated', {})
    if set(files) != expected or any(not re.fullmatch('[a-f0-9]{64}', files[n])
                                     or evidence.get(str(generated/n)) != files[n] for n in expected):
        raise ValueError('missing or changed public journal translation')
    mapping = _read(generated/'translation.json')
    names = {row['lean_name'] for row in mapping['functions'] if row['is_opaque'] is False
             and row['lean_file'] == 'SandproofActualRecord/Funs.lean'}
    selected = list(view['translated'].values())
    if len(set(selected)) != 4 or not set(selected) <= names or view.get('external') != {
            k: sorted(row['lean_name'] for row in mapping[k] if row['lean_file'].endswith('External_Template.lean'))
            for k in ('functions', 'types')}:
        raise ValueError('public journal translated symbols or external bindings differ')


def _check_actual(result, job):
    if result.get('complete') is not True:
        raise ValueError('original formal driver incomplete: ' + job['name'])
    if job['name'] == 'coordinator-revocation':
        if (result.get('kind') != job['name']
                or result.get('candidate') != subprocess.check_output(
                    ['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()):
            raise ValueError('coordinator result belongs to another candidate')
        hook = result.get('joint', {}).get('journal_hook')
        if (not isinstance(hook, dict) or hook.get('trait') != 'sandproof_controller_service::CrashInjector'
                or hook.get('receiver') != 'sandproof_controller_service::NeverCrash' or hook.get('method') != 'hit'
                or hook.get('source') != 'controller-service/src/lib.rs'
                or hook.get('source_sha256') != _sha(source_path(ROOT, hook['source']))
                or result.get('candidate_parent', {}).get('journal_hook') != hook
                or any(result.get('original_parent', {}).get('journal_hook', {}).get(key) != hook.get(key)
                       for key in ('trait', 'receiver', 'method', 'source'))
                or result['candidate_parent'].get('rejected_hook_metadata') != ['hook-argument', 'hook-dictionary']
                or result['joint'].get('rejected_hook_metadata') != ['hook-translation']
                or 'SandboxModel.Stage1Protocol.CoordinatorRevocation.never_crash_hit'
                   not in result.get('physical', {}).get('audits', [])):
            raise ValueError('incomplete coordinator journal hook evidence')
        replay_audits = {'SandboxModel.Stage1Protocol.' + name for name in (
            'InboxLookup.find_contract', 'InboxPosition.inbox_found_reads',
            'CoordinatorRevocation.replay_decision', 'CoordinatorRevocation.historical_replay',
            'CoordinatorRevocation.lookup_conflict', 'CoordinatorRevocation.mapped_unload_replays')}
        if not replay_audits <= set(result['physical']['audits']):
            raise ValueError('missing joint coordinator replay audits')
        _coordinator_entry(result)
        _decoder_receipt().check_page(ROOT, result.get('codec_read', {}))
    if job['name'] == 'v3-transaction-source':
        transaction = result.get('cases', {}).get('transaction', {})
        for stem, names in (
            ('JournalReplayState', ('retained_state', 'refused_before_commit', 'same_key_capture_replies')),
            ('JournalLoadExit', ('load_exit', 'standard_record_reply', 'first_header_error',
                                 'header_layout', 'unexpected_internal_table')),
            ('JournalHeaderReads', ('returned_borrowed_holder', 'bool_read', 'version_read',
                                    'first_prepare_refusal', 'read_layout')),
        ):
            page = f'verification/aeneas/actual-record/SandproofActualRecord/{stem}.lean'
            template = ROOT/HERE/'coordinator-revocation'/(stem+'.lean.in')
            required = {f'SandproofActualRecordRust.{stem}.{name}' for name in names}
            if (transaction.get('files', {}).get(page) != _sha(template)
                    or not required <= set(transaction.get('audits', []))):
                raise ValueError('missing transaction page or audits: '+stem)
    if job['name'] == UNLOAD.PARENT_LABEL:
        if any(not re.fullmatch(r'[0-9a-f]{64}', result.get(key, ''))
               for key in ('source_sha256', 'native_result_sha256')):
            raise ValueError('missing original parent transaction input or formal case')
        UNLOAD.check_parent_audits(ROOT, result, None)
        return
    if job['name'] == UNLOAD.LABEL:
        if (result.get('kind') != UNLOAD.KIND or result.get('frozen_inputs') != UNLOAD.frozen_inputs(ROOT)
                or any(not re.fullmatch(r'[0-9a-f]{64}', result.get(key, ''))
                       for key in ('native_result_sha256', 'source_sha256'))):
            raise ValueError('missing current unload source or native receipt')
        if set(result.get('cases', {})) != set(UNLOAD.PACKAGES):
            raise ValueError('missing or extra original unload package')
        templates = audit_templates(ROOT)
        for package, actual in result.get('cases', {}).items():
            expected = UNLOAD.package_audits(templates, package)
            files = {str(Path(name).relative_to(HERE/package/'proof-inputs').with_suffix('')) for name in expected}
            audits = sorted(audit for entries in expected.values() for audit in entries)
            if set(actual.get('files', {})) != files or sorted(actual.get('audits', ())) != audits:
                raise ValueError('missing or extra original unload view: ' + package)
    if result.get('kind') == 'fixed-original-proof-readback':
        reader = _original_reader()
        reader.check(result, ROOT, job)
        originals = reader.originals(result)
        if job.get('create_package') == 'create-attachment-flow' and len(originals) > 1:
            _check_fixed_create_flow(result, originals, job)
        elif job.get('convergence_package') == 'protocol-record' and len(originals) == 1:
            _check_fixed_protocol_record(originals[0], job)
        elif len(originals) == 1:
            _check_actual(originals[0], job)
        else:
            raise ValueError('unexpected independent original proof objects')
        return
    if 'convergence_package' in job:
        CONVERGENCE.check_actual(result, job, ROOT)
        return
    if 'convergence_extra' in job or result.get('kind') == 'fixed-original-proof-readback':
        CONVERGENCE.extra(ROOT, job['convergence_extra']).check(result, ROOT)
        return
    if 'create_package' in job:
        if (result.get('kind') != job['expected_kind'] or result.get('prepare_only')
                or result.get('selected_variant') is not None):
            raise ValueError('wrong or preparation-only Create result: '+job['name'])
        rows = result.get('views' if job['name'] == 'adopted-create' else 'variants', {})
        if tuple(rows) != tuple(job['cases']):
            raise ValueError('missing/extra fixed Create formal view: '+job['name'])
        all_flag = ('all_three_variants_complete' if job['name'] in (
            'create-attachment-flow', 'create-fixed-identity', 'create-lifetime-sql')
            else 'all_variants_complete' if job['name'] == 'create-standard-adapter' else None)
        if all_flag is not None and result.get(all_flag) is not True:
            raise ValueError('Create batch does not certify every fixed view: '+job['name'])
        for case, recipe in job['views'].items():
            row = rows[case]
            actual = row.get('actual', {})
            if (row.get('complete') is not True
                    or row.get('property_rejected') is not recipe['property_rejected']
                    or not actual.get('files') or not actual.get('service_log_sha256')
                    or actual.get('files') != row.get('files')
                    or sorted(actual.get('audits', [])) != sorted(recipe['audits'])
                    or sorted(row.get('audits', [])) != sorted(recipe['audits'])
                    or (recipe['files'] is not None and set(actual['files']) != set(recipe['files']))
                    or not set(recipe['seeds']) <= actual['files'].keys()):
                raise ValueError('incomplete Create source/file/audit/rejection view: '+job['name']+':'+case)
        return
    if job['name'] == 'source-live':
        if (tuple(result.get('views', {})) != tuple(job['cases'])
                or result.get('actual_generated_bodies_matched') is not True
                or result.get('all_actual_files_and_imports_checked') is not True
                or result.get('actual_same_contract_counterexamples') != 3):
            raise ValueError('incomplete source-live actual four-view contract')
    if 'cases' in result:
        if set(result['cases']) != set(job['cases']):
            raise ValueError('missing/extra original formal case: ' + job['name'])
        if any(row.get('complete') is not True for row in result['cases'].values()):
            raise ValueError('incomplete original formal case: ' + job['name'])
    if '--variant' in job['args'] and result.get('variant') != job['cases'][0]:
        raise ValueError('wrong actual variant result: ' + job['name'])
    if job['actual_files']:
        for actual in _actuals(result):
            if not actual.get('files') or not actual.get('audits') or not actual.get('service_log_sha256'):
                raise ValueError('missing original physical-file/service/audit evidence: ' + job['name'])
    if job['name'] in ('serde-binding-negative', 'parser-binding-negative', 'decode-assembly-negative'):
        if result.get('source_admission_rejected') is not True:
            raise ValueError('missing actual source-admission rejection: ' + job['name'])


def _append_coverage(result, variant, *, root=ROOT):
    """Admit only the direct total -> same-variant append inclusion."""
    actual = result['actual']
    required = ['InboxRecord'+n for n in ('Cloning', 'Selection', 'Predicates', 'Replay',
                'FreshModel', 'FreshSupport', 'NewSessionModel', 'Values')]
    required += ['InboxAppend'+n for n in ('Frame', 'Shape', 'Arithmetic', 'Model',
                 'CallerModel', 'Values', 'Selections', 'WitnessSupport')]
    required += {'correct': ['InboxAppendPredicates', 'InboxAppendDestroy', 'InboxAppendNonterminal',
                            'InboxAppend', 'InboxAppendWitnesses'],
                 'skip-sdk-gate': ['InboxAppendWrongSdk'],
                 'skip-prior-capture': ['InboxAppendWrongCapture']}[variant]
    prefix = 'SandboxModel/Lifecycle/Protocol/'
    if not {prefix+n+'.lean' for n in required} <= set(actual['files']):
        raise ValueError('total did not check every original append seed')
    for stem in required:
        part = 'inbox-record' if stem.startswith('InboxRecord') else 'inbox-append'
        template = root/HERE/part/(stem+'.lean.in')
        if actual['files'][prefix+stem+'.lean'] != _sha(template):
            raise ValueError('total changed an original append seed: ' + stem)
        audits = re.findall(r'^#audit_controller_proof (\S+)$', template.read_text(), re.M)
        if not set(audits) <= set(actual['audits']):
            raise ValueError('total omitted an original append seed audit: ' + stem)
    generated = 'verification/aeneas/stage1-protocol/request/SandproofStage1Request/'
    if not {generated+n+'.lean' for n in ('Types', 'Funs', 'TypesExternal', 'FunsExternal')} <= set(actual['files']):
        raise ValueError('total omitted original append generated files')
    if result.get('extension_admission', {}).get('exit_code') != 0 or not result.get('fresh_native_admission'):
        raise ValueError('total missing its original extension/fresh-native admission')
    if set(result.get('total_record', {}).get('native_cases', ())) != {'stage1-inbox-record', 'stage1-inbox-append'}:
        raise ValueError('total missing original native prerequisite cases')
    return dict(module='inbox-append', variant=variant, covered_by='inbox-record-total-'+variant)


def audit_templates(root=ROOT):
    """All annotated templates, including negatives; none silently excluded."""
    names = subprocess.check_output(['git', 'ls-files', '-z', '--', str(HERE)], cwd=root).decode().split('\0')
    result = {}
    for name in sorted(filter(None, names)):
        if not name.endswith('.lean.in'):
            continue
        path = root/name
        if path.is_symlink() or not path.is_file():
            raise ValueError('missing original audit template: ' + name)
        audits = re.findall(r'^#audit_controller_proof (\S+)$', path.read_text(), re.M)
        if audits:
            result[name] = audits
    if len(result) != AUDIT_TEMPLATE_COUNT or sum(map(len, result.values())) != AUDIT_DECLARATION_COUNT:
        raise ValueError('missing/extra finite audit template or declaration')
    return result


def audit_template_paths(root=ROOT):
    return tuple(audit_templates(root))


def _object_sha(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def _retained_result(record):
    saved = record.get('retained_result', {})
    path = Path(saved.get('path', '/missing-retained-result'))
    result = _read(path)
    if _sha(path) != saved.get('sha256'):
        raise ValueError('original retained component result changed')
    cases = result.get('cases', {})
    expected = {'correct', 'same-incarnation', 'key-only-replay', 'skip-capture-binding', 'session-only-envelope'}
    if (result.get('complete') is not True or result.get('all_cases_complete') is not True
            or set(cases) != expected or any(case.get('complete') is not True for case in cases.values())
            or set(cases['correct'].get('views', {})) != {'carriers', 'request', 'manifest'}):
        raise ValueError('original retained component requires all original cases and correct views')
    return path, result


def retained_audits(record):
    """Include original positive and negative views, bound to their service logs."""
    path, retained = _retained_result(record)
    observed = set()
    for case, row in retained['cases'].items():
        views = row.get('views' if case == 'correct' else 'proofs', {})
        if not views:
            raise ValueError('missing original retained audit views: ' + case)
        for view, actual in views.items():
            if (not re.fullmatch('[A-Za-z][A-Za-z0-9_-]*', view)
                    or not actual.get('files') or not actual.get('audits')):
                raise ValueError('missing original retained physical audit evidence')
            log = path.parent/case/view/'physical-files/service.log'
            if (log.is_symlink() or not log.is_file()
                    or _sha(log) != actual.get('service_log_sha256')):
                raise ValueError('original retained audit service log changed or missing')
            messages = set(re.findall(r'Checked ([\w.]+): \d+ standard logical dependencies', log.read_text()))
            if not set(actual['audits']) <= messages:
                raise ValueError('original retained audit absent from service log')
            observed.update(actual['audits'])
    return observed


def compute_retained_coverage(root, record):
    """Attribute the original 62 sources to this run's exact correct views."""
    inventory = _read(root/HERE/'retained-protocol.json')
    names = inventory.get('modules', [])
    if (inventory.get('schema') != 1 or not isinstance(names, list) or len(names) != 62 or len(set(names)) != 62
            or any(not isinstance(name, str) or not re.fullmatch('[A-Za-z][A-Za-z0-9_]*', name) for name in names)):
        raise ValueError('retained Protocol inventory must contain exactly the original 62 modules')
    # Same directory-set admission as source_inventory.retained, also on reuse.
    paths = list((root/'SandboxModel/Lifecycle/Protocol').glob('*.lean'))
    if (any(path.is_symlink() or not path.is_file() for path in paths)
            or {path.stem for path in paths} != set(names)):
        raise ValueError('unregistered or missing retained protocol proof file')
    sources = {}
    for name in names:
        relative = 'SandboxModel/Lifecycle/Protocol/'+name+'.lean'
        path = root/relative
        if path.is_symlink() or not path.is_file():
            raise ValueError('missing current retained Protocol source: ' + relative)
        sources[relative] = _sha(path)
    jobs = {job['name']: job for job in formal_plan(Path('/unused'), root=root)}
    rows = record.get('results', [])
    if len(rows) != len(jobs) or {row['name'] for row in rows} != set(jobs):
        raise ValueError('missing/duplicate original registered result')
    coverage = {}

    def include(actual, folder, job, result_path, result_sha256, view):
        if not actual.get('files') or not actual.get('audits') or not actual.get('service_log_sha256'):
            raise ValueError('missing original correct-view physical evidence')
        log = folder/'physical-files/service.log'
        if log.is_symlink() or not log.is_file() or _sha(log) != actual['service_log_sha256']:
            raise ValueError('original retained physical service log changed or missing')
        for relative, wanted in sources.items():
            if relative in coverage or actual['files'].get(relative) != wanted:
                continue
            coverage[relative] = dict(source_sha256=wanted, job=job, case='correct', view=view,
                result_path=str(result_path), result_sha256=result_sha256,
                actual_files_sha256=_object_sha(actual['files']), audits_sha256=_object_sha(actual['audits']),
                service_log_path=str(log), service_log_sha256=actual['service_log_sha256'])

    retained_path, retained = _retained_result(record)
    for profile, actual in retained['cases']['correct']['views'].items():
        include(actual, retained_path.parent/'correct'/profile, 'retained-stage1-protocol',
                retained_path, record['retained_result']['sha256'], profile)
    for row in rows:
        job = jobs[row['name']]
        result_path = Path(row['result_path'])
        if result_path.name != 'result.json' or result_path.parent.name != job['name']:
            raise ValueError('original result belongs to a different registered view')
        result = _read(result_path)
        if _sha(result_path) != row['result_sha256']:
            raise ValueError('original retained producer result changed')
        _check_actual(result, job)
        if not job['actual_files']:
            continue
        if 'cases' in result:
            if 'correct' not in result['cases']:
                continue
            actual = result['cases']['correct']
            folder = result_path.parent/'correct'
        elif job['cases'] == ['correct']:
            actual = result['physical'] if job['name'] == 'coordinator-revocation' else result['actual']
            folder = result_path.parent
        else:
            continue
        # These producers pass the original client a nested actual-files output.
        # Honor their exact layout without scanning for a replacement log.
        if job.get('convergence_package') in ('restore-work', 'restore-lifetime', 'native-readiness'):
            folder /= 'actual-files'
        include(actual, folder, job['name'], result_path, row['result_sha256'], job['name'])
    if set(coverage) != set(sources):
        raise ValueError('retained Protocol lacks exact correct-view coverage: ' + repr(sorted(set(sources)-set(coverage))))
    return coverage


def validate_retained_coverage(root, record):
    """The caller must first admit the whole original stage1 module receipt."""
    if record.get('kind') != 'registered-stage1-formal-drivers' or record.get('complete') is not True:
        raise ValueError('retained coverage requires a complete registered run')
    if record.get('retained_inventory_sha256') != _sha(root/HERE/'retained-protocol.json'):
        raise ValueError('original retained Protocol inventory changed')
    coverage = compute_retained_coverage(root, record)
    if record.get('retained_source_files') != coverage:
        raise ValueError('recorded retained source coverage differs from original results')
    return coverage


def _execution_helper(root):
    spec = importlib.util.spec_from_file_location('stage1_execution_helpers', root/'tools/proof_batch.py')
    helper = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper)
    if helper.ROOT.resolve() != root.resolve():
        raise ValueError('execution helper belongs to another source root')
    # A private module instance in the parent, never shared driver globals.
    helper.MODULES = ('stage1-protocol',)
    return helper


def profile_is_convergence_job(job):
    return job.get('profile') == CONVERGENCE.PROFILE


def requires_formal_cpu_slot(job):
    return (job['name'] in ('source-live', 'v3-transaction-source', 'coordinator-revocation', *CPU_PINNED_UNLOAD_JOBS)
            or any(key in job for key in ('create_package', 'convergence_package', 'convergence_extra')))


def _formal_cpu_width(job):
    if not requires_formal_cpu_slot(job) and job['driver'] in FORMAL_SINGLE_CPU_DRIVERS:
        return 1
    return CREATE_CPUS_PER_JOB


def _formal_cpu_budget():
    allowed = sorted(os.sched_getaffinity(0))
    if len(allowed) != FORMAL_CPU_BUDGET:
        raise ValueError(f'full --jobs {FORMAL_CPU_BUDGET} requires exactly {FORMAL_CPU_BUDGET} admitted CPUs')
    return allowed


def _take_formal_slot(pending, free_slots, *, budgeted):
    """Return the first fitting job index and its disjoint CPU allocation."""
    for index, job in enumerate(pending):
        width = _formal_cpu_width(job) if budgeted else 1
        if width <= len(free_slots):
            return index, tuple(free_slots[:width])
    return None


def _job_description(job):
    names = ('name', 'driver', 'args', 'native', 'cases', 'actual_files',
             'create_package', 'convergence_package', 'convergence_extra', 'profile', 'expected_kind', 'inventory_sha256', 'views')
    return {name: job[name] for name in names if name in job}


def inherited_lock():
    """Keep the operator's already-open lock across exec; never reopen/unlock it."""
    value = os.environ.get('SANDPROOF_LOCK_FD', '')
    path = Path(os.environ.get('SANDPROOF_LOCK_FILE', ''))
    if not re.fullmatch(r'[0-9]+', value) or not path.is_absolute() or path.is_symlink():
        raise ValueError('Create requires the original SANDPROOF_LOCK_FILE and inherited SANDPROOF_LOCK_FD')
    fd = int(value)
    actual, expected = os.fstat(fd), path.stat()
    if (not stat.S_ISREG(actual.st_mode) or not stat.S_ISREG(expected.st_mode)
            or (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino)):
        raise ValueError('inherited coordination descriptor identifies a different lock')
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    return fd, dict(path=str(path), device=actual.st_dev, inode=actual.st_ino)


def _source_modes(root):
    """Bind tracked Git modes and the actual regular file's executable bit."""
    modes = {}
    for entry in subprocess.check_output(['git', 'ls-files', '--stage', '-z'], cwd=root).decode().split('\0'):
        if not entry:
            continue
        metadata, name = entry.split('\t', 1)
        mode, _, stage = metadata.split()
        path = root/name
        if (stage != '0' or mode not in ('100644', '100755') or path.is_symlink()
                or not path.is_file() or bool(path.stat().st_mode & 0o100) != (mode == '100755')):
            raise ValueError('checkpoint source requires regular committed files: ' + name)
        modes[name] = mode
    return modes


def _execution_context(root, shared, helper, receipts, *, profile='full'):
    """Keep full admission inputs, including the report and Git file modes."""
    tree = subprocess.check_output(['git', 'rev-parse', 'HEAD^{tree}'], cwd=root, text=True).strip()
    if subprocess.check_output(['git', 'status', '--porcelain', '--untracked-files=normal'], cwd=root):
        raise ValueError('checkpoint execution requires a clean committed source')
    repository = shared.repository_inputs(root)
    modes = _source_modes(root)
    if set(modes) != set(repository) or receipts['functional']['key'].get('repository') != repository:
        raise ValueError('current complete functional admission must match every tracked input')
    inherited_lock()
    context = dict(schema=2, reuse_scope='same-tree-or-reviewed-state-report', source_tree=tree,
        profile=check_profile(profile), create_definition=create_profile(root),
        repository=dict(files=repository, modes=modes),
        rust=shared.rust_inputs(root), rules=shared.rules(root),
        contracts=shared.contract_inputs(root), source_archives=shared.source_archive_inputs(),
        runtime=helper.runtime(), driver_python=dict(version=sys.version,
            executable_sha256=_sha(Path(sys.executable).resolve())),
        native=dict(seal_sha256=_sha(Path(os.environ['SANDPROOF_NATIVE_EVIDENCE'])/'complete.json'),
            receipts={name: dict(key=receipt['key'], sha256=_sha(
                _evidence(receipt).parent/'receipt.json')) for name, receipt in receipts.items()}))
    if profile == CONVERGENCE.PROFILE:
        context['convergence_definition'] = CONVERGENCE.definition(root)
    return context


def _context_reuse_basis(previous, current, job, result):
    if previous == current:
        return dict(kind='same-source-tree')
    # Reviewed only for this producer's correct/always-current variants:
    # inbox-state/formal.py admits the transparent Inbox::state root and exactly
    # five value-only external functions (Bool/Option/String equality, clone,
    # Vec.is_empty). Its report bytes enter snapshot/hash/copy guards, not that
    # Rust body or the generated/Lean import closure. ProofAuditCommand inspects
    # theorem axioms; proof_services/lean_session read actual Lean files.
    # Do not extend this to other drivers, report names, or arbitrary docs.
    variants = {'inbox-state-correct':'correct', 'inbox-state-always-current':'always-current'}
    variant = variants.get(job['name'])
    if (variant is None or job['driver'] != str(HERE/'inbox-state/formal.py')
            or job['args'] != ['--require-native', '--variant', variant]
            or job['native'] != ['stage1-inbox-state'] or job['cases'] != [variant]
            or job['actual_files'] is not True
            or result.get('kind') != 'inbox-state-formal-development'
            or result.get('variant') != variant):
        raise ValueError('changed inputs: producer has no reviewed report-independent closure')
    report = 'docs/proof-coverage.md'
    normalized = []
    inventories = []
    for original in (previous, current):
        if original.get('schema') != 2:
            raise ValueError('report continuation requires original schema-2 source/mode evidence')
        context = copy.deepcopy(original)
        inventory = context.pop('repository')
        if not isinstance(inventory, dict):
            raise ValueError('missing original full source inventory')
        files, modes = inventory['files'], inventory['modes']
        if (not isinstance(files, dict) or not isinstance(modes, dict)
                or set(files) != set(modes) or modes.get(report) != '100644'):
            raise ValueError('report continuation requires the same regular tracked report')
        # Functional checks include report/link checks, so their CURRENT native
        # receipt is still mandatory. Only that receipt may be replaced; all
        # non-functional prerequisites, rules, tools and contracts remain exact.
        native = context['native']
        if not isinstance(native, dict) or not isinstance(native.get('receipts'), dict):
            raise ValueError('missing original native receipt identity')
        functional = native['receipts']['functional']
        if not isinstance(functional, dict) or not isinstance(functional.get('key'), dict):
            raise ValueError('missing original complete functional admission')
        key = functional['key']
        if (key.get('label') != 'functional' or key.get('command') != ['component-case']
                or key.get('repository') != files):
            raise ValueError('functional receipt does not admit its complete source inventory')
        key.pop('repository')
        functional.pop('sha256')
        native.pop('seal_sha256')
        context.pop('source_tree')
        inventories.append(inventory)
        normalized.append(context)
    old, new = inventories
    if (set(old['files']) != set(new['files']) or old['modes'] != new['modes']
            or {name for name in old['files'] if old['files'][name] != new['files'][name]} != {report}
            or normalized[0] != normalized[1]):
        raise ValueError('source/rules/native/tool change exceeds the reviewed report-only scope')
    if result.get('inputs') != old['files']:
        raise ValueError('original state proof does not bind the full saved source inventory')
    return dict(kind='reviewed-state-coverage-report-only', report=report,
        original_tree=previous['source_tree'], current_tree=current['source_tree'],
        original_report_sha256=old['files'][report], current_report_sha256=new['files'][report],
        original_functional_sha256=previous['native']['receipts']['functional']['sha256'],
        current_functional_sha256=current['native']['receipts']['functional']['sha256'],
        report_checks_reused=False)


def _actual_views(value):
    if isinstance(value, dict):
        if {'files', 'audits', 'service_log_sha256'} <= value.keys():
            yield value
        else:
            for child in value.values():
                yield from _actual_views(child)
    elif isinstance(value, list):
        for child in value:
            yield from _actual_views(child)


def _kernel_commands(value):
    if isinstance(value, dict):
        if value.get('argv', [])[:3] == ['lake', 'env', 'lean']:
            yield value
        for child in value.values():
            yield from _kernel_commands(child)
    elif isinstance(value, list):
        for child in value:
            yield from _kernel_commands(child)


def _saved_physical_view(actual, project, physical, commands, *, repeat_across_pages=False):
    """Read the same complete/fresh diagnostic predicates as proof_services.

    No service is replayed or invoked here; these are original saved messages.
    Kernel logs, physical bytes and exact source audit declarations are bound.
    """
    for name in ('requests.jsonl', 'service.log'):
        if (physical/name).is_symlink() or not (physical/name).is_file():
            raise ValueError('missing or linked original service evidence')
    requests = [json.loads(line) for line in (physical/'requests.jsonl').read_text().splitlines()]
    if not requests or requests.pop() != {'tool': 'exit'}:
        raise ValueError('missing original service exit request')
    files = actual['files']
    expected_requests = [dict(tool='lean_diagnostic_messages', arguments={'file_path':name},
                              expected_sha256=digest) for name, digest in files.items()]
    if requests != expected_requests or _sha(physical/'service.log') != actual['service_log_sha256']:
        raise ValueError('original physical service inventory or log changed')
    rows = []
    for line in (physical/'service.log').read_text().splitlines():
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if row.get('request', {}).get('tool') == 'lean_diagnostic_messages':
            rows.append(row)
    if len(rows) != len(requests):
        raise ValueError('missing original physical service response')
    expected_audits, observed_audits = [], []
    for index, (request, row) in enumerate(zip(requests, rows)):
        name = request['arguments']['file_path']
        if Path(name).is_absolute() or '..' in Path(name).parts:
            raise ValueError('physical source must stay within its original project')
        source = project/name
        if (source.is_symlink() or not source.is_file() or _sha(source) != files[name]
                or row.get('request') != request or row.get('stale') is not False
                or row.get('revision', {}).get('file_sha256') != files[name]):
            raise ValueError('changed or stale original physical proof')
        kernel = physical.parent/('kernel-'+str(index)+'.log')
        if kernel.is_symlink() or not kernel.is_file() or not any(
                command.get('argv') == ['lake', 'env', 'lean', name]
                and command.get('cwd') == str(project) and command.get('exit_code') == 0
                and command.get('log_sha256') == _sha(kernel) for command in commands):
            raise ValueError('missing original successful kernel log: '+name)
        result = row['result']
        for _ in range(3):
            if 'success' in result:
                break
            result = result.get('structuredContent', result.get('result', {}))
        if (result.get('success') is not True or result.get('partial') is not False
                or result.get('timed_out') is not False or result.get('failed_dependencies')
                or result.get('still_elaborating_lines') not in (None, [])
                or any(item.get('severity') in ('warning', 'error') for item in result.get('items', []))):
            raise ValueError('original saved diagnostics incomplete or rejected')
        expected = re.findall(r'^#audit_controller_proof (\S+)$', source.read_text(), re.M)
        checked = []
        for item in result.get('items', []):
            match = re.fullmatch(r'Checked ([\w.]+): \d+ standard logical dependencies',
                                 str(item.get('message', item.get('data', ''))))
            if match:
                checked.append(match[1])
        if len(set(expected)) != len(expected) or sorted(expected) != sorted(checked):
            raise ValueError('original service audit differs from physical source')
        expected_audits.extend(expected)
        observed_audits.extend(checked)
    if ((not repeat_across_pages and len(set(expected_audits)) != len(expected_audits))
            or sorted(expected_audits) != sorted(observed_audits)
            or sorted(expected_audits) != sorted(actual['audits'])):
        raise ValueError('missing/duplicate original component audit')


def _checkpoint_evidence(helper, job, result, result_path, log):
    """Require the original output tree, not merely files a receipt self-reports."""
    folder = result_path.parent.resolve()
    if 'convergence_extra' in job or result.get('kind') == 'fixed-original-proof-readback':
        # These fixed adapters bind physical checks to this batch's exact
        # consumed view. Keep their original project/result identities rather
        # than copying a partial project or inventing a fresh compilation.
        adapter = (_original_reader() if result.get('kind') == 'fixed-original-proof-readback'
                   else CONVERGENCE.extra(ROOT, job['convergence_extra']))
        adapter.check(result, ROOT)
        evidence = adapter.evidence(result, ROOT)
        if not isinstance(evidence, dict) or not evidence:
            raise ValueError('missing original fixed-adapter evidence readback')
        evidence = dict(evidence)
        for name, digest in evidence.items():
            source = Path(name)
            if (not source.is_absolute() or source.is_symlink() or not source.is_file()
                    or _sha(source) != digest):
                raise ValueError('original fixed-adapter evidence changed: '+name)
        if log.is_symlink() or not log.is_file():
            raise ValueError('missing fixed-adapter readback command log')
        if job.get('convergence_extra') == 'sqlite-commit':
            if adapter.check_reuse(folder, result, ROOT) == 'REUSE':
                sidecar = folder/'reuse.json'
                origin = Path(_read(sidecar)['original_result'])
                evidence[str(sidecar.resolve())] = _sha(sidecar)
                evidence[str(origin)] = _sha(origin)
        evidence[str(result_path.resolve())] = _sha(result_path)
        evidence[str(log.resolve())] = _sha(log)
        _checkpoint_cpu_evidence(log, job, evidence)
        return evidence
    if 'create_package' in job and job['name'] != 'create-attachment-flow':
        rows = result['views' if job['name'] == 'adopted-create' else 'variants']
        for case, row in rows.items():
            atomic_path = folder/case/'result.json'
            atomic = _read(atomic_path)
            # The adopted positive view adds only its explicit non-rejection
            # flag in the aggregate; retain its original atomic JSON unchanged.
            keys = {'result_sha256', 'result_path', 'relative_path'}
            if job['name'] == 'adopted-create':
                keys.add('property_rejected')
            if (_sha(atomic_path) != row.get('result_sha256')
                    or {k:v for k,v in row.items() if k not in keys} != atomic):
                raise ValueError('Create aggregate differs from its original atomic result: '+case)
    evidence = helper.evidence_files(folder, include_sources=True)
    for parent, dirs, names in os.walk(folder):
        dirs[:] = [name for name in dirs if not ('target' in name or name in ('.git', '.lake', '.tools', 'node_modules'))]
        for name in names:
            path = Path(parent)/name
            if path.suffix in ('.in', '.stdout'):
                if path.is_symlink() or not path.is_file():
                    raise ValueError('linked original proof input')
                evidence[str(path.resolve())] = _sha(path)
    if job['name'] == 'coordinator-revocation':
        UNLOAD.journal_component(ROOT, 'parent_checkpoint').check_parent_evidence(ROOT, folder, result, evidence)
        for key, directory in [('public_journal', 'public-journal'), ('joint', 'joint')]:
            wanted = result[key]['ir']
            if not re.fullmatch('[a-f0-9]{64}', wanted) or evidence.get(str(folder/directory/'actual.llbc')) != wanted:
                raise ValueError('missing or changed coordinator capture: ' + directory)
        _coordinator_generated(folder, result['public_journal'], evidence)
        _decoder_receipt().check_evidence(ROOT, folder/'codec-read', result['codec_read'], evidence)
    elif not any(Path(name).suffix == '.llbc' and 'artifacts' in Path(name).relative_to(folder).parts
               for name in evidence):
        raise ValueError('missing original raw LLBC evidence')
    if job['name'] == UNLOAD.LABEL:
        UNLOAD.check_current_captures(ROOT, folder, result, evidence)
    if job['name'] == UNLOAD.PARENT_LABEL:
        UNLOAD.check_parent_audits(ROOT, result, folder)
        UNLOAD.check_parent_captures(folder, result, evidence)
        UNLOAD.journal_component(ROOT, 'public_begin').check_evidence(ROOT, folder/'begin',
            result['public_record_begin'], result['cases']['begin'], evidence)
    commands = list(_kernel_commands(result))
    views = list(_actual_views(result))
    if job['actual_files'] and not views:
        raise ValueError('missing original actual-file views')
    service_paths = [Path(name) for name in evidence if name.endswith('/physical-files/service.log')]
    for actual in views:
        projects = dict.fromkeys(command['cwd'] for command in commands)
        project = next((Path(name) for name in projects if all(
            (Path(name)/file).is_file() and not (Path(name)/file).is_symlink()
            and _sha(Path(name)/file) == digest for file, digest in actual['files'].items())), None)
        physical = next((path.parent for path in service_paths
                         if evidence[str(path)] == actual['service_log_sha256']), None)
        if project is None or physical is None or not project.resolve().is_relative_to(folder.resolve()):
            raise ValueError('original physical project/service evidence is missing')
        repeated = job['name'] == UNLOAD.PARENT_LABEL and 'UnloadParentLink.lean' in actual['files']
        _saved_physical_view(actual, project, physical, commands, repeat_across_pages=repeated)
        for name, digest in actual['files'].items():
            if evidence.get(str((project/name).resolve())) != digest:
                raise ValueError('physical proof is absent from the complete evidence inventory')
    if job.get('convergence_package') == 'protocol-record':
        evidence.update(CONVERGENCE.caller_evidence(ROOT).check_physical(
            ROOT, job, result, folder, evidence, _shared(), _original_file))
    if job.get('convergence_package') == 'standard-save-digest' and 'blob_update' in result:
        CONVERGENCE.component(ROOT, 'standard-save-digest').check_blob_evidence(
            result, ROOT, folder, evidence)
    if log.is_symlink() or not log.is_file():
        raise ValueError('missing original command log')
    evidence[str(log.resolve())] = _sha(log)
    _checkpoint_cpu_evidence(log, job, evidence)
    return evidence


def _checkpoint_cpu_evidence(log, job, evidence):
    admission = log.parent/'cpu-admission.json'
    if requires_formal_cpu_slot(job) or admission.exists() or admission.is_symlink():
        _check_cpu_admission(admission, cpu_width=_formal_cpu_width(job))
        evidence[str(admission.resolve())] = _sha(admission)


def _check_cpu_admission(path, expected=None, *, cpu_width=CREATE_CPUS_PER_JOB):
    row = _read(path)
    cpus = row.get('actual')
    before = row.get('parent_allowed')
    width = 'single' if cpu_width == 1 else 'four'
    kind = 'stage1-single-cpu-admission' if cpu_width == 1 else 'stage1-create-four-cpu-admission'
    if (cpu_width not in (1, CREATE_CPUS_PER_JOB) or row.get('kind') != kind
            or not isinstance(cpus, list) or len(cpus) != cpu_width
            or any(type(n) is not int or n < 0 for n in cpus)
            or cpus != sorted(set(cpus)) or row.get('requested') != cpus
            or not isinstance(before, list) or any(type(n) is not int or n < 0 for n in before)
            or before != sorted(set(before)) or not set(cpus) <= set(before)
            or (expected is not None and cpus != sorted(expected))
            or type(row.get('pid')) is not int or row['pid'] <= 0):
        raise ValueError(f'missing or changed original {width}-CPU child admission')
    return row


def _cpu_slots(profile, jobs, allowed=None):
    """Allocate disjoint slots for finite profiles and eight-worker full runs."""
    allowed = list(os.sched_getaffinity(0) if allowed is None else allowed)
    if not allowed or any(type(n) is not int or n < 0 for n in allowed) or len(set(allowed)) != len(allowed):
        raise ValueError('invalid actual parent CPU affinity')
    allowed.sort()
    exclusive = profile in ('create-delivery', CONVERGENCE.PROFILE) or jobs == 8
    if exclusive and len(allowed) < jobs * CREATE_CPUS_PER_JOB:
        raise ValueError(f'{profile} requires {jobs * CREATE_CPUS_PER_JOB} admitted CPUs for {jobs} workers')
    if len(allowed) < CREATE_CPUS_PER_JOB:
        raise ValueError('Create jobs require four admitted CPUs')
    groups = [tuple(allowed[i:i+CREATE_CPUS_PER_JOB])
              for i in range(0, len(allowed)-CREATE_CPUS_PER_JOB+1, CREATE_CPUS_PER_JOB)]
    return [groups[i % len(groups)] for i in range(jobs)]


def _resume_rows(path):
    if path is None:
        return {}
    record = _read(Path(path))
    rows = record.get('results', [])
    if (record.get('kind') != 'registered-stage1-formal-drivers'
            or record.get('execution_schema') != 1
            or len({row['name'] for row in rows}) != len(rows)):
        raise ValueError('resume requires an original checkpoint-producing registered run')
    return {row['name']: row for row in rows}


def _reuse_job(helper, job, context, previous):
    if previous is None:
        return None, 'no prior successful checkpoint'
    try:
        receipt_path = Path(previous['checkpoint_path'])
        if _sha(receipt_path) != previous['checkpoint_sha256']:
            raise ValueError('checkpoint digest changed')
        receipt = _read(receipt_path)
        if (receipt.get('schema') != 1 or receipt.get('complete') is not True
                or type(receipt.get('exit_code')) is not int or receipt['exit_code'] != 0
                or receipt.get('job') != _job_description(job)):
            raise ValueError('checkpoint does not describe this complete job')
        saved_context = Path(receipt['context_path'])
        if _sha(saved_context) != receipt['context_sha256']:
            raise ValueError('original execution context digest changed')
        original_context = _read(saved_context)
        result_path = Path(previous['result_path'])
        result = _read(result_path)
        if (_sha(result_path) != previous['result_sha256']
                or receipt['result_path'] != str(result_path)
                or receipt['result_sha256'] != previous['result_sha256']
                or receipt['command_log'] != previous['command_log']
                or receipt['argv'] != previous['argv']
                or result_path.parent.name != job['name']):
            raise ValueError('original result digest or location changed')
        _check_actual(result, job)
        basis = _context_reuse_basis(original_context, context, job, result)
        if _checkpoint_evidence(helper, job, result, result_path,
                Path(receipt['command_log'])) != receipt['evidence']:
            raise ValueError('original evidence inventory changed')
        admission = Path(receipt['command_log']).parent/'cpu-admission.json'
        if str(admission.resolve()) in receipt['evidence']:
            if (previous.get('cpu_admission') != _check_cpu_admission(admission, cpu_width=_formal_cpu_width(job))
                    or previous.get('cpu_admission_path') != str(admission)
                    or previous.get('cpu_admission_sha256') != _sha(admission)):
                raise ValueError('original CPU placement record differs from its checkpoint evidence')
        row = dict(previous, use='REUSE', reuse_seconds=0, reuse_basis=basis)
        return row, None
    except (OSError, ValueError, KeyError, TypeError) as error:
        return None, repr(error)


def _launch_job(root, job, directory, paths, runtime_seed=None, cpu_affinity=None,
                original_readback=False, *, budgeted=False, native_admission_fd=None):
    started = time.monotonic()
    directory.mkdir(mode=0o700, parents=True)
    for name in ('runtime-cache', 'cargo-target'):
        (directory/name).mkdir(mode=0o700)
    seed_sha256 = None
    if runtime_seed is not None:
        if runtime_seed.is_symlink() or not runtime_seed.is_file():
            raise ValueError('missing original verified runtime metadata seed')
        content = runtime_seed.read_bytes()
        seed = json.loads(content)
        if seed.get('schema') != 1 or not isinstance(seed.get('files'), dict):
            raise ValueError('invalid original runtime metadata seed')
        # Copy only the parent's verified metadata, never a caller's runtime
        # profile. The original helper still rechecks stat/content in the child.
        with (directory/'runtime-cache/runtime-file-hashes.json').open('xb') as stream:
            stream.write(content)
        seed_sha256 = hashlib.sha256(content).hexdigest()
    args = list(job['args'])
    driver = Path(job['driver'])
    retained = (original_readback and ('convergence_package' in job or 'create_package' in job)
                and _original_reader(root).supported(root, job))
    if retained:
        driver = HERE/'original_readback.py'
        args = ['run', '--job', job['name']]
    pass_fds = ()
    if retained or job['name'] in CPU_PINNED_UNLOAD_JOBS:
        fd, _ = inherited_lock()
        pass_fds = (fd,)
    elif (job['name'] in ('source-live', 'v3-transaction-source', 'coordinator-revocation') or 'create_package' in job
            or job.get('convergence_package') in CONVERGENCE.LOCKED_FORMAL):
        fd, lock = inherited_lock()
        pass_fds = (fd,)
        args += ['--lock', lock['path'], '--lock-fd', str(fd)]
    elif job.get('convergence_extra') in CONVERGENCE.EXTRA_DRIVERS:
        fd, _ = inherited_lock()
        pass_fds = (fd,)
    if job['name'] in ('serde-binding-negative', 'parser-binding-negative', 'decode-assembly-negative'):
        args += ['--native-evidence', str(paths[job['native'][0]])]
    args += ['--output', job['output']]
    env = dict(os.environ, SANDPROOF_FORMAL_CACHE=str(directory/'runtime-cache'),
               CARGO_TARGET_DIR=str(directory/'cargo-target'), PYTHONDONTWRITEBYTECODE='1')
    transport = dict(pass_fds=pass_fds) if pass_fds else {}
    if native_admission_fd is not None:
        transport['native_admission_fd'] = native_admission_fd
    if budgeted or requires_formal_cpu_slot(job):
        transport.update(cpu_affinity=cpu_affinity, cpu_admission=directory/'cpu-admission.json')
        if budgeted:
            transport['cpu_width'] = _formal_cpu_width(job)
    argv = _invoke(root, driver, args, env, log=directory/'command.log', **transport)
    row = dict(name=job['name'], argv=argv, result_path=str(Path(job['output'])/'result.json'),
                seconds=time.monotonic()-started, command_log=str(directory/'command.log'),
                runtime_seed_sha256=seed_sha256)
    if budgeted or requires_formal_cpu_slot(job):
        admission = directory/'cpu-admission.json'
        row.update(cpu_admission=_check_cpu_admission(admission, cpu_affinity, cpu_width=_formal_cpu_width(job)),
                   cpu_admission_path=str(admission), cpu_admission_sha256=_sha(admission))
    return row


def execute_formal_jobs(root, output, plan, context, paths, *, jobs=1, resume=None, recompute=False,
                        source_guard=None, progress=None, runtime_seed=None, profile='full'):
    """Fixed-plan jobs only. Threads launch independent Python processes.

    The parent alone validates and publishes checkpoints. Failures stop new
    dispatch; already-started independent jobs finish and retain their evidence.
    """
    allowed_workers = CREATE_WORKERS if check_profile(profile) in ('create-delivery', CONVERGENCE.PROFILE) else FULL_WORKERS
    if type(jobs) is not int or jobs not in allowed_workers:
        raise ValueError('registered worker count is outside the explicit profile')
    if len({job['name'] for job in plan}) != len(plan):
        raise ValueError('duplicate registered execution job')
    expected = {job['name']:_job_description(job) for job in formal_plan(output, root=root, profile=profile)}
    for job in plan:
        if (re.fullmatch('[a-z][a-z0-9-]*', job['name']) is None
                or expected.get(job['name']) != _job_description(job)
                or Path(job['output']).resolve() != (output/job['name']).resolve()
                or Path(job['output']).exists()):
            raise ValueError('job must use its original descriptor and new private output')
    budgeted = jobs == FORMAL_CPU_BUDGET
    allowed = _formal_cpu_budget() if budgeted else list(range(jobs))
    slots = (_cpu_slots(profile, jobs) if not budgeted and any(requires_formal_cpu_slot(job) for job in plan)
             else ())
    helper, shared = _execution_helper(root), _shared()
    context_path = output/'execution-inputs.json'
    shared.write_json(context_path, context)
    old = _resume_rows(resume)
    results, failures, misses = {}, {}, {}
    pending = []
    for job in plan:
        started = time.monotonic()
        row, reason = _reuse_job(helper, job, context, old.get(job['name'])) if not recompute else (None, 'explicit recompute')
        if row is not None:
            row['reuse_seconds'] = time.monotonic()-started
            results[job['name']] = row
        else:
            misses[job['name']] = reason
            pending.append(job)
    def publish():
        if progress is not None:
            progress([results[job['name']] for job in plan if job['name'] in results], dict(failures), dict(misses))
    publish()
    stopped = False
    with shared.registered_native_child_descriptor() as native_fd, ThreadPoolExecutor(max_workers=jobs) as executor:
        inflight = {}
        free_slots = allowed.copy()
        while pending or inflight:
            while pending and len(inflight) < jobs and not stopped:
                # A four-CPU child does not block a one-CPU child that fits.
                ready = _take_formal_slot(pending, free_slots, budgeted=budgeted)
                if ready is None:
                    break
                index, placement = ready
                job = pending.pop(index)
                del free_slots[:len(placement)]
                options = {}
                if budgeted:
                    options.update(cpu_affinity=placement, budgeted=True)
                elif requires_formal_cpu_slot(job):
                    options['cpu_affinity'] = slots[placement[0]]
                if native_fd is not None:
                    options['native_admission_fd'] = native_fd
                if profile_is_convergence_job(job):
                    options['original_readback'] = not recompute
                future = executor.submit(_launch_job, root, job, output/'execution'/job['name'], paths,
                                         runtime_seed, **options)
                inflight[future] = (job, placement)
            if not inflight:
                break
            done, _ = wait(inflight, return_when=FIRST_COMPLETED)
            for future in done:
                job, placement = inflight.pop(future)
                free_slots.extend(placement)
                free_slots.sort()
                directory = output/'execution'/job['name']
                try:
                    row = future.result()
                    result_path = Path(row['result_path'])
                    result = _read(result_path)
                    _check_actual(result, job)
                    evidence = _checkpoint_evidence(helper, job, result, result_path, Path(row['command_log']))
                    if budgeted:
                        admission = directory/'cpu-admission.json'
                        admitted = _check_cpu_admission(admission, placement, cpu_width=len(placement))
                        admission_sha = _sha(admission)
                        if (admitted['parent_allowed'] != allowed or row.get('cpu_admission') != admitted
                                or row.get('cpu_admission_path') != str(admission)
                                or row.get('cpu_admission_sha256') != admission_sha
                                or evidence.get(str(admission.resolve())) != admission_sha):
                            raise ValueError('registered CPU budget placement differs from the actual evidence')
                    if source_guard is not None:
                        source_guard()
                    receipt = dict(schema=1, complete=True, exit_code=0, job=_job_description(job),
                        context_path=str(context_path), context_sha256=_sha(context_path),
                        result_path=str(result_path), result_sha256=_sha(result_path),
                        command_log=row['command_log'], argv=row['argv'],
                        evidence=evidence, seconds=row['seconds'])
                    checkpoint = directory/'checkpoint.json'
                    shared.write_json(checkpoint, receipt)
                    proof_use = 'REUSE' if result.get('execution') == 'REUSE' else 'RUN'
                    if job.get('convergence_extra') == 'sqlite-commit':
                        proof_use = CONVERGENCE.extra(root, 'sqlite-commit').check_reuse(
                            result_path.parent, result, root)
                    row.update(use=proof_use,
                        current_admission='RUN', result_sha256=receipt['result_sha256'],
                        checkpoint_path=str(checkpoint), checkpoint_sha256=_sha(checkpoint))
                    results[job['name']] = row
                except Exception as error:
                    stopped = True
                    if budgeted:
                        pending.clear()
                        for waiting in tuple(inflight):
                            if waiting.cancel():
                                inflight.pop(waiting)
                    failures[job['name']] = dict(complete=False, error=repr(error), output=job['output'],
                        command_log=str(directory/'command.log'), context_sha256=_sha(context_path))
                    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
                    shared.write_json(directory/'failure.json', failures[job['name']])
            publish()
    return [results[job['name']] for job in plan if job['name'] in results], failures


def _execution_options(jobs=None, resume_from=None, recompute=False, *, profile='full'):
    allowed = CREATE_WORKERS if check_profile(profile) in ('create-delivery', CONVERGENCE.PROFILE) else FULL_WORKERS
    choices = '1, 2, 4, 8 or 12' if profile in ('create-delivery', CONVERGENCE.PROFILE) else '1, 2, 4, 8 or 64'
    sources = dict(workers='argument' if jobs is not None else 'default',
                   resume_from='argument' if resume_from is not None else 'default')
    if jobs is None:
        value = os.environ.get('SANDPROOF_STAGE1_JOBS')
        if value is not None:
            if value not in tuple(map(str, allowed)):
                raise ValueError('SANDPROOF_STAGE1_JOBS must be '+choices)
            jobs = int(value)
            sources['workers'] = 'SANDPROOF_STAGE1_JOBS'
        else:
            jobs = 1
    if type(jobs) is not int or jobs not in allowed:
        raise ValueError('registered worker count must be '+choices)
    if resume_from is None and os.environ.get('SANDPROOF_STAGE1_RESUME_FROM'):
        resume_from = Path(os.environ['SANDPROOF_STAGE1_RESUME_FROM'])
        sources['resume_from'] = 'SANDPROOF_STAGE1_RESUME_FROM'
        if not resume_from.is_absolute():
            raise ValueError('SANDPROOF_STAGE1_RESUME_FROM must be an absolute original record path')
    if resume_from is not None:
        resume_from = Path(resume_from).absolute()
    return dict(workers=jobs, resume_from=str(resume_from) if resume_from is not None else None,
                recompute=recompute or os.environ.get('SANDPROOF_PROOF_RECOMPUTE') == '1', sources=sources)


def run_formal(output, retained_result=None, *, root=ROOT, jobs=None, resume_from=None,
               recompute=False, profile='full'):
    """Call after the unchanged retained component, on the proof host only."""
    if os.environ.get('SANDPROOF_ACCEPTANCE_ROLE') != 'formal':
        raise ValueError('formal registration consumes shared native receipts only')
    options = _execution_options(jobs, resume_from, recompute, profile=profile)
    if options['workers'] == FORMAL_CPU_BUDGET:
        _formal_cpu_budget()
    validate_registration(root, profile=profile)
    if (profile == 'full') != (retained_result is not None):
        raise ValueError('only the full profile requires its original retained component result')
    cache = Path(os.environ['SANDPROOF_NATIVE_EVIDENCE'])
    scope = native_scope(profile)
    with _shared().registered_native_admission(cache, scope=scope) as seal_sha256:
        return _run_admitted_formal(output, retained_result, root, options, profile, cache, scope, seal_sha256)


def _run_admitted_formal(output, retained_result, root, options, profile, cache, scope, seal_sha256):
    shared = _shared()
    jobs, resume_from = options['workers'], options['resume_from']
    # Validate the exact current source/rules/runtime of every prerequisite.
    labels = ('functional', *(('stage1-protocol',) if profile == 'full' else ()), *native_labels(profile))
    receipts = {name: shared.native_case(name, root, None, scope=scope) for name in labels}
    paths = {name: _evidence(receipt) for name, receipt in receipts.items()}
    if profile == 'full':
        check_coordinator_functional(_original_file(receipts['functional'], 'check-function.log'))
    for name in native_labels(profile):
        _original_file(receipts[name], 'result.json')
    if 'stage1-sqlite-commit' in receipts:
        original = _original_file(receipts['stage1-sqlite-commit'], 'result.json')
        CONVERGENCE.extra(root, 'sqlite-commit').check_native(_read(original), root, original.parent)
    for label, driver, _ in CREATE_NATIVE_DRIVERS:
        if label not in receipts:
            continue
        original = _original_file(receipts[label], 'result.json')
        name = Path(driver).parent.name
        admitted = ({'native_receipt': receipts[label]} if profile == CONVERGENCE.PROFILE
                    and name == 'create-attachment-flow' else {})
        _check_create_native_result(root, name, original.parent, _read(original), **admitted)
    check_create_sources(root)
    source_before = shared.repository_inputs(root)
    output = Path(output)
    output.mkdir(mode=0o700, parents=True)
    record = dict(kind='registered-stage1-formal-drivers', complete=False, results=[], covered=[],
                  profile=profile, create_definition=create_profile(root),
                  whole_V3_acceptance=False,
                  shared_seal_sha256=seal_sha256,
                  source_snapshot_sha256=shared.digest(source_before),
                  native_receipts={name: dict(path=str(paths[name].parent/'receipt.json'),
                      sha256=_sha(paths[name].parent/'receipt.json')) for name in receipts},
                  stdout_evidence='original stdout retained by the public module command.log',
                  retained_component_replaced=False, whole_V0_acceptance=False,
                  execution_schema=1, execution=dict(**options, reuse_scope='same-tree-or-reviewed-state-report',
                    affinity=sorted(os.sched_getaffinity(0)) if hasattr(os, 'sched_getaffinity') else None,
                    private_worker_caches=True, outer_coordination_lock='retained by the calling operator'))
    if profile == CONVERGENCE.PROFILE:
        record['convergence_definition'] = CONVERGENCE.definition(root)
    def source_guard():
        if (_sha(cache/'complete.json') != record['shared_seal_sha256']
                or shared.repository_inputs(root) != source_before
                or _source_modes(root) != context['repository']['modes']):
            raise ValueError('shared native seal or registered source changed during execution')
        check_create_sources(root)
    def progress(rows, failures, misses):
        record.update(results=rows, execution_failures=failures, reuse_misses=misses)
        shared.write_json(output/'registered-result.json', record)
    try:
        if profile == 'full':
            record['retained_result'] = dict(path=str(retained_result), sha256=_sha(retained_result))
            _retained_result(record)
        helper = _execution_helper(root)
        context = _execution_context(root, shared, helper, receipts, profile=profile)
        plan = formal_plan(output, root=root, profile=profile)
        if jobs == FORMAL_CPU_BUDGET:
            record['execution']['cpu_budget'] = FORMAL_CPU_BUDGET
            record['execution']['cpu_width_by_job'] = {job['name']: _formal_cpu_width(job) for job in plan}
        rows, failures = execute_formal_jobs(root, output, plan, context, paths, jobs=jobs,
            resume=resume_from, recompute=options['recompute'],
            source_guard=source_guard, progress=progress, profile=profile,
            runtime_seed=Path(os.environ['SANDPROOF_FORMAL_CACHE'])/'runtime-file-hashes.json')
        record['results'] = rows
        # Only original admitted child output is forwarded, in original plan order.
        for row in rows:
            sys.stdout.write(Path(row['command_log']).read_text())
        if failures or len(rows) != len(plan):
            raise ValueError('registered jobs incomplete; successful checkpoints retained: ' + repr(failures))
        for job, row in zip(plan, rows):
            if row['name'] != job['name']:
                raise ValueError('registered result order differs from the original plan')
            if job['name'].startswith('inbox-record-total-'):
                record['covered'].append(_append_coverage(_read(Path(row['result_path'])), job['cases'][0], root=root))
        # These are the original LLBC/receipt admission regressions, not Rust
        # unit tests. Their required original captures are never optional.
        record['source_admission_regressions'] = []
        for name, suffix in ([('serde-binding', 'encode'), ('parser-binding', 'decode'),
                             ('decode-assembly', 'decode')] if profile == 'full' else []):
            producer, = [row for row in rows if row['name'] == name]
            capture = Path(producer['result_path']).parent/'source/artifacts'/('bytes-recorded_'+suffix+'.llbc')
            if capture.is_symlink() or not capture.is_file():
                raise ValueError('missing original LLBC for admission regressions: ' + name)
            prefix = 'SANDPROOF_' + name.upper().replace('-', '_')
            env = dict(os.environ, **{prefix+'_LLBC': str(capture),
                                      prefix+'_NATIVE': str(paths['stage1-protocol-'+name])})
            argv = _invoke(root, HERE/name/'test_binding.py', [], env)
            record['source_admission_regressions'].append(dict(name=name, argv=argv,
                                                               llbc_sha256=_sha(capture)))
        templates = audit_templates(root) if profile == 'full' else {}
        expected_audits = ({audit for audits in templates.values() for audit in audits}
            if profile == 'full' else {a for job in plan for view in job['views'].values() for a in view['audits']})
        observed_audits = retained_audits(record) if profile == 'full' else set()
        actuals, composed = [], {}
        for checked in record['results']:
            result = _read(Path(checked['result_path']))
            views = _actuals(result)
            actuals.extend(views)
            for actual in views:
                observed_audits.update(actual.get('audits', ()))
            if checked['name'] == UNLOAD.PARENT_LABEL:
                name = 'RevisionReadyTransport.lean'
                composed[name] = result['cases']['revision']['files'][name]
        record['template_audits'] = dict(expected=sorted(expected_audits), observed=sorted(observed_audits),
            missing=sorted(expected_audits-observed_audits),
            scope=('all template declarations; retained component audits also enter the public total gate'
                   if profile == 'full' else 'all fixed convergence views; original correct and wrong cases retained'
                   if profile == CONVERGENCE.PROFILE else 'all 42 fixed Create views; each physical view checked separately'))
        if record['template_audits']['missing']:
            raise ValueError('registered template audit declarations missing: '
                             + repr(record['template_audits']['missing']))
        if profile == 'full':
            record['template_audits']['unload_parent'] = UNLOAD.parent_audit_pages(root, templates, actuals, composed)
            if record['template_audits']['unload_parent']['missing']:
                raise ValueError('missing actual unload parent audit pages: '
                                 + repr(record['template_audits']['unload_parent']['missing']))
            record['retained_source_files'] = compute_retained_coverage(root, record)
            record['retained_inventory_sha256'] = _sha(root/HERE/'retained-protocol.json')
        elif expected_audits != observed_audits:
            raise ValueError('unexpected fixed-profile audit declarations')
        shared.finish_registered_native_admission(cache, scope=scope)
        check_create_sources(root)
        source_guard()
        if helper.runtime() != context['runtime']:
            raise ValueError('actual formal tools/libraries/options changed during execution')
        record['complete'] = True
    finally:
        shared.write_json(output/'registered-result.json', record)
    return record


def check_coordinator_functional(log):
    required = {
        'test controller::lifecycle_inbox::source_work::tests::material_retirement::application::'
        'historical_unload_keeps_resumed_route_current_unload_revokes_it ... ok',
        'test application::coordinator::lifecycle_intent::tests::'
        'uncertain_commit_selects_broadcast_only_for_access_ending_operations ... ok',
        'test controller::checkpoint::tests::capacity_protocol::'
        'automatic_publication_unknown_commit_recovers_both_durable_roots ... ok',
    }
    with log.open() as stream:
        seen = required.intersection(line.strip() for line in stream)
    if seen != required:
        raise ValueError('missing coordinator test in the admitted Linux functional log: ' + repr(sorted(required-seen)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=('native', 'formal', 'plan'))
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--retained-result', type=Path)
    parser.add_argument('--jobs', type=int, choices=(*CREATE_WORKERS, FORMAL_CPU_BUDGET))
    parser.add_argument('--resume-from', type=Path)
    parser.add_argument('--recompute', action='store_true')
    parser.add_argument('--profile', choices=PROFILES, default='full')
    args = parser.parse_args()
    os.umask(0o077)
    if args.mode == 'native':
        run_native(ROOT, args.output.absolute(), profile=args.profile)
    elif args.mode == 'formal':
        if args.profile == 'full' and args.retained_result is None:
            parser.error('formal requires --retained-result from the same original component run')
        run_formal(args.output.absolute(), args.retained_result.absolute() if args.retained_result is not None else None, jobs=args.jobs,
                   resume_from=args.resume_from.absolute() if args.resume_from is not None else None,
                   recompute=args.recompute, profile=args.profile)
    else:
        print(json.dumps(dict(profile=args.profile, create_definition=create_profile(),
                              native_cases=native_labels(args.profile),
                              formal_jobs=formal_plan(args.output, profile=args.profile),
                              audit_templates=audit_templates() if args.profile == 'full' else None), indent=2))


if __name__ == '__main__':
    main()
