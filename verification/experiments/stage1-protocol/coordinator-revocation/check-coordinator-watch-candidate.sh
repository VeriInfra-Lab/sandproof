#!/usr/bin/env bash
# Run the named coordinator regressions together on the fixed #1116 + #1109 checkout.
set -euo pipefail
if [[ $# != 2 ]]; then
  echo "usage: bash $0 CANDIDATE NEW_OUTPUT_DIRECTORY" >&2
  exit 2
fi
umask 077
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
candidate=$(cd -- "$1" && pwd -P)
tool_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
read -r head tree < <(bash "$tool_dir/assemble-unload-candidate.sh" --list |
  awk '$1 == "1116" && $2 == "refusal-watch" {print $3, $4}')
if [[ $(git -C "$candidate" rev-parse HEAD) != "$head" ]]; then
  echo "expected the #1116 --with-refusal-watch candidate" >&2
  exit 1
fi
mkdir -- "$2"
out=$(cd -- "$2" && pwd -P)
target="$out/target"
if [[ -n ${CARGO_TARGET_DIR:-} ]]; then
  mkdir -p -- "$CARGO_TARGET_DIR"
  target=$(mktemp -d -- "$(cd -- "$CARGO_TARGET_DIR" && pwd -P)/coordinator-watch.XXXXXXXX")
fi
export CARGO_TARGET_DIR="$target" CARGO_BUILD_BUILD_DIR="$target" CARGO_TERM_COLOR=never
git init --quiet --template= "$out/source"
cd "$out/source"
git fetch --quiet --no-tags --depth=1 "$candidate" "$head"
git -c advice.detachedHead=false switch --quiet --detach "$head"
[[ $(git rev-parse 'HEAD^{tree}') == "$tree" ]]
pkg=verification/experiments/stage1-protocol/coordinator-revocation
for patch in unload-maintenance-watch-registration unload-target-session-native \
    unload-retained-routes-native validated-unload-mapping-native retained-destroy-native \
    destroy-release-guard-native destroy-postguard-native destroy-first-session-native late-create-native; do
  git apply --index "$pkg/$patch-candidate.patch"
done
git diff --cached --check
registered=$(git write-tree)
if [[ $registered != b0b0529be8417ccfdb3ecc6762eb118140fdb70f ]]; then
  echo "combined test registration produced a different tree" >&2
  exit 1
fi
printf '%s %s\n' "$head" "$tree" > "$out/source.txt"
printf '%s\n' "$registered" > "$out/test-tree.txt"
git diff --cached --binary > "$out/test-registration.diff"

watch=controller::checkpoint::tests::unload_revocation
inbox=controller::lifecycle_inbox
application=$inbox::source_work::tests::material_retirement::application
pipeline=$inbox::source_work::tests::end_pipeline
coordinator=application::coordinator::lifecycle_intent::tests
tests=(
  "$watch::maintenance_commit_uncertainty_revokes_both_routes_before_unload_is_recorded"
  "$watch::publication::uncertain_root_publication_revokes_both_routes_before_unload_is_recorded"
  "$watch::refused_unload_preserves_both_routes_and_retry_revokes_only_the_target"
  "$inbox::tests::proof_append::fresh_unload_needs_the_prewrite_mapping"
  "$application::historical_unload_keeps_resumed_route_current_unload_revokes_it"
  "$application::validated_unloads_need_the_session_mapping_and_cannot_be_from_the_future"
  "$coordinator::retained_destroy_keeps_its_version_and_only_notifies_its_mapping"
  "$pipeline::public_destroy_waits_for_original_release_confirmation_without_recording_a_new_intent"
  "$pipeline::fresh_mapped_destroy_records_the_operation_after_local_termination"
  "$inbox::tests::v3_destroy_first_and_late_create_never_allocate_and_mapped_destroy_is_one_transaction"
  "$inbox::tests::late_create_cannot_reopen_a_tombstone_or_replay_a_foreign_session_key"
  "$coordinator::uncertain_commit_selects_broadcast_only_for_access_ending_operations"
)
cargo --config scripts/check-profiles.toml test --locked --offline --message-format=json-render-diagnostics \
  -p sandproof-controller-service --lib -- --exact --test-threads=1 "${tests[@]}" \
  2>&1 | tee "$out/cargo.log"
bash scripts/python-entry.sh -B "$pkg/check_unload_watch_build.py" "$out/cargo.log" "$target"
for name in "${tests[@]}"; do
  grep -Fxq "test $name ... ok" "$out/cargo.log"
done
grep -Eq "^test result: ok\. ${#tests[@]} passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out;" "$out/cargo.log"
git diff --exit-code
[[ $(git write-tree) == "$registered" ]]
printf 'Verified %s coordinator tests on %s\n' "${#tests[@]}" "$head"
