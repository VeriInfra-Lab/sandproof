"""Arm one exact historical Fork fault for its owning acceptance supervisor."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

import argparse
import errno
import re
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
from secrets import token_hex
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from lifecycle_unload_runtime import checked_file, original_json, original_process, remaining
from tools.system_acceptance import private_path, write_once
from training_checkpoint_acceptance import CASES, operation_key, require
from training_checkpoint_gate_b import lease
from _hot_fanout_config import WHOLE_ROOT_SCOPE

POINT = CASES["fork-partial-start"].fault


def arm(directory, expected, lease_id, deadline):
    require(os.geteuid() == 0, "original root supervisor required")
    directory = private_path(directory, directory=True)
    require(directory.name == "historical-fork-fault" and directory.stat().st_mode & 0o777 == 0o700,
            "exact host material sibling fault directory required")
    operation_key(expected)
    witness = {"key": expected, "point": POINT}
    while True:
        remaining(deadline)
        lease(lease_id)
        try:
            intent = original_json(private_path(directory / "intent.json"), 65536)
        except FileNotFoundError:
            time.sleep(min(.05, remaining(deadline)))
            continue
        require(intent == witness, "different original operation or barrier")
        lease(lease_id)
        write_once(directory / "armed.json", witness)
        return


def verify_training_pause_refused(client, physical, output):
    """Run before any Fork on the trained template in its own isolated trial."""
    running = client.query()
    client.check_view(running, client.current_acceptance)
    require(running["phase"] == "running" and original_process(physical),
            "exact original training source must be running")
    client.sequence += 1
    request = {"window": client.window, "sequence": client.sequence,
               "expected_version": running["current_version"]}
    status, _ = client.call("POST", client.path() + "/unload",
                            key=client.owner_key, body=request)
    require(status == 409 and client.query() == running and original_process(physical),
            "ordinary Unload changed or accepted the protected training source")
    witness = {"request": request, "status": status, "phase": running["phase"],
               "source_unchanged": True}
    write_once(output, witness)
    return witness


def run_whole_root_fault(runtime, client, routes, store, bundle, output, deadline, fault_directory):
    """Call from the protected Gate B stage after the original physical Destroy."""
    from _retained_fork_acceptance import partial_cold

    checkpoint = bundle["save"]["result"]["outcome"]["completion"]["checkpoint"]
    require(checkpoint["scope"] == WHOLE_ROOT_SCOPE
            and bundle["adoption"]["plan"]["template_revision"] ==
                "wholecheckpoint-stable-memcg-b-only-v7-fork-fault-v1"
            and not original_process(bundle["source"]["physical"]["source"]),
            "protected whole-root fault B and confirmed original parent exit required")
    fault_directory = private_path(fault_directory, directory=True)
    material_root = Path(runtime.services.host_configs[0]["checkpoint_save"]["root"])
    require(fault_directory == material_root.parent / "historical-fork-fault"
            and not any(fault_directory.iterdir()), "unused original host fault sibling required")
    request = routes.request(client.sequence + 1, {
        "kind": "fork", "source": {"kind": "checkpoint", "checkpoint": checkpoint["checkpoint"]},
        "count": 4,
    })
    expected = routes.key(request)
    digest = bytes(bundle["whole_root_material"]["writer_runtime"]).hex()
    with ThreadPoolExecutor(max_workers=1) as worker:
        armer = worker.submit(arm, fault_directory, expected, runtime.lease.identity,
                              min(deadline, time.monotonic() + 30))
        result = partial_cold(runtime, client, routes, store, bundle, output, deadline, fault_directory,
                              ordinal=2, count=4, runtime_digest=digest)
        armer.result(timeout=remaining(deadline))
    return result


def verify_producer_receipts(directory, partial):
    """Read the host's original listener, failure and four Discard receipts."""
    def receipt(name):
        return original_json(directory/f'{name}.json', 65536)

    hit, during, cleanup = receipt('hit'), receipt('during'), receipt('cleanup')
    first = receipt('first-listener')
    raw = bytes(checked_file(directory/'producer.json', 65536)['sha256']).hex()
    producer = original_json(directory/'producer.json', 65536, expected_sha256=raw)
    require(hit == partial['hit'] and cleanup == partial['cleanup']
            and hit['raw_sha256'] == raw and producer['during'] == during
            and producer['first'] == first and producer['failed_ordinal'] == 1
            and producer['native_errno'] == errno.ECANCELED
            and hit['key'] == during['key'] == cleanup['key'] == partial['operation']
            and cleanup['checkpoint'] == during['checkpoint']
            and cleanup['branches'] == during['branches']
            and len(set(during['branches'])) == 4 and cleanup['started'] == cleanup['cleaned'] == 1,
            'original host producer names another operation, ordinal or cleanup')
    started, failed = first['original'], producer['failed_original']
    require(started['ordinal'] == 0 and failed['ordinal'] == 1
            and started['count'] == failed['count'] == 4
            and started['batch_id'] == failed['batch_id'] and started['port'] != failed['port']
            and all(type(first['listener'][key]) is int and first['listener'][key] > 0
                    for key in ('pid', 'start_ticks', 'pid_namespace')),
            'first native listener or attempted second candidate missing')
    discards = [receipt(f'discard-{ordinal}') for ordinal in range(4)]
    plans = [row['plan'] for row in discards]
    require(plans[:2] == [started['plan'], failed['plan']]
            and all(plan not in plans[:index] for index, plan in enumerate(plans))
            and all(re.fullmatch(r'[a-f0-9]{64}', checksum) for checksum in
                    [first['reply_sha256'], producer['failed_reply_sha256'],
                     *(item['reply_sha256'] for item in discards)]),
            'guest replies did not settle all four original candidate plans')
    return dict(operation=partial['operation'], checkpoint=during['checkpoint'],
                producer_sha256=raw, first=first, failed=dict(ordinal=1, errno=errno.ECANCELED,
                reply_sha256=producer['failed_reply_sha256']), discards=discards)


def exercise_whole_root_fault(runtime, output, deadline, report, *, fault_directory):
    """Run the separate physical fault case in an already initialized fault deployment."""
    from lifecycle_unload_scenario import PublicUnloadScenario
    from training_checkpoint_gate_a import retire_parent, save_parent

    output = private_path(output, directory=True)
    center = runtime.services.center_config
    require(runtime.whole_root_packages is not None and runtime.args.cold_fork
            and not runtime.args.gate_b_live_restore, "standard whole-root cold Fork is required")
    require(center["checkpoint_save"]["historical_fork"]["trust_domain"] == WHOLE_ROOT_SCOPE,
            "fault trial requires the original whole-root matrix trust domain")
    report["identity"] = runtime.measurement_identity()
    report["identity"].update(workload="original registered whole-root fault B via E2B SDK",
                              gate_a_profile_sha256=runtime.args.save_profile_sha256,
                              hot_receipt_sha256=runtime.args.hot_receipt_sha256)
    report["template_registration"] = runtime.template_registration
    client = PublicUnloadScenario(runtime.services.sdk_url, runtime.owner_key, runtime.foreign_key,
                                  center["deployment_id"], deadline)
    parameters = center["checkpoint_save"]["historical_fork"]["cold_create"]
    saved = save_parent(runtime, client, parameters, output, deadline, report,
                        home_content=f"v7-{token_hex(16)}")
    verify_training_pause_refused(client, saved.physical["source"], output / "pause-refused.json")
    retire_parent(runtime, saved, deadline, report)
    report["phase"] = "partial-fork"
    report["settlement"] = run_whole_root_fault(
        runtime, client, saved.routes, saved.store, saved.bundle, output, deadline, fault_directory)
    partial = original_json(output/'partial-result.json', 65536)
    witness = verify_producer_receipts(fault_directory, partial)
    write_once(output/'physical-fault-witness.json', witness)
    report['physical_fault_witness'] = 'physical-fault-witness.json'
    runtime.physical_complete = True
    report.update(saved_material_retained=True, phase="complete", complete=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--expected", type=Path, required=True)
    parser.add_argument("--expected-sha256", required=True)
    parser.add_argument("--lease", required=True)
    parser.add_argument("--timeout", type=float, default=30)
    args = parser.parse_args()
    require(1 <= args.timeout <= 60, "one bounded supervisor arm interval required")
    path = private_path(args.expected)
    expected = original_json(path, 65536, expected_sha256=args.expected_sha256)
    arm(args.directory, expected, args.lease, time.monotonic() + args.timeout)


if __name__ == "__main__":
    main()
