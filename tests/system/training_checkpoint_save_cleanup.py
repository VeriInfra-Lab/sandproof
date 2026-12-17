"""Destroy the original VM while its failed Save is waiting for guest cleanup."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

import errno
from hashlib import sha256
import json
from pathlib import Path
import time

from _gate_a_save_exit import destroy_after_host_cleanup, observe_host_only
from _hot_fanout_config import (
    WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION, WHOLE_ROOT_SCOPE, WHOLE_ROOT_TEMPLATE_ID,
)
from _training_checkpoint_routes import original_running, path_id
from lifecycle_unload_runtime import checked_file, original_json, remaining
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario
from tools.system_acceptance import private_path, write_once
from training_checkpoint_acceptance import require
from training_checkpoint_gate_b import lease
from training_checkpoint_whole_root import prepare_c

POINT = "material.host-output-space"


def wait_receipt(directory, name, deadline, lease_id):
    path = directory / name
    while not path.exists():
        lease(lease_id)
        time.sleep(min(.05, remaining(deadline)))
    lease(lease_id)
    return original_json(private_path(path), 65536)


def material_failure_rows(conn, key, request):
    operation = json.dumps(key, separators=(",", ":")).encode()
    intent, = conn.execute("SELECT intent FROM host_checkpoint_capture WHERE operation=?", (operation,)).fetchone()
    checkpoint, digest, manifest = conn.execute(
        "SELECT checkpoint,digest,plan FROM host_checkpoint_material_failed WHERE operation=?", (operation,)
    ).fetchone()
    staging, source = conn.execute(
        "SELECT staging,source FROM host_checkpoint_capture_release WHERE operation=?", (operation,)
    ).fetchone()
    parsed = json.loads(intent)
    plan = json.loads(manifest)
    require(parsed["request"] == request and parsed["operation"] == key
            and digest == sha256(manifest).digest() and plan["checkpoint"] == checkpoint
            and plan["operation"] == key and bytes(plan["accepted_request"]) == intent
            and all(len(value) == 32 and any(value) for value in (staging, source))
            and conn.execute("SELECT 1 FROM host_checkpoint_material WHERE operation=?",
                             (operation,)).fetchone() is None,
            "original host failure lacks its exact manifest, release, or material retirement")
    return dict(checkpoint=checkpoint, manifest_sha256=digest.hex(),
                staging_retired=staging.hex(), source_continues=source.hex())


def native_failure(directory, intent, deadline, lease_id):
    key = intent["key"]
    native = wait_receipt(directory, "hit.json", deadline, lease_id)
    raw_path = private_path(directory / "native-output-space.log")
    raw = checked_file(raw_path, 65536)
    observed = original_json(raw_path, 65536, expected_sha256=bytes(raw["sha256"]).hex())
    require(set(native) == {*intent, "native_errno", "hits", "manifest_sha256", "raw_sha256"}
            and all(native[name] == value for name, value in intent.items())
            and type(native["native_errno"]) is int and native["native_errno"] in {errno.ENOSPC, errno.EDQUOT}
            and type(native["hits"]) is int and native["hits"] == 1
            and native["raw_sha256"] == bytes(raw["sha256"]).hex()
            and observed == dict(kind="checkpoint-acceptance-host-space", key=key,
                                 native_errno=native["native_errno"],
                                 manifest=list(bytes.fromhex(native["manifest_sha256"]))),
            "missing native host-space hit on the same failed plan")
    require(wait_receipt(directory, "disarmed.json", deadline, lease_id) == intent,
            "original isolated fault control still active")
    return native


def exercise_save_cleanup_exit(runtime, deadline, report, directory):
    from training_checkpoint_gate_a import adoption, save_parent

    revision = f"{WHOLE_ROOT_TEMPLATE_ID}-{WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION}"
    require(runtime.whole_root_packages is not None and runtime.args.cold_fork
            and runtime.material_binding["revision"] == revision,
            "approved independent whole-root Save cleanup deployment required")
    root = private_path(Path(runtime.scope_profile["root"]), directory=True)
    directory = private_path(directory, directory=True)
    require(directory == root.parent / "save-cleanup-fault" and not any(directory.iterdir()),
            "unused original material-root fault sibling required")
    report["identity"] = runtime.measurement_identity()
    report["template_registration"] = runtime.template_registration
    client = PublicUnloadScenario(runtime.services.sdk_url, runtime.owner_key, runtime.foreign_key,
                                  runtime.services.center_config["deployment_id"], deadline)
    saved = save_parent(runtime, client, runtime.create_parameters(), runtime.root, deadline, report)
    report["phase"] = "save-cleanup-source-C"
    c = prepare_c(saved.source_sdk, runtime.whole_root_packages, saved.workload, saved.root_b)
    write_once(runtime.root / "save-cleanup-original-c.json", c)
    client.sequence += 1
    request = saved.routes.request(client.sequence, dict(kind="checkpoint", retention_ms=None,
        expected=dict(execution=saved.expected["execution"], version=original_running(client)["current_version"])))
    key = saved.routes.key(request)
    root_id = root.stat()
    intent = dict(key=key, point=POINT, material_root=str(root),
                  device=root_id.st_dev, inode=root_id.st_ino)
    write_once(directory / "hold-guest-cleanup.json", intent)
    write_once(directory / "intent.json", intent)
    report["phase"] = "save-cleanup-arm"
    lease_id = runtime.lease.identity
    require(wait_receipt(directory, "armed.json", deadline, lease_id) == intent,
            "actuator armed a different original Save or material inode")
    accepted = saved.routes.submit(request)
    require(accepted == {"operation": key}, "public Save accepted a different key")
    write_once(runtime.root / "save-cleanup-accepted.json", accepted)
    report["phase"] = "save-cleanup-host-only"
    pending = observe_host_only(client, saved.routes, saved.store, request, key, deadline)
    native = native_failure(directory, intent, deadline, lease_id)
    terminal, redis, exit_witness = destroy_after_host_cleanup(
        runtime, saved, root, request, key, pending, native["manifest_sha256"], deadline, report)
    archived = exit_witness["sqlite"]
    require(saved.routes.submit(request) == {"operation": key} and saved.routes.wait(request) == terminal,
            "original failed Save replay changed")
    b_result = saved.routes.wait(saved.bundle["save"]["request"])
    b_path = PREFIX + "/checkpoints/" + path_id(saved.checkpoint["checkpoint"])
    require(b_result == saved.bundle["save"]["result"]
            and client.read_json("GET", b_path, key=client.owner_key) == saved.checkpoint,
            "prior successful Save is no longer readable")
    prior = saved.store.host(lambda conn: adoption(conn, root, saved.key, saved.bundle["save"]["request"],
        saved.checkpoint, dict(runtime.material_binding, storage_bytes=runtime.scope_profile["storage_bytes"]),
        export_plan=True))
    require(prior == saved.adopted, "prior B manifest or material changed during failure")
    require(runtime.role_configuration_facts() == runtime.configs and root.stat().st_dev == root_id.st_dev
            and root.stat().st_ino == root_id.st_ino,
            "protected role configuration or material inode changed during the fault")
    witness = dict(operation=key, native=native, terminal=terminal, sqlite=archived,
                   redis=redis, prior_B=prior["manifest_sha256"])
    failed_path = PREFIX + "/checkpoints/" + path_id(archived["checkpoint"])
    require(client.call("GET", failed_path, key=client.owner_key)[0] == 404,
            "failed Save became a published checkpoint")
    witness.update(exit=exit_witness, failed_checkpoint_status=404)
    write_once(runtime.root / "save-cleanup-physical-witness.json", witness)
    report["settlement"] = runtime.settlement_evidence(deadline)
    runtime.physical_complete = True
    report.update(scope=WHOLE_ROOT_SCOPE, phase="complete", complete=True,
                  save_cleanup="save-cleanup-physical-witness.json")
