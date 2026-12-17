"""Independently bind failed Save settlement to the original physical exit."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

from contextlib import ExitStack
from hashlib import sha256
import json
import os
from pathlib import Path
import stat
import time

from _training_checkpoint_routes import original_running
from lifecycle_unload_runtime import open_original_candidate_pidfd, original_json, original_process, pidfd_exited, remaining
from tools.runtime_create_recovery import LIFECYCLE_PROTOCOL_VERSION
from training_checkpoint_acceptance import require


def wire(value):
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode()


def digest(value):
    return list(sha256(wire(value)).digest())


def exit_rows(conn, key, request, source, slot, *, released):
    operation = wire(key)
    row = conn.execute(
        "SELECT c.intent, f.checkpoint, f.digest, f.plan, e.dispatch, e.backing, e.released "
        "FROM host_checkpoint_capture c JOIN host_checkpoint_material_failed f USING(operation) "
        "JOIN host_checkpoint_save_exit e USING(operation) WHERE c.operation=?", (operation,),
    ).fetchone()
    require(row is not None, "same failed Save lacks its original registered host exit binding")
    raw_intent, checkpoint, manifest, raw_plan, raw_dispatch, raw_backing, phase = row
    intent, plan, dispatch, backing = map(json.loads, (raw_intent, raw_plan, raw_dispatch, raw_backing))
    require(intent["request"] == request and intent["operation"] == key
            and plan["operation"] == key and plan["checkpoint"] == checkpoint
            and sha256(raw_plan).digest() == manifest
            and bytes(plan["accepted_request"]) == raw_intent
            and dispatch["intent"] == intent and backing["slot"] == slot
            and backing["source"] == {name: source[name] for name in ("pid", "start_time_ticks", "boot_id")}
            and len(backing["backing"]) == 32 and any(backing["backing"])
            and wire(dispatch) == raw_dispatch and wire(backing) == raw_backing
            and phase == int(released)
            and conn.execute("SELECT 1 FROM host_checkpoint_capture_release WHERE operation=?",
                             (operation,)).fetchone() is None
            and conn.execute("SELECT 1 FROM host_checkpoint_material WHERE operation=? OR checkpoint=?",
                             (operation, checkpoint)).fetchone() is None,
            "original release phase, source or failed material record differs")
    manifest_digest = list(manifest)
    cleanup = dict(intent=intent, manifest=manifest_digest,
                   host_cleanup=digest(("checkpoint-host-space-cleanup-v1", intent, manifest_digest)),
                   guest=None)
    return dict(checkpoint=checkpoint, dispatch=dispatch, backing=backing, cleanup=cleanup,
                manifest_sha256=manifest.hex())


def terminal_disposition(rows):
    dispatch, backing, cleanup = (rows[name] for name in ("dispatch", "backing", "cleanup"))
    def fact(domain):
        return digest((domain, dispatch, backing, cleanup))
    receipt = dict(intent=dispatch["intent"], parent=dispatch["parent"],
                   source_exit=fact("checkpoint-host-save-source-exit-v1"),
                   storage_released=fact("checkpoint-host-save-storage-released-v1"),
                   staging_retired=fact("checkpoint-host-save-staging-retired-v1"),
                   prior_host_cleanup=cleanup)
    return dict(kind="cleaned", reason="target_ended",
                evidence=digest(("save-source-exit-closure-v1", receipt)))


def original_save_parent(record, request, key, original_acceptance):
    plan, progress = record["plan"], record["progress"]
    require(plan["operation"] == key and plan["request"] == request,
            "original Redis Save plan changed")
    anchor = progress.get("exit_anchor")
    require(type(anchor) is dict and set(anchor) == {"parent"},
            "original Redis Save must retain only the initially claimed parent before Destroy")
    parent = anchor["parent"]
    execution = request["action"]["expected"]["execution"]
    require(set(parent) == {"protocol_version", "center", "node", "session", "operation",
                            "accepted_version", "incarnation"}
            and type(parent["protocol_version"]) is int
            and parent["protocol_version"] == LIFECYCLE_PROTOCOL_VERSION
            and parent["operation"] == original_acceptance["key"]
            and parent["session"] == original_acceptance["session"] == execution["session"]
            and execution["target"] == dict(kind="original", session=parent["session"])
            and parent["incarnation"] == execution["incarnation"]
            and parent["accepted_version"] == original_acceptance["accepted_version"] == plan["lifecycle_version"]
            == request["action"]["expected"]["version"]
            and parent["node"] == plan["host"],
            "original Redis Save retained a different lifecycle identity")
    return parent


def observe_host_only(client, routes, store, request, key, deadline):
    claimed = None
    original_acceptance = client.current_acceptance
    while True:
        view = client.read_json("GET", routes.query_path(request), key=client.owner_key)
        require(view["operation"] == key, "pre-exit query changed original Save identity")
        state = view["outcome"]["state"]
        require(state in ("pending", "reconciling", "cleaning_up"), "failed Save completed before original VM exit")
        [record] = store.matching(key)
        progress = record["progress"]
        durable = progress["state"]
        require(durable != "finished", "Redis completed failed Save before original VM exit")
        require(durable in ("queued", "claimed", "save_cleaning_up"),
                "unknown original Redis Save progress before exit")
        if durable != "queued":
            parent = original_save_parent(record, request, key, original_acceptance)
            require(claimed is None or claimed["exit_anchor"]["parent"] == parent,
                    "host cleanup changed the originally claimed Save parent")
            if durable == "claimed":
                claimed = progress
        if state == "cleaning_up" and durable == "save_cleaning_up":
            return view, record, claimed
        time.sleep(min(.05, remaining(deadline)))


def destroy_after_host_cleanup(runtime, saved, root, request, key, pending, manifest_pin, deadline, report):
    client, routes, store = saved.client, saved.routes, saved.store
    source, slot = (saved.physical[name] for name in ("source", "context"))
    view, record, claimed = pending
    before = store.host(lambda conn: exit_rows(conn, key, request, source, slot, released=False))
    parent = original_save_parent(record, request, key, client.current_acceptance)
    cleanup = before["cleanup"]
    require(before["manifest_sha256"] == manifest_pin
            and parent == before["dispatch"]["parent"]
            and record["progress"]["evidence"] == digest(("save-host-cleanup", cleanup["intent"],
                                                          cleanup["manifest"], cleanup["host_cleanup"])),
            "Redis host-only state differs from the original durable failure")
    retained = "adopted-" + saved.adopted["manifest_sha256"]
    require({item.name for item in root.iterdir()} == {retained}, "failed host staging or unexpected material remains")

    native = runtime.services.native_pools[0]
    claim = Path(native["chroot_base"]) / ".claims" / source["resource_id"]
    backing_path = claim / "save-backing.json"
    backing = original_json(backing_path, 8192,
                            expected_sha256=bytes(before["backing"]["backing"]).hex())
    require(backing["source"] == before["backing"]["source"], "private backing names a different VMM")
    disk = Path("/proc") / str(source["pid"]) / "root/rootfs.ext4"
    with ExitStack() as close:
        pidfd = open_original_candidate_pidfd(source)
        close.callback(os.close, pidfd)
        fd = os.open(disk, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        close.callback(os.close, fd)
        disk_stat = os.fstat(fd)
        require(stat.S_ISREG(disk_stat.st_mode) and disk_stat.st_nlink == 1
                and (disk_stat.st_dev, disk_stat.st_ino) == (backing["disk"]["device"], backing["disk"]["inode"])
                and original_process(source, pidfd=pidfd) and not pidfd_exited(pidfd),
                "original live VMM and single-link private disk are required before Destroy")
        report["phase"] = "save-cleanup-destroy"
        accepted = client.destroy(original_running(client))
        cleaned = client.wait_cleaned()
        require(pidfd_exited(pidfd) and not original_process(source, pidfd=pidfd) and os.fstat(fd).st_nlink == 0,
                "original Destroy lacks positive VMM exit or exact open disk unlink")
    health = runtime.destroy_evidence(client.session, deadline)

    report["phase"] = "save-cleanup-target-ended"
    terminal = routes.wait(request)
    require(terminal["outcome"] == dict(state="failed", reason="target_ended"),
            "original failed Save did not settle using physical source exit")
    after = store.host(lambda conn: exit_rows(conn, key, request, source, slot, released=True))
    require(after == before, "original SQLite failure or backing changed across release")
    redis = store.center(key, request, terminal)
    records = store.matching(key)
    require(len(records) == 1 and records[0]["progress"]["disposition"] == terminal_disposition(after),
            "committed Redis terminal lacks the exact SQLite-based host exit Observe")
    [prior] = store.matching(saved.key)
    require(prior["progress"]["disposition"]["kind"] == "adopted"
            and prior["plan"]["allocation"]["storage_bytes"] == record["plan"]["allocation"]["storage_bytes"]
            and before["checkpoint"] != saved.checkpoint["checkpoint"],
            "original upper charge did not settle independently of retained B")
    return terminal, redis, dict(sqlite=after, before=view, claimed=claimed,
                                 host_only_progress=record["progress"], destroy=accepted, cleaned=cleaned,
                                 physical=health, original_pidfd_exited=True, opened_disk_unlinked=True)
