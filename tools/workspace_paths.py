"""Locate production files named by pre-migration verification records."""

LEGACY_CRATE_PATHS = {
    "sandbox-center": "crates/center/server",
    "sandbox-center-service": "crates/center/service",
    "sandbox-center-core": "crates/center/core",
    "sandbox-center-store": "crates/center/store",
    "sandbox-server": "crates/host/server",
    "sandbox-host-service": "crates/host/service",
    "controller-core": "crates/host/controller/core",
    "controller-service": "crates/host/controller/service",
    "sandbox-node": "crates/host/node",
    "sandbox-runtime": "crates/host/runtime",
    "sandbox-guest-service": "crates/guest/service",
    "sandbox-guest-runtime": "crates/guest/runtime",
    "sandbox-guest-core": "crates/guest/core",
    "sandbox-api": "crates/shared/api",
    "sandbox-protocol": "crates/shared/protocol",
    "sandbox-internal": "crates/shared/internal-rpc",
    "sandbox-data-transport": "crates/shared/data-transport",
    "sandbox-stream-codec": "crates/shared/stream-codec",
}


def source_path(checkout, recorded_path):
    """Look up a recorded path in the layout of the supplied checkout."""
    directory, _, rest = str(recorded_path).partition("/")
    if directory in LEGACY_CRATE_PATHS and (checkout / "crates").is_dir():
        return checkout / LEGACY_CRATE_PATHS[directory] / rest
    return checkout / recorded_path
