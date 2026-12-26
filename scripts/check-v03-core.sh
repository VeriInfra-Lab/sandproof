#!/usr/bin/env bash
# Fast local development check for the 5 v0.3 Minimal Verified Kernel crates.
# Local developer shortcut only — does NOT replace Linux full checks (scripts/check-function.sh)
# or promotion E2E acceptance.
set -euo pipefail
umask 077

PROJECT_ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$PROJECT_ROOT"

bash scripts/python-entry.sh tools/check_docs.py
python3 tools/check_external_tcb.py

CARGO_CMD=(cargo --config scripts/check-profiles.toml)
KERNEL_PACKAGES=(
  -p sandproof-protocol
  -p sandproof-center-core
  -p sandproof-center-store
  -p sandbox-controller-core
  -p sandproof-controller-service
)

export CARGO_PROFILE_DEV_DEBUG=1
export CARGO_PROFILE_TEST_DEBUG=1

"${CARGO_CMD[@]}" fmt --all -- --check
"${CARGO_CMD[@]}" clippy "${KERNEL_PACKAGES[@]}" --lib --bins --locked -- -D warnings
"${CARGO_CMD[@]}" test "${KERNEL_PACKAGES[@]}" --lib --locked --no-fail-fast

echo "v0.3 kernel local checks passed (5 crates: protocol, center-core, center-store, controller-core, controller-service)."
echo "Note: deferred crates (sandbox-guest-*, DeltaBox/KVM acceptance) are not run by this local shortcut."
