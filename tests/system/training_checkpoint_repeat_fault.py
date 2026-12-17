"""Bind the existing 770 KeepSource collector to the selected branch carrier."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import time

from training_checkpoint_repeat_restore import FAULT_INPUT, private_path, require, write_once
from lifecycle_unload_runtime import original_json, original_process, remaining
from training_checkpoint_gate_b import lease


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('trial-output', 'fault-directory', 'physical', 'host', 'host-db', 'collector'):
        parser.add_argument('--' + name, type=Path, required=True)
    for name in ('collector-sha256', 'physical-sha256', 'lease'):
        parser.add_argument('--' + name, required=True)
    parser.add_argument('--timeout', type=int, default=1200)
    args = parser.parse_args(argv)
    require(os.geteuid() == 0 and 0 < args.timeout <= 3600, 'original protected collector and finite deadline required')
    lease(args.lease)
    collector = private_path(args.collector)
    with collector.open('rb') as stream:
        require(hashlib.file_digest(stream, 'sha256').hexdigest() == args.collector_sha256,
                'original protected 770 collector bytes changed')
    output = private_path(args.trial_output, directory=True)
    fault = private_path(args.fault_directory, directory=True)
    deadline = time.monotonic() + args.timeout
    while not (output / FAULT_INPUT).exists():
        time.sleep(min(.05, remaining(deadline)))
    witness = original_json(private_path(output / FAULT_INPUT), 65536)
    physical = original_json(private_path(args.physical), 2 * 1024**2, expected_sha256=args.physical_sha256)
    execution, one = witness['generation_2']['execution'], witness['first_route']
    source, binding = physical['source'], physical['context']['binding']
    require(one['route']['execution'] == execution and execution['generation'] == 2
            and execution['session'] == physical['session']
            and all(source[field] == one['process'][field] for field in ('boot_id', 'pid', 'start_time_ticks'))
            and all(binding[field] == one['carrier'][field] for field in ('sandbox', 'vm', 'generation'))
            and original_process(source), 'collector did not receive the original selected branch carrier')
    # The existing collector only takes the physical subobject from this
    # adapter input. No checkpoint publication or material is created here.
    adapter = fault / 'exact-branch-carrier.json'
    write_once(adapter, dict(source=dict(physical=physical)))
    lease(args.lease)
    worker = witness['worker']
    collect_timeout = min(600, int(remaining(deadline)))
    require(collect_timeout > 0, 'fault collector deadline expired')
    command = [sys.executable, '-I', '-B', str(collector),
               '--checkout', str(Path(__file__).resolve().parents[2]),
               '--directory', str(fault), '--saved-b', str(adapter),
               '--host', str(args.host), '--host-db', str(args.host_db), '--lease', args.lease,
               '--worker-pid', str(worker['pid']), '--worker-start', str(worker['start_ticks']),
               '--timeout', str(collect_timeout)]
    return subprocess.run(command, check=False, timeout=remaining(deadline)).returncode


if __name__ == '__main__':
    raise SystemExit(main())
