#!/usr/bin/env bash
set -euo pipefail
umask 077
: "${SANDPROOF_PROOF_TOOL_ROOT:?use fixed extraction tools}"
: "${SANDPROOF_BRANCH_WAIT_LOCK:?use registered manual lock}"
test "$#" = 1
root=$(git rev-parse --show-toplevel)
output=$1
test "${output#/}" != "$output"
test -f "$SANDPROOF_BRANCH_WAIT_LOCK"
src=verification/experiments/branch-observation-wait/extract_transition.rs
decision=sandbox-host-service/src/data_gateway/pre_dispatch.rs
c="$SANDPROOF_PROOF_TOOL_ROOT/aeneas/charon/bin/charon"
a="$SANDPROOF_PROOF_TOOL_ROOT/aeneas/bin/aeneas"
[[ $(git -C "$SANDPROOF_PROOF_TOOL_ROOT/aeneas" rev-parse HEAD) == 505b6ca35217e7be5c96c3e2f8045edfbdf47291 ]]
[[ $(git -C "$SANDPROOF_PROOF_TOOL_ROOT/aeneas/charon" rev-parse HEAD) == b104e24fea7d721b71e6c39fd70f26ff20bc0980 ]]
[[ $("$c" toolchain-version) == nightly-2026-08-18 ]]
exec 9<>"$SANDPROOF_BRANCH_WAIT_LOCK"
flock -w 900 -E75 9
mkdir -m 700 "$output"
git -C "$root" show -s --format='%H %T' HEAD > "$output/source"
rustc --version > "$output/toolchain"
"$c" toolchain-version >> "$output/toolchain"
for variant in Correct LostDeadline ReplacedObservation; do
    dir="$output/$variant"
    mkdir -p "$dir/$(dirname "$src")" "$dir/$(dirname "$decision")"
    cp "$root/$src" "$dir/$src"
    cp "$root/$decision" "$dir/$decision"
    case "$variant" in
        LostDeadline)
            sed -i 's/            if expired {/            if false {/' "$dir/$decision"
            grep -F 'if false {' "$dir/$decision" >/dev/null
            ;;
        ReplacedObservation)
            sed -i 's/same_observation: bool/_same_observation: bool/;s/ \&\& same_observation//' "$dir/$decision"
            grep -F 'if initial && !expired {' "$dir/$decision" >/dev/null
            ;;
    esac
    (
        cd "$dir"
        rustc --edition 2024 --test "$src" -o ./native
        exit_code=0
        ./native > native.log 2>&1 || exit_code=$?
        printf '%s\n' "$exit_code" > native-exit
        case "$variant" in
            Correct) [[ $exit_code == 0 ]] ;;
            LostDeadline) [[ $exit_code == 101 ]]; grep -F 'late grant escaped' native.log ;;
            ReplacedObservation) [[ $exit_code == 101 ]]; grep -F 'invalid observation retried' native.log ;;
        esac
        rm ./native
        "$c" rustc --preset=aeneas --error-on-warnings --sysroot default \
            --targets x86_64-unknown-linux-gnu --start-from crate::transition_result \
            --include crate --dest-file actual.llbc -- --edition 2024 --crate-type lib \
            --crate-name pre_dispatch_transition "$src" > charon.log 2>&1
        mkdir generated
        view="BranchWait$variant"
        "$a" -backend lean -abort-on-error -warnings-as-errors -split-files -emit-json \
            -namespace "$view" -subdir "$view" -dest generated actual.llbc > aeneas.log 2>&1
        sha256sum "$src" "$decision" actual.llbc generated/"$view"/*.lean native.log > raw.sha256
    )
done
