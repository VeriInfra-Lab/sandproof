"""Materialize the snapshot's two actual inbox gates with the decoded Unload origin."""
import json
from pathlib import Path
import re
import sys
import tomllib

HERE = Path(__file__).resolve().parent
STAGE = HERE.parent.parent
ROOT = STAGE.parents[2]
sys.path.insert(0, str(ROOT))
from tools.acceptance_receipts import sha, write_json
from tools.proof_batch import closure
from tools.proof_native_suite import load

MODULE = 'ReadyReturnedSnapshot'
PROVIDERS = ['BaseInboxView.lean', 'InboxParentCarriers.lean']
ISOLATED = {'SandproofStage1Request.Types', 'SandproofStandardRecord.Types'}
AUDITS = {
    'ReadyReadGates': ('empty_store', 'authentication_error', 'lookup_error', 'missing_intent'),
    'ReadyOriginBinding': ('same_calls', 'base_rejects', 'context_leaf', 'loaded_source_first_error',
                           'source_gate_witnesses'),
    'ReadyCurrentEntry': ('reader_clone', 'first_at_current', 'reads_current', 'loaded_source_and_current',
                          'absent_local_returns_pair', 'equal_version_witnesses'),
    MODULE: ('successful_base_probe_inputs', 'unsupported_after_hit', 'successful_snapshot', 'selected_snapshot', 'loaded_snapshot_returns', 'distinct_return_witnesses'),
}
READY = 'SandboxModel.Stage1Protocol.BeforeAdmissionOrigin.Ready'


def prepare(project, parent, identity, tool_root):
    """Consume the admitted parent-link view and the original #1141 materializer."""
    parent_plan = json.loads((parent / 'plan.json').read_bytes())
    if (parent_plan['source_commit'], parent_plan['source_tree'], parent_plan['roots']) != (
            identity['head'], identity['tree'], ['UnloadParentLink']):
        raise ValueError('the ready reader requires the matching generated parent-link project')
    provider = closure(parent, PROVIDERS, active_view='lakefile.toml')
    origin = load('ready_before_admission', STAGE / 'before-admission-origin/formal.py')
    prior = origin.materialize(project)
    lake = project / 'lakefile.toml'
    libraries = {r['name']: Path(r.get('srcDir', '.'))
                 for r in tomllib.loads(lake.read_text())['lean_lib']}
    base = STAGE / 'unload-base-provenance'
    isolation = load('ready_isolation', base / 'materialize.py')
    views = json.loads((base / 'isolation.json').read_bytes())
    compared = set()
    added = set(AUDITS)
    for name, digest in provider.items():
        source = parent / name
        if parent_plan['modules'][name]['sha256'] != digest or sha(source) != digest:
            raise ValueError('generated parent input changed: ' + name)
        lib = Path(name).parts[0].removesuffix('.lean')
        relative = libraries.get(lib, Path('.')) / name
        dest = project / relative
        if dest.exists():
            if sha(dest) != digest:
                module = name.removesuffix('.lean').replace('/', '.')
                if (module not in ISOLATED or str(relative) not in prior
                        or isolation.apply_isolation(dest.read_bytes(), views[module]) != source.read_bytes()):
                    raise ValueError('incompatible shared input: ' + name)
                compared.add(module)
        else:
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(source.read_bytes())
        if lib not in libraries:
            added.add(lib)
    if compared != ISOLATED:
        raise ValueError('the two generated discriminant views changed')

    for name, declarations in AUDITS.items():
        template = HERE / (name + '.lean.in')
        prefix = name if name == 'ReadyReadGates' else READY
        if re.findall(r'^#audit_controller_proof (\S+)$', template.read_text(), re.M) != [
                prefix + '.' + declaration for declaration in declarations]:
            raise ValueError('ready proof audit inventory changed: ' + name)
        (project / (name + '.lean')).write_bytes(template.read_bytes())
    with lake.open('a') as config:
        for lib in sorted(added):
            config.write(f'\n[[lean_lib]]\nname = "{lib}"\n')
    files = closure(project, [MODULE + '.lean'], active_view='lakefile.toml')
    if not prior.keys() <= files.keys() or not all(files[name] == digest for name, digest in prior.items()):
        raise ValueError('the selected-origin proof closure changed')
    wanted = {str(libraries.get(Path(name).parts[0].removesuffix('.lean'), Path('.')) / name)
              for name in provider}
    if not wanted <= files.keys() or not {name + '.lean' for name in AUDITS} <= files.keys():
        raise ValueError('a physical reader or ready proof page is outside the checked root')
    (project / '.lake').mkdir()
    (project / '.lake/packages').symlink_to((parent / '.lake/packages').resolve(strict=True))
    if not (tool_root / 'lean-mcp').samefile(parent / '.tools/lean-mcp'):
        raise ValueError('the snapshot and origin require the same Lean service')
    (project / '.tools').symlink_to(tool_root.resolve(strict=True))
    write_json(project / 'plan.json', dict(root=MODULE, source=identity['head'],
               tree=identity['tree'], files=files))
