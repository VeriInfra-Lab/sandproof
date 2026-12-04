"""Assemble only the dedicated standard whole-root repeat Restore trial media."""
import argparse
import hashlib
import json
from pathlib import Path
import sys
import zipfile

from tools import build_workspace_product_guest as stock

NORMAL = 'stable-memcg-repeat-restore-v1'
FAULT = 'stable-memcg-repeat-keep2-v1'
QUALIFIER = 'tools/hot_fanout/qualification_restore_fault.py'
SELECTOR = 'tools/hot_fanout/repeat_restore_qualification.py'
ANCHOR = 'logging.basicConfig(level=logging.INFO)\n'
HOOK = ('from tools.hot_fanout.repeat_restore_qualification import install_boot_hook\n'
        'install_boot_hook()\n')
MIB = 1024**2


def qualification_archive(write_stock, output, entrypoint, qualifier):
    if entrypoint.count(ANCHOR) != 1 or 'whole_vm=True' in entrypoint:
        raise ValueError('expected the exact standard B-only launcher')
    write_stock(output, entrypoint=entrypoint.replace(ANCHOR, ANCHOR + HOOK, 1))
    with zipfile.ZipFile(output, 'a') as archive:
        for name, data in ((QUALIFIER, qualifier), (SELECTOR, Path(__file__).with_name('hot_fanout')
                                                   .joinpath('repeat_restore_qualification.py').read_bytes())):
            if name in archive.namelist():
                raise ValueError('stock archive already contains fault qualification')
            archive.writestr(zipfile.ZipInfo(name), data)


def main(argv=None):
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument('--repeat-candidate-mib', type=int, required=True)
    parser.add_argument('--repeat-pool-mib', type=int, required=True)
    parser.add_argument('--repeat-fault-source', type=Path)
    parser.add_argument('--repeat-fault-source-sha256')
    own, original = parser.parse_known_args(argv)
    if not (128 <= own.repeat_candidate_mib <= 1024
            and 2 * own.repeat_candidate_mib < own.repeat_pool_mib
            and own.repeat_pool_mib % 64 == 0
            and bool(own.repeat_fault_source) == bool(own.repeat_fault_source_sha256)):
        parser.error('exact bounded candidate/pool limits and optional paired fault source required')
    qualifier = None
    if own.repeat_fault_source is not None:
        qualifier = own.repeat_fault_source.read_bytes()
        if (not 0 < len(qualifier) <= 65536
                or hashlib.sha256(qualifier).hexdigest() != own.repeat_fault_source_sha256):
            parser.error('original separately sealed qualification source digest differs')

    build, payload, isolated = stock.build, stock._payload, stock._isolated_gate_a

    def protected_profile(*args, **kwargs):
        result = isolated(*args, **kwargs)
        [profile] = [source for source, destination, _ in result if destination.endswith('/workspace.json')]
        value = json.loads(profile.read_bytes())
        value['restore_resources'].update(pool_memory_bytes=own.repeat_pool_mib * MIB,
                                          candidate_memory_bytes=own.repeat_candidate_mib * MIB)
        profile.write_text(json.dumps(value, indent=2) + '\n')
        return result

    def build_trial(args):
        revision = NORMAL if qualifier is None else FAULT
        if ((args.template_id, args.revision) != ('wholecheckpoint', revision)
                or not args.isolated_bc or not args.isolated_whole_root
                or not args.isolated_restore_resources or args.isolated_whole_vm
                or own.repeat_pool_mib >= args.memory_mib):
            raise ValueError('protected B-only repeat Restore trial and guest memory bound required')
        return build(args)

    def fault_payload(output, *, entrypoint):
        qualification_archive(payload, output, entrypoint, qualifier)

    stock.build, stock._isolated_gate_a = build_trial, protected_profile
    if qualifier is not None:
        stock._payload = fault_payload
    old_argv = sys.argv
    try:
        sys.argv = [old_argv[0], *original]
        return stock.main()
    finally:
        sys.argv = old_argv
        stock.build, stock._payload, stock._isolated_gate_a = build, payload, isolated


if __name__ == '__main__':
    main()
