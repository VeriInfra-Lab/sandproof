"""Capacity refusal using the original public Gate B Restore call contract."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from inspect import signature
import json
from pathlib import Path
import time

from _gate_a_saved_b import verify_files
from _training_checkpoint_routes import CheckpointRoutes, path_id
from _training_checkpoint_stores import Stores
from lifecycle_unload_runtime import original_json
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario
from tools.system_acceptance import private_path, write_once
from training_checkpoint_gate_b import replay, submit
from training_checkpoint_whole_root import (
    WHOLE_ROOT_SCOPE, connect_error_facts, preserved_c, require, run_restore_slice,
)

RESTORE_PLAN_LIMIT = 1536 * 1024**2
SAVED_BYTES = 1600 * 1024**2
EFFECT_TABLES = (
    "host_checkpoint_material_reader",
    "host_checkpoint_preparation",
    "host_checkpoint_preparation_dispatch",
    "host_checkpoint_restore_fence",
    "host_checkpoint_restore_rollback",
    "host_checkpoint_restore_sdk",
    "host_checkpoint_restore_sdk_route",
    "host_checkpoint_restore_source_retired",
    "host_checkpoint_restore_successor_source",
    "host_checkpoint_restore_branch_fence",
)


def check_call_contract(callback):
    """Check the actual imported objects before registering the bounded slice."""
    require(signature(callback) == signature(run_restore_slice),
            "capacity refusal does not implement the original Gate B Restore call")
    item = object()
    calls = (
        (submit, (item,) * 5, {}),
        (preserved_c, (item,) * 4, {}),
        (replay, (item,) * 4, {}),
        (original_json, (item, 65536), {"expected_sha256": item}),
        (verify_files, (item,) * 2, {"original": True}),
        (CheckpointRoutes.key, (item,) * 2, {}),
        (Stores.center, (item,) * 4, {}),
        (Stores.matching, (item,) * 2, {}),
        (Stores.read_work, (item,) * 5, {}),
        (Stores.host, (item,) * 2, {}),
        (PublicUnloadScenario.query, (item,), {}),
        (PublicUnloadScenario.check_view, (item,) * 3, {}),
        (PublicUnloadScenario.sdk, (item,), {}),
        (PublicUnloadScenario.read_json, (item,) * 3, {"key": item}),
    )
    for function, args, kwargs in calls:
        signature(function).bind(*args, **kwargs)


def record_sdk_failure(report, output, name, key, execution, error):
    receipt = dict(operation=key, execution=execution, observed_at_ns=time.time_ns(),
                   connect=connect_error_facts(error))
    if report is not None:
        report[name] = receipt
    try:
        write_once(output / f"whole-root-restore-{name.removeprefix('sdk_').replace('_', '-')}.json",
                   receipt)
    except (OSError, ValueError):
        pass  # Preserve the original failure and any outer report facts.


def bounded_driver(verified_descriptor, readback_path, readback_sha, readback_revision):
    """Bind the callback to the sealed guest-registry limit before launch."""
    receipt = original_json(private_path(Path(readback_path)), 65536, expected_sha256=readback_sha)
    binding = verified_descriptor["binding"]
    public_revision = f'{binding["template_id"]}-{readback_revision}'
    require(binding["revision"] == receipt["revision"] == readback_revision
            and binding["rootfs"]["sha256"] == receipt["rootfs_sha256"]
            and receipt["restore_disk_bytes"] == RESTORE_PLAN_LIMIT,
            "admitted refusal medium disagrees with sealed guest-registry limit")

    def run(client, sdk, routes, store, bundle, plan, workload, c, expected, physical, output,
            *, whole_root_scope, fault_directory=None, failure_report=None):
        output = private_path(output, directory=True)
        saved = bundle["save"]["result"]["outcome"]["completion"]["checkpoint"]
        adoption = bundle["adoption"]
        require(fault_directory is None and whole_root_scope == saved["scope"] == WHOLE_ROOT_SCOPE
                and saved["template_revision"] == adoption["plan"]["template_revision"] == public_revision
                and adoption["plan"]["scope"] == WHOLE_ROOT_SCOPE,
                "this slice requires physical guest capacity refusal for the exact media")
        adopted_root = Path(adoption["protected_path"])
        verify_files(bundle, adopted_root, original=True)
        total = adoption["adopted_bytes"]
        require(total == SAVED_BYTES and total > receipt["restore_disk_bytes"],
                "original B is not exactly above the guest's declared Restore limit")
        require(physical["context"]["binding"]["generation"] == expected["execution"]["generation"],
                "wrong original C generation")
        checkpoint, manifest = saved["checkpoint"], adoption["manifest_sha256"]
        original_token = client.data_token
        request, view = submit(routes, client, dict(kind="restore", expected=expected, checkpoint=checkpoint),
                               output, "whole-root-restore")
        accepted = original_json(private_path(output / "whole-root-restore-submission.json"), 65536)
        key = routes.key(request)
        require(accepted == dict(key=key, state="accepted", status=202)
                and view["outcome"] == dict(state="failed", reason="restore_failed"),
                "request was not accepted then definitively rejected under the original key")
        redis = store.center(key, request, view)
        [original] = store.matching(key)
        require(not original.get("restore_activation") and not original.get("source_release")
                and any(original["progress"]["disposition"]["evidence"]),
                "Redis refused without evidence or selected/removed the original source")
        host = no_host_effects(store, checkpoint, manifest, key)
        original_view = client.check_view(client.query(), client.current_acceptance)
        require(original_view["phase"] == "running" and original_view["current_version"] == expected["version"],
                "original C version or public route changed")
        try:
            current_sdk = client.sdk()
        except Exception as error:
            record_sdk_failure(failure_report, output, "sdk_connect_failure", key, expected["execution"], error)
            raise
        require(current_sdk._envd_access_token == original_token,
                "original C credential changed")
        try:
            continued = preserved_c(sdk, plan, workload, c)
        except Exception as error:
            record_sdk_failure(failure_report, output, "sdk_continuity_failure", key, expected["execution"], error)
            raise
        require(continued["system"] == c["system"], "original C system and package witness changed")
        replay(routes, client, request, view)
        no_host_effects(store, checkpoint, manifest, key)
        require(client.read_json("GET", PREFIX + "/checkpoints/" + path_id(checkpoint),
                                 key=client.owner_key) == saved,
                "original B public identity changed")
        verify_files(bundle, adopted_root, original=True)
        write_once(output / "source-c-continued.json", continued)
        write_once(output / "whole-root-restore-result.json", dict(
            operation=key, redis=redis, host=host, verified_guest_limit=receipt,
            guest_limit_readback_sha256=readback_sha, original_sdk_steps=[20, 21],
            original_b_preserved=True, material_bytes=total, original_c_continued=True,
        ))

    check_call_contract(run)
    return run


def no_host_effects(store, checkpoint, manifest, operation):
    store.read_work(checkpoint, manifest, operation, 0)

    def examine(db):
        counts = {}
        for table in EFFECT_TABLES:
            [by_parts] = db.execute(
                f"""SELECT count(*) FROM {table}
                    WHERE json_extract(CAST(operation AS TEXT), '$.deployment')=?
                      AND json_extract(CAST(operation AS TEXT), '$.owner')=?
                      AND json_extract(CAST(operation AS TEXT), '$.window')=?
                      AND json_extract(CAST(operation AS TEXT), '$.sequence')=?""",
                (operation["deployment"], operation["owner"], operation["window"], operation["sequence"]),
            ).fetchone()
            require(by_parts == 0, f"original preflight refusal left host work in {table}")
            counts[table] = by_parts
        return counts

    return store.host(examine)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inspect", required=True, action="store_true")
    parser.add_argument("--descriptor", required=True, type=Path)
    parser.add_argument("--readback", required=True, type=Path)
    parser.add_argument("--readback-sha256", required=True)
    parser.add_argument("--revision", required=True)
    args = parser.parse_args(argv)
    descriptor = original_json(private_path(args.descriptor), 65536)
    callback = bounded_driver(descriptor, args.readback, args.readback_sha256, args.revision)
    signature(callback).bind(*(object() for _ in range(11)), whole_root_scope=WHOLE_ROOT_SCOPE,
                             fault_directory=None, failure_report={})
    print(json.dumps(dict(callback_signature=str(signature(callback)), revision=args.revision,
                          restore_disk_bytes=RESTORE_PLAN_LIMIT, saved_bytes=SAVED_BYTES)))


if __name__ == "__main__":
    main()
