#!/usr/bin/env bash
# Run the V3 public-application test with the existing cfg(test) checkpoint hook.
set -euo pipefail
if [[ $# != 1 ]]; then
  echo "usage: $0 NEW_OUTPUT_DIRECTORY" >&2
  exit 2
fi

umask 077
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
head=$(git -C "$root" rev-parse HEAD)
mkdir -- "$1"
output=$(cd -- "$1" && pwd -P)
source_dir="$output/source"
pkg=verification/experiments/stage1-protocol/coordinator-revocation
suite=controller-service/src/controller/checkpoint/tests.rs
module=controller::checkpoint::tests::unload_revocation
cleanup=$module::maintenance_commit_uncertainty_revokes_both_routes_before_unload_is_recorded
publication=$module::publication::uncertain_root_publication_revokes_both_routes_before_unload_is_recorded
refused=$module::refused_unload_preserves_both_routes_and_retry_revokes_only_the_target

git init --quiet "$source_dir"
cd "$source_dir"
git fetch --quiet --no-tags --depth=1 "$root" "$head"
git switch --quiet --detach "$head"
git show --no-patch --format='%H %T' HEAD > "$output/source.txt"
git apply --index "$pkg/unload-maintenance-watch-registration-candidate.patch"
test "$(git diff --cached --name-only)" = "$suite"
git diff --cached --check
git diff --cached -- "$suite" > "$output/test-registration.diff"

# Keep the test binary and its Cargo fingerprints private to this registration.
# An explicit target root can still place large build outputs on another disk.
target="$output/target"
if [[ -n ${CARGO_TARGET_DIR:-} ]]; then
  mkdir -p -- "$CARGO_TARGET_DIR"
  target=$(mktemp -d -- "$CARGO_TARGET_DIR/unload-watch.XXXXXXXX")
  target=$(cd -- "$target" && pwd -P)
fi
export CARGO_TARGET_DIR="$target" CARGO_BUILD_BUILD_DIR="$target"
printf '%s\n' "$target" > "$output/cargo-target.txt"
export CARGO_TERM_COLOR=never
cargo --config scripts/check-profiles.toml test --locked --offline --message-format=json-render-diagnostics \
  -p sandproof-controller-service --lib "${module}::" -- --test-threads=1 \
  2>&1 | tee "$output/cargo.log"
bash scripts/python-entry.sh -B "$pkg/check_unload_watch_build.py" "$output/cargo.log" "$target"
grep -Fxq "test $cleanup ... ok" "$output/cargo.log"
grep -Fxq "test $publication ... ok" "$output/cargo.log"
grep -Fxq "test $refused ... ok" "$output/cargo.log"
grep -Eq '^test result: ok\. 3 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out;' "$output/cargo.log"
