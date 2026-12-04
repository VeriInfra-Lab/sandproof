#!/usr/bin/env bash
# Run the named coordinator regressions together on a fixed coordinator candidate.
set -euo pipefail
if [[ $# != 2 ]]; then
  echo "usage: bash $0 CANDIDATE NEW_OUTPUT_DIRECTORY" >&2
  exit 2
fi
umask 077
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
candidate=$(cd -- "$1" && pwd -P)
tool_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
head=$(git -C "$candidate" rev-parse HEAD)
if [[ $head == 40bc2b1d06f84b6b4eec797f46e499a9a0304bb2 ]]; then
  stage=1120
  tree=a22f8a4048c1a0c67eea202b4ddf59ded36b2ac8
  expected=5dc63bbbef49624eb8ef13a90c982e95742bae25
else
  if ! read -r stage tree < <(bash "$tool_dir/assemble-unload-candidate.sh" --list |
      awk -v head="$head" '$2 == "refusal-watch" && $3 == head {print $1, $4}'); then
    echo "expected a published refusal-watch or #1120 source-review candidate" >&2
    exit 1
  fi
  case $stage in
    1116) expected=b0b0529be8417ccfdb3ecc6762eb118140fdb70f ;;
    1117) expected=ef14aa73dd003eea69e9d962ccce2cb115619188 ;;
    1118) expected=5f3a2271a1dcfbcc7bcb55c00286c96f414a9b32 ;;
    1119) expected=0d30305cbaec51d18b25fa75bf0c389fa06bb685 ;;
    1120) expected=6ab4b6d6d20181edda981912f6c7f500b03b4e41 ;;
    *) echo "missing test registration for #$stage" >&2; exit 1 ;;
  esac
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
patches=(unload-maintenance-watch-registration unload-target-session-native
    unload-retained-routes-native validated-unload-mapping-native retained-destroy-native
    destroy-release-guard-native destroy-postguard-native destroy-first-session-native late-create-native)
if (( stage >= 1118 )); then
  patches+=(first-destroy-replay-native)
  tests+=("$inbox::tests::first_destroy_tombstone_only_replays_the_original_authenticated_intent")
fi
if (( stage >= 1119 )); then
  patches+=(other-session-frame-native)
  tests+=("$inbox::tests::foreign_mapped_destroy_preserves_the_entire_tombstone_at_its_original_position")
fi
if (( stage >= 1120 )); then
  patches+=(existing-destroy-native)
  tests+=("$inbox::tests::pending_create_and_unmapped_destroy_survive_both_uncertain_commit_outcomes")
fi
for patch in "${patches[@]}"; do
  git apply --index "$pkg/$patch-candidate.patch"
done
git diff --cached --check
registered=$(git write-tree)
if [[ $registered != "$expected" ]]; then
  echo "combined test registration produced a different tree" >&2
  exit 1
fi
printf '%s %s\n' "$head" "$tree" > "$out/source.txt"
printf '%s\n' "$registered" > "$out/test-tree.txt"
git diff --cached --binary > "$out/test-registration.diff"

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
