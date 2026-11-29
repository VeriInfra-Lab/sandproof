#!/usr/bin/env bash
# Run only reviewed same-repository task PRs on the manual ning account.
set -euo pipefail
umask 077
base=/data2/sandproof
[[ $(hostname -s) == ning && $(id -un) == ning ]]
[[ $(findmnt -no UUID -T "$base") == "$(findmnt -no UUID --mountpoint /data2)" ]]
project=$(git rev-parse --show-toplevel)
[[ "$project" == "$base/"* && "$project" == "$(pwd -P)" ]]
runtime=/home/ning/.local/share/sandproof-proof-runtime
fixed=/home/ning/sandproof-proof-337.eZkayQFZ
export PATH="$runtime/lean-4.31.0-linux/bin:$runtime/sysroot/usr/bin:/usr/local/lib/sandproof-proof:/home/ning/.cargo/bin:$base/bin:/usr/local/bin:/usr/bin:/bin"
export ELAN_HOME="$fixed/tools/elan" ELAN_TOOLCHAIN=sandproof-linux-4.31.0
export CARGO_HOME="$base/cache/cargo-home" RUSTUP_HOME=/home/ning/.rustup CARGO_NET_OFFLINE=true
export UV_CACHE_DIR="$base/cache/uv" UV_OFFLINE=true UV_PYTHON_DOWNLOADS=never
export SANDPROOF_FORMAL_PACKAGES="$fixed/src/.lake/packages" SANDPROOF_PROOF_RUNTIME_ROOT="$runtime"
export SANDPROOF_STAGE1_STORAGE_ROOT="$base" SANDPROOF_DEV_LAKE_CACHE="$base/cache/lean-dev-4.31"
export SANDPROOF_DEV_LAKE_LIMIT_MIB=4096 PYTHONDONTWRITEBYTECODE=1
export SANDPROOF_REDIS_SERVER=/usr/local/lib/sandproof-ci/redis-7.2.16/redis-server
exec /usr/bin/python3.12 -m tools.ci_pr_scope "$@"
