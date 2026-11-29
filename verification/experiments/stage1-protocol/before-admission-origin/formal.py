"""Check the decoded-inbox Unload origin consequence in its original generated view."""
import argparse
import contextlib
import fcntl
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
PROVIDER = HERE.parents[1] / 'create-transaction-link/current'
sys.path.insert(0, str(ROOT))
from tools.acceptance_receipts import sha, write_json
from tools.pr_scope_jobs import check_packages
from tools.proof_batch import closure
from tools.proof_native_suite import load

PAGES = Path('SandboxModel/Lifecycle/Protocol')
MODULE = 'SandboxModel.Lifecycle.Protocol.ObservationOrigin'
SEED = str(PAGES / 'ObservationOrigin.lean')
AUDITS = {
    'ObservationOrigin': ('loaded_observation_origin', 'observation_origin_witnesses'),
    'StoredOriginLookup': ('stored_envelope_and_key', 'find_unique_entry'),
    'CurrentUnloadOrigin': ('current_entry_is_last', 'loaded_current_origin_precedes',
                            'current_and_historical_versions', 'loaded_terminal_current_is_destroy',
                            'loaded_before_admission_state_guard', 'closed_unload_then_destroy'),
    'ValidatedOrigin': ('validated_unload_has_last_origin', 'selector_returns_last_origin',
                        'create_unload_selects_create', 'unload_alone_needs_lineage'),
    'ValidatedInboxOrigin': ('checked_session', 'full_lookup_reads', 'validated_lookup_has_origin'),
    'BeforeAdmissionMetadata': ('checked_entry_kind', 'checked_entry_resolution', 'before_admission_fields',
                                'loaded_before_admission_origin', 'before_admission_witnesses'),
    'LoadedOrigin': ('loaded_lookup_selects_execution', 'concrete_create_witness', 'concrete_unload_alone',
                     'stale_unload_can_select_later_resume'),
}


def add_pages(project):
    """Extend the existing transaction view; use its original generated declarations."""
    load('concrete_origin_selector', HERE / 'selector.py').install(project, PAGES)
    extras = {'UnloadValues': HERE.parent / 'inbox-unload-resolution',
              'InboxAppendValues': HERE.parent / 'inbox-append',
              'InboxOriginModel': HERE.parent / 'inbox-origin-selection',
              **dict.fromkeys(AUDITS, HERE)}
    for name, directory in extras.items():
        dest = project / PAGES / (name + '.lean')
        with dest.open('xb') as stream:
            stream.write((directory / (name + '.lean.in')).read_bytes())
    for name, audits in AUDITS.items():
        page = project / PAGES / (name + '.lean')
        expected = ['SandboxModel.Stage1Protocol.BeforeAdmissionOrigin.' + audit for audit in audits]
        if re.findall(r'^#audit_controller_proof (\S+)$', page.read_text(), re.M) != expected:
            raise ValueError(f'new theorem audit inventory differs: {name}')
    files = closure(project, [SEED], active_view='lakefile.toml')
    if not all(str(PAGES / (name + '.lean')) in files for name in extras):
        raise ValueError('missing a declared origin or witness dependency')
    return files


def materialize(project):
    project.mkdir(mode=0o700)
    binding = json.loads((PROVIDER / 'rust-source-binding.json').read_bytes())
    for name, digest in (binding['files'] | binding['current_file_overrides']).items():
        if sha(ROOT / name) != digest:
            raise ValueError(f'provider Rust input changed: {name}')

    manifest = json.loads((PROVIDER / 'materialization.json').read_bytes())
    for item in manifest['modules'].values():
        dest = project / item['path']
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / item['source'], dest)
        if sha(dest) != item['sha256']:
            raise ValueError(f'provider Lean input changed: {dest}')
    shutil.copyfile(PROVIDER / 'lakefile.toml.in', project / 'lakefile.toml')
    for name in ('lake-manifest.json', 'lean-toolchain', 'tools/lean_session.py',
                 'tools/proof_services.py', 'scripts/lean-mcp-server.sh'):
        dest = project / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, dest)
    return add_pages(project)


def revision():
    subprocess.run(['git', 'diff', '--quiet', 'HEAD', '--'], cwd=ROOT, check=True)
    commit, tree = subprocess.check_output(
        ['git', 'rev-parse', 'HEAD', 'HEAD^{tree}'], cwd=ROOT, text=True).splitlines()
    return dict(commit=commit, tree=tree)


def check(output, project, files, source, *, module=MODULE, kind='decoded-inbox-unload-origin'):
    if os.environ.get('SANDPROOF_ACCEPTANCE_ROLE') != 'formal':
        raise ValueError('formal proof host required')
    tool_root = Path(os.environ.get('SANDPROOF_PROOF_TOOL_ROOT', ROOT / '.tools')).resolve(strict=True)
    tools = project / '.tools'
    if not tools.exists():
        tools.symlink_to(tool_root, target_is_directory=True)
    if not tools.samefile(tool_root):
        raise ValueError('unexpected proof tool installation')
    (project / 'artifacts').mkdir()
    records = []

    def command(cwd, folder, label, argv):
        path = folder / (label + '.log')
        with path.open('xb') as stream:
            subprocess.run(argv, cwd=cwd, stdin=subprocess.DEVNULL, stdout=stream,
                           stderr=subprocess.STDOUT, check=True)
        records.append(dict(argv=argv, cwd=str(cwd), exit_code=0, log_sha256=sha(path)))

    with contextlib.chdir(project):
        check_packages()
        command(project, output, 'build', ['lake', 'build', module])
        formal = load('protocol_origin_formal', HERE.parent / 'formal.py')
        actual = formal.actual_files(project, list(files), output, os.environ, command)
        if actual['files'] != files:
            raise ValueError('materialized import closure changed')
        registry = load('protocol_origin_registry', HERE.parent / 'registered.py')
        registry._saved_physical_view(actual, project, output / 'physical-files', records)
        check_packages()
    if revision() != source:
        raise ValueError('source revision changed during checking')
    write_json(output / 'checked.json', dict(kind=kind,
               source=source, actual=actual, commands=records))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path, help='new evidence directory')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--prepare-only', action='store_true', help='materialize sources without accepting them')
    mode.add_argument('--lock', type=Path, help='existing shared proof-host lock')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    source = revision() if args.lock else None
    project = output / 'project'
    files = materialize(project)
    write_json(output / 'inputs.json', files)
    if args.lock:
        with args.lock.open('r+') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            check(output, project, files, source)
    print(f'{len(files)} local Lean inputs', flush=True)


if __name__ == '__main__':
    main()
