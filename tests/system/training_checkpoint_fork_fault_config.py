"""Render fresh private roles for the independently sealed whole-root fault trial."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

import argparse
from contextlib import contextmanager
from copy import deepcopy
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

import _hot_fanout_config as config
from lifecycle_unload_runtime import original_json
from tools.system_acceptance import private_path, write_once
from training_checkpoint_acceptance import require
from training_checkpoint_retained_fork_preflight import observe_seal

REVISION = config.WHOLE_ROOT_FORK_FAULT_REVISION
IDENTITY = f"wholecheckpoint-{REVISION}"
KERNEL = "389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e"
ROOTFS = "fd19133fc87ccb25ff9dfd39758b6d8eec703404bed1e5da25630f868956b807"
DESCRIPTOR_CANONICAL = "743433d3925c06ab8aaaf092a4f83c3e891561416baa8a5a18ef2c4c79379fe4"


@contextmanager
def admit_fault_media(seal_path, seal_sha):
    """Extend only the dedicated supervisor's validation for one sealed test image."""
    import _gate_a_guest_assets as guest_assets
    import _gate_a_save_config as save_config

    seal = observe_seal(private_path(seal_path), 65_536, expected=seal_sha, decode=True)
    require(seal["revision"] == REVISION and seal["kernel_sha256"] == KERNEL
            and seal["rootfs_sha256"] == ROOTFS,
            "exact independently sealed fault medium required")
    product = Path(seal["product"])
    require(product.is_absolute() and product.name == "product", "retained product path required")
    for filename, field in (("kernel", "kernel_sha256"), ("rootfs.ext4", "rootfs_sha256")):
        asset = product / filename
        observe_seal(asset, asset.stat().st_size, expected=seal[field])
    modules = (config, guest_assets, save_config)
    revisions = [module.WHOLE_ROOT_REVISIONS for module in modules]
    defaults = config.WHOLE_ROOT_DEFAULTS_REVISIONS
    require(REVISION not in guest_assets.SEALED, "fault donor already registered")
    try:
        for module in modules:
            module.WHOLE_ROOT_REVISIONS += (REVISION,)
        config.WHOLE_ROOT_DEFAULTS_REVISIONS += (REVISION,)
        guest_assets.SEALED[REVISION] = (product, DESCRIPTOR_CANONICAL,
                                         seal["tools_canonical_sha256"], "isolated whole-root Fork fault")
        yield
    finally:
        guest_assets.SEALED.pop(REVISION, None)
        for module, original in zip(modules, revisions, strict=True):
            module.WHOLE_ROOT_REVISIONS = original
        config.WHOLE_ROOT_DEFAULTS_REVISIONS = defaults


def configure(center, host, descriptor, tools, assets):
    center, host = deepcopy(center), deepcopy(host)
    binding = descriptor["binding"]
    require((binding["template_id"], binding["revision"], binding["owner"]) ==
            ("wholecheckpoint", REVISION, 1), "only the independently sealed fault medium is eligible")
    require(descriptor["whole_root"]["scope"] == config.WHOLE_ROOT_SCOPE
            and descriptor["isolated_bc"] is True and descriptor["product_launch_approved"] is False
            and not descriptor.get("isolated_whole_vm")
            and binding["kernel"]["sha256"] == KERNEL
            and binding["startup"] == config.WHOLE_ROOT_SDK_DEFAULTS,
            "exact standard B-only whole-root fault media required")
    original = center.pop("checkpoint_save")
    original_host = host.pop("checkpoint_save")
    host.pop("checkpoint_preparation")
    host["native"].pop("hot_fanout")
    center.pop("branching")
    require(original["scope"] == original_host["scope"] == config.WHOLE_ROOT_SCOPE
            and original["revision"] == original_host["revision"] == "wholecheckpoint-stable-memcg-b-only-v7",
            "fresh v7-based whole-root fault trial required")
    material_root = private_path(original_host["root"], directory=True)
    require(not any(material_root.iterdir()) and not Path(host["native"]["database"]).exists(),
            "fault role projection requires a new host authority and material root")
    original_fork = original["historical_fork"]
    require(original_fork["trust_domain"] == config.WHOLE_ROOT_SCOPE,
            "the original v7 whole-root matrix trust domain is required")
    deadlines = {field: original_fork["cold_create"][field]
                 for field in ("startup_timeout_ms", "timeout_ms", "max_lifetime_ms")}
    staged = deepcopy(binding)
    for name, path in assets.items():
        staged[name]["path"] = str(path)
    center["templates"]["templates"] = [staged]
    host["native"]["templates"]["templates"] = [deepcopy(staged)]
    host["native"].update(kernel=staged["kernel"]["path"], rootfs=staged["rootfs"]["path"])
    center["template_registrations"] = [{"template_id": binding["template_id"], "revision": IDENTITY}]
    limits = original["limits"]
    limits["max_executions_per_owner"] = max(4, limits["max_executions_per_owner"])
    policy = dict(scope=original["scope"], storage_bytes=original["storage_bytes"],
                  limits=limits, root=original_host["root"],
                  tool_sha256=descriptor["tool_sha256"], max_checkpoints=original_host["max_checkpoints"],
                  max_bytes=original_host["max_bytes"], stream_timeout_ms=original_host["stream_timeout_ms"])
    # Only this isolated projector admits the special descriptor to the existing renderer.
    previous = config.WHOLE_ROOT_DEFAULTS_REVISIONS, config.WHOLE_ROOT_REVISIONS
    try:
        config.WHOLE_ROOT_DEFAULTS_REVISIONS += (REVISION,)
        config.WHOLE_ROOT_REVISIONS += (REVISION,)
        config.protected_configs(center, [host], descriptor)
        config.protected_checkpoint_save(center, [host], policy, tools=tools)
        config.protected_checkpoint_cold(center, [host], deadlines)
    finally:
        config.WHOLE_ROOT_DEFAULTS_REVISIONS, config.WHOLE_ROOT_REVISIONS = previous
    return center, host


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("center", "host", "descriptor", "tools"):
        parser.add_argument("--" + name, type=Path, required=True)
        parser.add_argument("--" + name + "-sha256", required=True)
    for name in ("kernel", "rootfs", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    def read(name):
        return original_json(private_path(getattr(args, name)), 65_536,
                             expected_sha256=getattr(args, name + "_sha256"))
    center, host, descriptor, tools = tuple(read(name) for name in ("center", "host", "descriptor", "tools"))
    require(args.tools_sha256 == descriptor["tool_sha256"], "fault tool manifest differs from its descriptor")
    assets = dict(kernel=args.kernel, rootfs=args.rootfs)
    for name, path in assets.items():
        asset = descriptor["binding"][name]
        observe_seal(path, asset["size_bytes"], expected=asset["sha256"])
    output = private_path(args.output, directory=True)
    require(not any(output.iterdir()), "private fault role output must be empty")
    center, host = configure(center, host, descriptor, tools, assets)
    write_once(output / "center.json", center)
    write_once(output / "host.json", host)
    write_once(output / "fixture.json", {
        "template_revision": IDENTITY, "rootfs_sha256": descriptor["binding"]["rootfs"]["sha256"],
        "scope": config.WHOLE_ROOT_SCOPE, "descriptor_sha256": args.descriptor_sha256,
        "trust_domain": center["checkpoint_save"]["historical_fork"]["trust_domain"],
        "fault_directory": str(Path(host["checkpoint_save"]["root"]).parent / "historical-fork-fault"),
        "branches": 4, "failed_ordinal": 1,
    })


if __name__ == "__main__":
    main()
