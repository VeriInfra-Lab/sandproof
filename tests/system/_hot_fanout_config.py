"""Protected inputs for one hot template on one fresh isolated host."""

import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()


from copy import deepcopy
import hashlib
import json
from ipaddress import ip_address
from pathlib import Path
import re

WHOLE_ROOT_SCOPE = "training-whole-root-v1"
WHOLE_ROOT_TEMPLATE_ID = "wholecheckpoint"
WHOLE_ROOT_DEFAULTS_REVISION = "stable-memcg-defaults-v3"
WHOLE_ROOT_CAPTURE_DIAG_REVISION = "stable-memcg-capture-diag-v4"
WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION = "stable-memcg-capture-diag-v5"
WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION = "stable-memcg-capture-diag-v6"
WHOLE_ROOT_B_ONLY_V7_REVISION = "stable-memcg-b-only-v7"
WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION = "stable-memcg-a-save-cleanup-r3"
WHOLE_ROOT_NORMAL_FORK4_REVISION = "stable-memcg-b-only-v7-fork4-v1"
WHOLE_ROOT_FREEZE_EVIDENCE_REVISION = "stable-memcg-session-freeze-evidence-v1"
WHOLE_ROOT_FORK_FAULT_REVISION = "stable-memcg-b-only-v7-fork-fault-v1"
WHOLE_ROOT_GATE_C_REVISION = "stable-memcg-gate-c-v2"
WHOLE_ROOT_GATE_C_V3_REVISION = "stable-memcg-gate-c-v3"
WHOLE_ROOT_GATE_C_REVISIONS = (WHOLE_ROOT_GATE_C_REVISION, WHOLE_ROOT_GATE_C_V3_REVISION)
WHOLE_ROOT_DEFAULTS_REVISIONS = (WHOLE_ROOT_DEFAULTS_REVISION, WHOLE_ROOT_CAPTURE_DIAG_REVISION,
                                 WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION, WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION,
                                 WHOLE_ROOT_B_ONLY_V7_REVISION, WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION,
                                 WHOLE_ROOT_NORMAL_FORK4_REVISION, WHOLE_ROOT_FREEZE_EVIDENCE_REVISION,
                                 *WHOLE_ROOT_GATE_C_REVISIONS)
WHOLE_ROOT_REVISIONS = ("stable-memcg-v1", "stable-memcg-boot-v2", *WHOLE_ROOT_DEFAULTS_REVISIONS)
WHOLE_ROOT_SDK_DEFAULTS = dict(env_vars={}, user="ubuntu", workdir="/home/ubuntu", argv=[])


def descriptor_digest(binding, *, additional_defaults=()):
    """Exact TemplateBinding serialization for this fixed Go fixture."""
    fields = ("template_id", "revision", "owner", "kernel", "rootfs", "resources", "envd_version")
    defaults = (binding.get("template_id") == WHOLE_ROOT_TEMPLATE_ID
                and binding.get("revision") in (*WHOLE_ROOT_DEFAULTS_REVISIONS, *additional_defaults))
    expected = set(fields) | ({"startup"} if defaults else set())
    if set(binding) != expected:
        raise ValueError("fixed Go binding does not match its registered descriptor shape")
    ordered = {key: binding[key] for key in fields}
    for key, names in (
        ("kernel", ("path", "sha256", "size_bytes")),
        ("rootfs", ("path", "sha256", "size_bytes")),
        ("resources", ("cpu_count", "memory_mib", "disk_bytes", "host_memory_bytes")),
    ):
        if set(binding[key]) != set(names):
            raise ValueError("unexpected fixture binding shape")
        ordered[key] = {name: binding[key][name] for name in names}
    if defaults:
        if binding["startup"] != WHOLE_ROOT_SDK_DEFAULTS:
            raise ValueError("whole-root startup defaults differ from the sealed branch profile")
        ordered["startup"] = {name: binding["startup"][name] for name in WHOLE_ROOT_SDK_DEFAULTS}
    return hashlib.sha256(json.dumps(ordered, separators=(",", ":"), ensure_ascii=False).encode()).digest()


def protected_configs(center, hosts, receipt):
    """Install exact catalog declarations before the original roles seal configuration."""
    [host] = hosts
    approved = receipt["binding"]
    templates = center["templates"]["templates"]
    registrations = center["template_registrations"]
    if type(approved["owner"]) is not int or approved["owner"] != 1:
        raise ValueError("fixture's first allocating owner must be 1")
    if len(templates) not in (1, 2) or len({row["template_id"] for row in templates}) != len(templates):
        raise ValueError("expected one hot template and at most one distinct ordinary template")
    if len(templates) == 2 and {row["owner"] for row in templates} != {1, 2}:
        raise ValueError("combined fixture needs a distinct ordinary owner")
    expected = [{"template_id": row["template_id"], "revision": f'{row["template_id"]}-{row["revision"]}'}
                for row in templates]
    if len(registrations) != len(expected) or any(registrations.count(row) != 1 for row in expected):
        raise ValueError("registered revisions differ from the original template binding")
    [staged] = [row for row in templates
                if (row["template_id"], row["revision"]) == (approved["template_id"], approved["revision"])]
    for key, value in approved.items():
        if key in ("kernel", "rootfs"):
            if any(staged[key][field] != value[field] for field in ("sha256", "size_bytes")):
                raise ValueError("staged template artifact differs from the receipt")
        elif staged[key] != value:
            raise ValueError("staged template binding differs from the receipt")
    hot = deepcopy(receipt["native_hot_fanout"])
    pin = hot["template"]
    if pin["descriptor_digest"] != list(descriptor_digest(approved)):
        raise ValueError("original approved source descriptor digest differs")
    max_branches = pin["max_branches"]
    max_batches = hot["max_batches"]
    checkpoint = pin["checkpoint_id"]
    if (set(hot) != {"template", "max_batches", "max_branches_per_vm"}
            or set(pin) != {"descriptor_digest", "max_branches", "checkpoint_id"}
            or type(max_branches) is not int or not 2 <= max_branches <= 64
            or type(hot["max_branches_per_vm"]) is not int or hot["max_branches_per_vm"] != max_branches
            or type(max_batches) is not int or not 1 <= max_batches <= 1024
            or not isinstance(checkpoint, str) or re.fullmatch(r"[A-Za-z0-9_.-]{1,64}", checkpoint) is None):
        raise ValueError("unexpected prepared checkpoint or bounds")

    revision = f'{staged["template_id"]}-{staged["revision"]}'
    cache_key = hashlib.sha256(revision.encode() + b"\0" + descriptor_digest(staged)).hexdigest()
    directory = Path(host["template_cache"]["root"]) / "artifacts" / cache_key
    local = deepcopy(staged)
    # A pristine host's first lifecycle owner is projected to local owner 1.
    local["kernel"]["path"] = str(directory / "kernel")
    local["rootfs"]["path"] = str(directory / "rootfs.ext4")
    pin["descriptor_digest"] = list(descriptor_digest(local))
    if "hot_fanout" in host["native"] or "branching" in center:
        raise ValueError("refusing to overwrite protected fan-out configuration")
    host["native"]["hot_fanout"] = hot
    center["branching"] = {
        "limits": {"max_batches": max_batches, "max_branches_per_vm": max_branches, "first_port": 31000},
        "template_revisions": [revision],
    }


def whole_root_material(staged, tool_sha256, tools):
    """Identify the exact installed runtime and the code/config behind its policy."""
    if (staged["template_id"] != WHOLE_ROOT_TEMPLATE_ID
            or staged["revision"] not in WHOLE_ROOT_REVISIONS):
        raise ValueError("whole-root material requires the registered standard template")
    if (not isinstance(tools, dict) or tools.get("schema") != 1
            or not isinstance(tools.get("files"), dict)):
        raise ValueError("whole-root material requires the verified installed tool manifest")
    entries = tools["files"]

    def installed(path):
        row = entries.get(path)
        if (not isinstance(row, dict) or set(row) != {"bytes", "sha256"}
                or type(row["bytes"]) is not int or row["bytes"] <= 0
                or not isinstance(row["sha256"], str)
                or re.fullmatch(r"[0-9a-f]{64}", row["sha256"]) is None):
            raise ValueError(f"missing exact whole-root tool identity: {path}")
        return bytes.fromhex(row["sha256"])

    kernel = bytes.fromhex(staged["kernel"]["sha256"])
    base = bytes.fromhex(staged["rootfs"]["sha256"])
    tool = bytes.fromhex(tool_sha256)
    launcher = installed("/opt/sandproof-hot-fanout/checkpoint.pyz")
    runtime = installed("/usr/lib/sandproof-checkpoint/runtime.zip")
    profile = installed("/etc/sandproof-checkpoint/workspace.json")
    root_unit = installed("/etc/systemd/system/sandproof-whole-root.service")
    criu = installed("/usr/lib/sandproof-checkpoint/criu-real")
    inner_base = installed("/opt/sandproof-hot-fanout/whole-root.ext4")

    def digest(label, *parts):
        return list(hashlib.sha256(label + b"\0" + b"".join(parts)).digest())

    return dict(template=list(descriptor_digest(staged)), base=list(base), tool=list(tool),
                writer_runtime=digest(b"whole-root-runtime-v1", kernel, base, tool),
                mount_rules=digest(b"whole-root-mount-rules-v1", launcher, runtime, profile, root_unit, inner_base),
                capture_policy=digest(b"whole-root-freeze-copy-criu-v1", launcher, runtime, profile, criu))


def protected_checkpoint_save(center, hosts, policy, *, tools=None):
    """Project the Gate A grant into the existing protected deployment files."""
    [host] = hosts
    [staged] = center["templates"]["templates"]
    [registration] = center["template_registrations"]
    [credential] = center["credentials"]
    [budget] = center["tenants"]
    deployment = center["deployment_id"]
    host_node = host["inbox"]["node"]
    if (staged["owner"] != 1 or credential["tenant"] != 1 or budget["tenant"] != "1"
            or host_node["deployment_id"] != deployment
            or not ip_address(center["bind"].rsplit(":", 1)[0].strip("[]")).is_loopback
            or "checkpoint_save" in center or "checkpoint_save" in host):
        raise ValueError("checkpoint validation requires one fresh isolated deployment")
    pin = host["native"]["hot_fanout"]["template"]
    [revision] = center["branching"]["template_revisions"]
    if registration["revision"] != revision or registration["template_id"] != staged["template_id"]:
        raise ValueError("checkpoint template differs from the registered startup template")
    expected_fields = {"scope", "storage_bytes", "limits", "root", "tool_sha256",
                       "max_checkpoints", "max_bytes", "stream_timeout_ms"}
    if (set(policy) != expected_fields
            or not Path(policy["root"]).is_absolute()
            or re.fullmatch(r"[0-9a-f]{64}", policy["tool_sha256"]) is None
            or not 0 < policy["storage_bytes"] <= min(
                policy["max_bytes"], policy["limits"]["max_storage_bytes_per_owner"])):
        raise ValueError("invalid protected checkpoint material policy")
    whole_root = policy["scope"] == WHOLE_ROOT_SCOPE
    if not whole_root and (tools is not None or policy["scope"] not in (
            "workspace", "training-workspace", "training-workspace-v1")):
        raise ValueError("unregistered checkpoint scope or whole-root tools")
    material = whole_root_material(staged, policy["tool_sha256"], tools) if whole_root else None
    digest = list(descriptor_digest(staged))
    pin["checkpoint_bootstrap"] = True
    pin["checkpoint_scope"] = policy["scope"]
    validation = dict(deployment=deployment, tenant=1, descriptor_digest=digest)
    center["checkpoint_save"] = dict(revision=revision, scope=policy["scope"],
        storage_bytes=policy["storage_bytes"], limits=deepcopy(policy["limits"]),
        isolated_validation=validation)
    host["checkpoint_save"] = dict(revision=revision, scope=policy["scope"], root=str(policy["root"]),
        template=digest, tool=list(bytes.fromhex(policy["tool_sha256"])),
        native_pin=pin["checkpoint_id"], local_descriptor_digest=pin["descriptor_digest"],
        max_checkpoints=policy["max_checkpoints"], max_bytes=policy["max_bytes"],
        stream_timeout_ms=policy["stream_timeout_ms"], isolated_validation=deepcopy(validation))
    if material is not None:
        center["checkpoint_save"]["whole_root_material"] = material


def protected_checkpoint_preparation(hosts, *, material=None):
    [host] = hosts
    accepted = host["checkpoint_save"]
    if "checkpoint_preparation" in host:
        raise ValueError("refusing to replace the original checkpoint preparation")
    scope = accepted.get("scope")
    whole_root = scope == WHOLE_ROOT_SCOPE
    if whole_root != (material is not None):
        raise ValueError("checkpoint preparation must use its exact registered material format")
    preparation = dict(root=accepted["root"], stream_timeout_ms=accepted["stream_timeout_ms"])
    if material is not None:
        revision = accepted["revision"]
        template, tool = (accepted[name] for name in ("template", "tool"))
        if (material["template"], material["tool"]) != (template, tool):
            raise ValueError("checkpoint preparation material differs from the registered Save")
        preparation["material_versions"] = [dict(
            key=dict(template_revision=revision, template=template, scope=scope, tool=tool),
            format="whole_root_v1", writer_runtime=material["writer_runtime"], base=material["base"],
            mount_rules=material["mount_rules"], capture_policy=material["capture_policy"],
            verified_readers=[])]
        preparation["readers"] = [dict(revision=revision, descriptor=template, runtime=material["writer_runtime"])]
    host["checkpoint_preparation"] = preparation


def protected_checkpoint_cold(center, hosts, deadlines, *, retained_sessions=2):
    """Enable just the protected historical carrier for the isolated cold Fork slice."""
    [host] = hosts
    [staged] = center["templates"]["templates"]
    saved = center["checkpoint_save"]
    accepted = host["checkpoint_save"]
    slots = host["native"]["bounded_host"]["maintenance"]["max_host_slots"]
    if (retained_sessions not in (2, 3) or center["bounds"]["max_sandboxes"] != retained_sessions
            or host["inbox"]["max_sessions"] != retained_sessions
            or slots not in (1, 2)
            or set(deadlines) != {"startup_timeout_ms", "timeout_ms", "max_lifetime_ms"}
            or not 0 < deadlines["startup_timeout_ms"] <= deadlines["max_lifetime_ms"]
            or not 0 < deadlines["timeout_ms"] <= deadlines["max_lifetime_ms"]
            or "checkpoint_preparation" in host or "historical_fork" in saved):
        raise ValueError("cold proof needs matching retained session bounds, one or two physical slots and fixed deadlines")
    shape = staged["resources"]
    cold_create = dict(template_revision=saved["revision"], template_digest=accepted["template"],
        resources=dict(instances=1, cpu=shape["cpu_count"], memory_bytes=shape["host_memory_bytes"],
                       disk_bytes=shape["disk_bytes"]),
        options=list(b'{"env_vars":{},"metadata":{"scenario":"live-unload"},"networking":{"allow_internet_access":false,"network":null}}'),
        **deadlines)
    trust_domain = "gate-b-cold" if slots == 2 else "gate-a-cold"
    if staged["revision"] == WHOLE_ROOT_FORK_FAULT_REVISION:
        if saved["scope"] != WHOLE_ROOT_SCOPE or slots != 2:
            raise ValueError("whole-root fault fixture requires the original trust domain and two slots")
        trust_domain = WHOLE_ROOT_SCOPE
    saved["historical_fork"] = dict(trust_domain=trust_domain, cold_create=cold_create)
    accepted["historical_fork"] = True
    protected_checkpoint_preparation(hosts, material=saved.get("whole_root_material"))
