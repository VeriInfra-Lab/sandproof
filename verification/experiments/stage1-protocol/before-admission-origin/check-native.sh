#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 || ( $# -eq 2 && $2 != commit-gate && $2 != observation ) ]]; then
    echo "usage: bash check-native.sh NEW_OUTPUT_DIRECTORY [commit-gate|observation]" >&2
    exit 2
fi
umask 077
mkdir -- "$1"
output=$(cd -- "$1" && pwd -P)
root=$(git -C "$(dirname -- "$0")" rev-parse --show-toplevel)
area=verification/experiments/stage1-protocol/before-admission-origin
head=$(git -C "$root" rev-parse HEAD)
git -C "$root" rev-parse "$head" "$head^{tree}" > "$output/source-id"
mkdir -- "$output/source"
git -C "$root" archive "$head" | tar -x -C "$output/source"
cd -- "$output/source"
cmp "$root/$area/check-native.sh" "$area/check-native.sh"
export GIT_CEILING_DIRECTORIES="$output"
git apply --check "$area/native-candidate.patch"
git apply "$area/native-candidate.patch"
git apply --reverse --check "$area/native-candidate.patch"

prefix=controller::lifecycle_inbox::source_work::tests::continued_exit::before_admission_query
cases=(
    "$prefix::before_admission_query_matches_the_whole_intent_and_returns_the_create"
    "$prefix::before_admission_query_returns_the_latest_resume_only_while_current"
    "$prefix::before_admission_query_skips_a_current_after_capture_result"
    "$prefix::before_admission_query_reports_world_and_missing_inbox_before_bad_envelope"
)
features=()
if [[ $# -eq 2 ]]; then
    git apply --check "$area/commit-gate-candidate.patch"
    git apply "$area/commit-gate-candidate.patch"
    git apply --reverse --check "$area/commit-gate-candidate.patch"
    features=(--features rusqlite/hooks)
    cases=(
        "$prefix::commit_gate::query_propagates_final_identity_and_commit_errors_for_both_outcomes"
        "$prefix::commit_gate::coordinator_stops_before_observation_on_none_and_late_query_failure"
        "$prefix::commit_gate::full_intent_conflict_precedes_final_identity_commit_and_observation"
    )
fi
if [[ ${2:-} == observation ]]; then
    git apply --check "$area/observation-native-candidate.patch"
    git apply "$area/observation-native-candidate.patch"
    git apply --reverse --check "$area/observation-native-candidate.patch"
    cases=(
        "$prefix::observation::observation_errors_and_publication_time_preserve_their_first_error"
        "$prefix::observation::destroy_during_a_ready_probe_prevents_closed_unload_publication"
    )
fi
export CARGO_BUILD_BUILD_DIR="$output/build"
if ! cargo --config scripts/check-profiles.toml test --locked --offline \
    --target-dir "$output/target" -p sandproof-controller-service "${features[@]}" --lib \
    -- --exact --test-threads=1 "${cases[@]}" 2>"$output/cargo.stderr" | tee "$output/test.log"; then
    cat "$output/cargo.stderr" >&2
    exit 1
fi
for test_name in "${cases[@]}"; do
    grep -Fxq "test $test_name ... ok" "$output/test.log"
done
grep -Fq "test result: ok. ${#cases[@]} passed; 0 failed; 0 ignored;" "$output/test.log"
