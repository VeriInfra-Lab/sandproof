"""Protected CLI operations for the single-deployment carrier acceptance."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

from copy import deepcopy
from hashlib import sha256
import json
import os
from pathlib import Path
import stat
import subprocess

from _center_host_services import role_facts, write_role
from _hot_fanout_config import WHOLE_ROOT_SCOPE
from lifecycle_unload_runtime import remaining
from tools import service_cgroup
from tools.check_kvm_host import trusted_path
from tools.single_host_storage import mount_info, quota_mount
from tools.system_acceptance import write_once
from tools.xfs_project_quota import capture, project_hard_limit
from training_checkpoint_acceptance import require


def single_carrier_configs(center, host):
    """Render the original provisioning with only the v6 logical registration."""
    center, host = deepcopy(center), deepcopy(host)
    save = center["checkpoint_save"]
    old = save["revision"]
    history = save["historical_fork"]
    resources = history["cold_create"]
    [future] = history["retained_cold_creates"]
    require(save["scope"] == WHOLE_ROOT_SCOPE and resources["template_revision"] == old
            and future["template_revision"] != old and len(center["nodes"]) == 1,
            "an original whole-root writer and one exact future carrier required")
    node = center["nodes"][0]["registration"]
    require(node["identity"] == host["inbox"]["node"]
            and not any(row["revision"] == old for row in node["templates"]),
            "retirement requires the original dynamically cached carrier")
    catalog = center["templates"]["templates"]
    [descriptor] = [row for row in catalog if row["template_id"] + "-" + row["revision"] == old]
    require(len(catalog) == 2, "no unrelated templates may be removed by single-carrier staging")
    center["templates"]["templates"] = [descriptor]
    [registration] = [row for row in center["template_registrations"] if row["revision"] == old]
    center["template_registrations"] = [registration]
    require(center["branching"]["template_revisions"] == [old, future["template_revision"]],
            "protected carrier registration order differs")
    center["branching"]["template_revisions"] = [old]
    [registered] = [row for row in save["registered_whole_roots"] if row["revision"] == old]
    save["registered_whole_roots"] = [registered]
    history["retained_cold_creates"] = []
    preparation = host["checkpoint_preparation"]
    [version] = [row for row in preparation["material_versions"] if row["key"]["template_revision"] == old]
    [reader] = [row for row in preparation["readers"] if row["revision"] == old]
    preparation["material_versions"], preparation["readers"] = [version], [reader]
    return center, host


def expect_carriers(services, center, *, excluded=None):
    [node] = center["nodes"]
    revisions = {row["revision"] for row in center["template_registrations"]}
    if excluded is not None:
        revisions.remove(excluded)
    require(bool(revisions), "retirement must retain an available writer")
    services.expected_templates = {node["registration"]["identity"]["node_id"]: revisions}


def stage_single_carrier(services):
    """Replace only the unopened role bindings, keeping approved dual media and budgets."""
    processes = services.processes
    require(not processes.children, "single-carrier binding must precede any role start")
    center, host = single_carrier_configs(services.center_config, services.host_configs[0])
    for name, value in (("center", center), ("host-0", host)):
        role = processes.bindings[name]
        path, _ = protected_file(role, "single-carrier.json", value)
        processes.bindings[name] = dict(role, config=path)
    services.center_config = center
    services.host_configs[0] = host
    expect_carriers(services, center)


def protected_file(role, name, value):
    path = Path(role["config"]).with_name(name)
    write_role(path, value, uid=role["uid"], gid=role["gid"])
    parent = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(parent)
    finally:
        os.close(parent)
    facts = role_facts(path.parent, path, uid=role["uid"], gid=role["gid"])
    return path, facts


def invoke(processes, name, action, config, argument, path, deadline, *, refused=False):
    role = processes.bindings[name]
    prefix = service_cgroup.prefix(processes.record, **(
        {} if role["uid"] == role["gid"] == 0 else dict(uid=role["uid"], gid=role["gid"])))
    result = subprocess.run([*prefix, str(role["binary"]), action, "--config", str(config),
                             argument, str(path)], stdin=subprocess.DEVNULL, capture_output=True,
                            env={"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8"},
                            timeout=min(30, remaining(deadline)), check=False)
    if refused:
        require(result.returncode == 1 and not result.stdout
                and result.stderr.strip() == b"cache cutoff refused or references remain",
                "original center did not explicitly retain the cache reference")
        return dict(returncode=1, reason="cache cutoff refused or references remain")
    require(result.returncode == 0 and len(result.stdout) <= 4096,
            f"{action} failed or outcome unknown; preserve exact inputs for operator readback")
    return json.loads(result.stdout)


def set_runtime_configs(runtime, center, host, deadline):
    runtime.services.center_config = center
    runtime.services.host_configs[0] = host
    runtime.material_binding = host["checkpoint_save"]
    runtime.configs = runtime.role_configuration_facts()
    runtime.services.wait_ready(timeout=min(900, remaining(deadline)), for_admission=False)


def append_carrier(runtime, expanded_center, expanded_host, evidence, deadline, check_saved):
    """Append one carrier offline, then start the same roles with both registrations."""
    processes = runtime.services.processes
    require(single_carrier_configs(expanded_center, expanded_host)
            == (runtime.services.center_config, runtime.services.host_configs[0]),
            "extension must be the exact original single-carrier deployment plus one registration")
    center_role, host_role = (processes.bindings[name] for name in ("center", "host-0"))
    previous = Path(center_role["config"])
    before = processes.observe()
    desired, center_facts = protected_file(center_role, "carrier-expanded.json", expanded_center)
    host, host_facts = protected_file(host_role, "carrier-expanded.json", expanded_host)
    original_b = check_saved()
    write_once(evidence / "append-intent.json", dict(
        original=runtime.configs["center"], desired=center_facts, host=host_facts,
        original_readback=original_b, redis=before["redis"]))
    processes.stop("center")
    original_audit = processes.audit("center")
    first = invoke(processes, "center", "append-checkpoint-carrier", previous,
                   "--new-config", desired, deadline)
    write_once(evidence / "append-first.json", first)
    again = invoke(processes, "center", "append-checkpoint-carrier", previous,
                   "--new-config", desired, deadline)
    added = expanded_center["checkpoint_save"]["historical_fork"]["retained_cold_creates"][0]["template_revision"]
    require(first["added"] == again["added"] == added and first["already_registered"] is False
            and again["already_registered"] is True and first["revision"] + 1 == again["revision"],
            "the same protected append must create exactly one registration")
    processes.bindings["center"] = dict(center_role, config=desired)
    expanded_audit = processes.audit("center")
    require(expanded_audit.pop("revision") == again["revision"]
            and original_audit.pop("revision") < first["revision"]
            and expanded_audit == original_audit,
            "append changed original operations, node availability, or reservation audit")
    processes.stop("host-0")
    processes.bindings["host-0"] = dict(host_role, config=host)
    processes.start("host-0")
    processes.start("center")
    expect_carriers(runtime.services, expanded_center)
    set_runtime_configs(runtime, expanded_center, expanded_host, deadline)
    saved = check_saved()
    require(processes.observe()["redis"] == before["redis"] and saved == original_b,
            "append changed original Redis or the original B receipt")
    write_once(evidence / "append-readback.json", dict(replay=again, original_readback=saved,
                                                       redis=before["redis"]))


def old_cache_request(host, saved):
    plan = saved.bundle["adoption"]["plan"]
    key = {name: plan[name] for name in ("template_revision", "template", "scope", "tool")}
    return dict(cache=dict(node=host["inbox"]["node"], revision=key["template_revision"],
                           digest=key["template"]), version=key)


def cutoff(runtime, request, evidence, deadline, *, referenced):
    """Demand the exact refusal while referenced, or a durable cutoff and replay."""
    processes = runtime.services.processes
    role = processes.bindings["center"]
    item = request["cache"]
    require(runtime.services.center_config["checkpoint_save"]["revision"] != item["revision"],
            "restore the new writer before attempting old cache cutoff")
    before = processes.observe()
    label = "cutoff-referenced" if referenced else "cutoff"
    path, facts = protected_file(role, label + ".json", item)
    write_once(evidence / (label + "-intent.json"), dict(request=facts, cache=item))
    processes.stop("center")
    original = processes.audit("center")
    original_node = [node for node in original["nodes"] if node["identity"] == item["node"]]
    require(len(original_node) == 1 and any(row["revision"] == item["revision"]
            and row["digest"] == item["digest"] for row in original_node[0]["templates"]),
            "the exact original dynamic node cache must be available before cutoff")
    result = invoke(processes, "center", "cutoff-checkpoint-cache", role["config"],
                    "--request", path, deadline, refused=referenced)
    write_once(evidence / (label + "-first.json"), result)
    observed = processes.audit("center")
    if referenced:
        require(observed.pop("revision") >= original.pop("revision") and original == observed,
                "referenced cutoff changed original authority facts")
    else:
        replay = invoke(processes, "center", "cutoff-checkpoint-cache", role["config"],
                        "--request", path, deadline)
        require(result == item == replay, "cutoff receipts differ from the registered node cache")
        [node] = [row for row in observed["nodes"] if row["identity"] == item["node"]]
        require(not any(row["revision"] == item["revision"] for row in node["templates"])
                and all(original[field] == observed[field] for field in
                        ("deployment", "reserved_resources", "sandboxes", "operation_highwater")),
                "cutoff changed the original non-cache authority")
        write_once(evidence / "cutoff-replay.json", replay)
        expect_carriers(runtime.services, runtime.services.center_config, excluded=item["revision"])
    processes.start("center")
    runtime.services.wait_ready(timeout=min(900, remaining(deadline)), for_admission=False)
    require(processes.observe()["redis"] == before["redis"], "cutoff replaced original Redis")


def observe_project(runtime, cache_root):
    quota = runtime.quota
    [project] = quota["projects"]
    project_id = project["project_id"]
    mount = Path(quota["mount"])
    entry = mount_info(cache_root)
    require(quota_mount(entry) and entry["target"] == str(mount)
            and entry["uuid"] == quota["filesystem_uuid"] and entry["source"] == quota["source"]
            and cache_root.stat().st_dev == quota["filesystem_device"],
            "cache is outside the original protected XFS mount")
    attributes = subprocess.check_output(
        ["/usr/bin/lsattr", "-pd", str(cache_root)], text=True, timeout=5,
        env={"PATH": "/usr/bin:/bin", "LANG": "C"}).split()
    require(len(attributes) == 3 and attributes[0].isdecimal()
            and int(attributes[0]) in (0, project_id) and Path(attributes[2]) == cache_root
            and (attributes[0] == "0" or "P" in attributes[1]),
            "cache has a foreign XFS project")
    tool = trusted_path(Path("/usr/sbin/xfs_quota"))
    require(sha256(tool.read_bytes()).hexdigest() == quota["xfs_quota_sha256"],
            "original quota tool changed")
    selector = f" -L {project_id} -U {project_id}"
    blocks = capture(tool, "report -p -b -N -n" + selector, mount)
    inodes = capture(tool, "report -p -i -N -n" + selector, mount)
    require(project_hard_limit(blocks, project_id) * 1024 == project["hard_bytes"]
            and project_hard_limit(inodes, project_id) == project["hard_inodes"],
            "original project limits changed")
    [row] = [line.split() for line in blocks.splitlines()
             if line.split() and line.split()[0] in (str(project_id), f"#{project_id}")]
    filesystem = os.statvfs(mount)
    return dict(project_id=int(attributes[0]), capture_project_id=project_id,
                capture_project_used_bytes=int(row[1]) * 1024,
                filesystem_device=quota["filesystem_device"], filesystem_uuid=entry["uuid"],
                volume_free_bytes=filesystem.f_bfree * filesystem.f_frsize,
                blocks=blocks, inodes=inodes)


def retire_cache(runtime, request, evidence, deadline):
    """Retire and re-read one original copy under the existing node mTLS and journals."""
    processes = runtime.services.processes
    role = processes.bindings["host-0"]
    item = request["cache"]
    host = deepcopy(runtime.services.host_configs[0])
    preparation = host["checkpoint_preparation"]
    require(item["node"] == host["inbox"]["node"] and host["checkpoint_save"]["revision"] != item["revision"],
            "old cache must belong to the original node and have no active writer")
    [old_reader] = [reader for reader in preparation["readers"] if reader["revision"] == item["revision"]]
    [old_version] = [row for row in preparation["material_versions"] if row["key"] == request["version"]]
    require(old_reader["descriptor"] == item["digest"], "foreign original cache reader descriptor")
    preparation["readers"].remove(old_reader)
    preparation["material_versions"].remove(old_version)
    target, facts = protected_file(role, "retired-cache-host.json", host)
    path, request_facts = protected_file(role, "retire-cache-request.json", request)
    key = sha256(item["revision"].encode() + b"\0" + bytes(item["digest"])).hexdigest()
    root = Path(host["template_cache"]["root"])
    ready = root / "artifacts" / key
    pending = root / "retirement-pending" / key
    completed = root / "retirement-complete" / key
    processes.stop("host-0")
    audit = processes.audit("host-0")
    require(audit["node"] == item["node"]
            and all(phase == "Free" for _, phase in audit["host_slots"]),
            "the original node and free slots must be read back before retirement")
    directory = ready.lstat()
    require(stat.S_ISDIR(directory.st_mode) and not os.path.lexists(pending)
            and not os.path.lexists(completed), "a new original owned cache must exist")
    identity = directory.st_dev, directory.st_ino
    manifest = sha256((ready / "manifest.json").read_bytes()).digest()
    accounted = sum((ready / name).lstat().st_blocks * 512 for name in ("kernel", "rootfs.ext4"))
    before = observe_project(runtime, root)
    write_once(evidence / "retire-cache-intent.json", dict(
        configuration=facts, request=request_facts, device=identity[0], inode=identity[1],
        original_project=before, manifest_sha256=manifest.hex(), original_allocated_bytes=accounted))
    retired = invoke(processes, "host-0", "retire-checkpoint-cache", target,
                     "--request", path, deadline)
    write_once(evidence / "retire-cache-first.json", retired)
    replay = invoke(processes, "host-0", "retire-checkpoint-cache", target,
                    "--request", path, deadline)
    current = completed.lstat()
    require(retired == replay == dict(
        dependency=item["digest"], object=list(sha256(key.encode()).digest()), manifest=list(manifest),
        device=identity[0], inode=identity[1])
        and (current.st_dev, current.st_ino) == identity and not os.path.lexists(ready)
        and not os.path.lexists(pending) and sorted(p.name for p in completed.iterdir()) == ["manifest.json"],
        "original cache replay and physical retirement binding differ")
    after = observe_project(runtime, root)
    require(all(before[field] == after[field] for field in (
                "project_id", "capture_project_id", "filesystem_device", "filesystem_uuid"))
            and accounted > 0 and after["volume_free_bytes"] > before["volume_free_bytes"],
            "original isolated XFS volume does not show the physical cache release")
    if before["project_id"] == before["capture_project_id"]:
        require(before["capture_project_used_bytes"] > after["capture_project_used_bytes"],
                "the charged XFS project did not return its physical allocation")
    write_once(evidence / "retire-cache-readback.json", dict(
        receipt=replay, before=before, after=after, original_allocated_bytes=accounted))
    processes.bindings["host-0"] = dict(role, config=target)
    processes.start("host-0")
    set_runtime_configs(runtime, runtime.services.center_config, host, deadline)
