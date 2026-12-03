"""Check the refound execution binding and the policies of the request returned by work."""
import argparse
import json
import os
from pathlib import Path
import sys

from comparison import HERE, ROOT, STAGE, source
from policy_clone import source as clone_source
from return_comparison import source as comparison_source

sys.path[:0] = [str(HERE.parent), str(HERE.parent / 'continued-row-validation')]
from check_revision_pair import checked_capture, git, source_identity
from prepare import checked, sha
from revision_capture import configuration
from check_row import leaf, common_files, modules, read

PROOF = 'WorkResult'


def check(base, revision, row, tools, packages, mcp, out, comparison=None):
    head = git('rev-parse', 'HEAD').decode().strip()
    if git('status', '--porcelain', '-z'):
        raise ValueError('expected a clean candidate checkout')
    identity = source_identity(head, head)
    plan = json.loads((revision / 'plan.json').read_bytes())
    if (plan['source_commit'], plan['source_tree']) != (head, identity['tree']):
        raise ValueError('revision project belongs to another candidate')
    parent = json.loads((STAGE / 'unload-startup-source/capture-profile.json').read_bytes())['parent']
    target = json.loads((ROOT / 'verification/foundations-environment.json').read_bytes())['target']
    base_input = checked_capture(base, identity, configuration(parent, 'base-revision'), target, 'base-revision')
    receipt, _, _ = read(row, 'original', tools)
    if (receipt['source'], receipt['archive']) != (head, identity['source_archive_sha256']):
        raise ValueError('different source archives for base_snapshot and work')

    inventory = json.loads((HERE / 'inputs.json').read_bytes())
    files = {}
    for name, digest in inventory['base'].items():
        if plan['modules'][name]['sha256'] != digest:
            raise ValueError('different admitted revision module: ' + name)
        files[name] = checked(revision, name, digest)
    if files['NativeSandboxOrigin.lean'] != (HERE.parent / 'revision-call/NativeSandboxOrigin.lean.in').read_bytes():
        raise ValueError('different source of the refind theorem')
    selection = common_files() | modules(row, receipt['generated'])
    selection['RowValidationSpec.lean'] = (HERE.parent / 'continued-row-validation/RowValidationSpec.lean.in').read_bytes()
    for name, digest in inventory['row'].items():
        data = selection[name]
        if sha(data) != digest or files.setdefault(name, data) != data:
            raise ValueError('different work reader module: ' + name)

    checked(ROOT, str((STAGE / 'source-work-match/inventory.json').relative_to(ROOT)), inventory['provider_inventory'])
    comparator = source(checked)
    if sha(comparator) != inventory['comparison']:
        raise ValueError('different materialized source of the binding comparison')
    files['RefoundLocalComparison.lean'] = comparator
    policy = inventory['policy_clone']
    cloning = clone_source(checked, policy['inventory'])
    if sha(cloning) != policy['module']:
        raise ValueError('different materialized network policy clone or its proof')
    files['RefoundPolicyClone.lean'] = cloning
    foundation = 'SandboxModel/Foundations/Cloning.lean'
    files[foundation] = checked(ROOT, foundation, policy['foundation'])
    out.mkdir(mode=0o700)
    commands = []
    if comparison is None:
        import caller_capture
        comparison = out / 'comparison'
        commands = caller_capture.capture(comparison, tools)['commands']
    providers = inventory['return_comparison']
    page, comparison_ir = comparison_source(comparison, checked, providers, head, receipt['archive'])
    if sha(page) != providers['module']:
        raise ValueError('different materialized receipt or VM comparison')
    files['WorkReturnComparators.lean'] = page
    for name in ('WorkOutcomes', PROOF):
        files[name + '.lean'] = (HERE.parent / 'continued-work-outcomes' / (name + '.lean.in')).read_bytes()
    for name in ('RefoundWorkKey', 'RefoundRequestPolicy', 'ReturnedWorkIdentity'):
        files[name + '.lean'] = (HERE / (name + '.lean.in')).read_bytes()
    project = out / 'project'
    expected = leaf.write_project(project, files, PROOF, 'refound-work-key', packages, mcp)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    actual = leaf.check(project, 'refound-work-key', expected, out / 'physical', root=PROOF)
    physical = json.loads((out / 'physical/checked.json').read_bytes())
    leaf.write_json(out / 'result.json', dict(complete=True, source=head, archive=receipt['archive'],
                    base_ir=base_input['ir_sha256'], work_ir=receipt['ir'], actual=actual,
                    comparison_ir=comparison_ir, commands=commands + physical['commands'], ning_acceptance=False))


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ('base', 'revision', 'row', 'tools', 'packages', 'lean-mcp', 'output'):
        cli.add_argument('--' + name, required=True, type=Path)
    cli.add_argument('--comparison', type=Path, help='admitted CaptureCaller output from the same archive')
    args = cli.parse_args()
    os.umask(0o077)
    check(*(p.resolve(strict=True) for p in (args.base, args.revision, args.row, args.tools, args.packages,
                                             args.lean_mcp)), args.output.resolve(),
          args.comparison.resolve(strict=True) if args.comparison else None)
