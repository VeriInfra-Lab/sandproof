#!/usr/bin/env bash
set -euo pipefail
umask 077
: "${SANDPROOF_PROOF_TOOL_ROOT:?use the fixed extraction tools}"
: "${SANDPROOF_BRANCH_WAIT_LOCK:?use the original scoped manual lock}"
test "$#" = 1
root=$(git rev-parse --show-toplevel)
output=$1
test "${output#/}" != "$output"
test -f "$SANDPROOF_BRANCH_WAIT_LOCK"
src=verification/experiments/branch-observation-wait/extract.rs
guard=crates/host/controller/service/src/application/branching/observation_guard.rs
c="$SANDPROOF_PROOF_TOOL_ROOT/aeneas/charon/bin/charon"
a="$SANDPROOF_PROOF_TOOL_ROOT/aeneas/bin/aeneas"
[[ $(git -C "$SANDPROOF_PROOF_TOOL_ROOT/aeneas" rev-parse HEAD) == 505b6ca35217e7be5c96c3e2f8045edfbdf47291 ]]
[[ $(git -C "$SANDPROOF_PROOF_TOOL_ROOT/aeneas/charon" rev-parse HEAD) == b104e24fea7d721b71e6c39fd70f26ff20bc0980 ]]
[[ $("$c" toolchain-version) == nightly-2026-08-18 ]]
exec 9<>"$SANDPROOF_BRANCH_WAIT_LOCK"
flock -w 900 -E75 9
mkdir -m 700 "$output"
for v in correct wrong; do
    dir="$output/$v"
    mkdir -p "$dir/$(dirname "$src")" "$dir/$(dirname "$guard")"
    cp "$root/$src" "$dir/$src"
    cp "$root/$guard" "$dir/$guard"
    view=BranchObservationGood
    if [[ "$v" == wrong ]]; then
        view=BranchObservationWrong
        before=$(sha256sum "$dir/$guard")
        sed -i 's/same_kind \&\& same_parent \&\& same_port/same_kind \&\& same_port/;s/same_kind, same_parent, same_port/same_kind, _same_parent, same_port/' "$dir/$guard"
        [[ $(sha256sum "$dir/$guard") != "$before" ]]
    fi
    (
        cd "$dir"
        rustc --edition 2024 --test "$src" -o ./native
        exit_code=0
        ./native > native.log 2>&1 || exit_code=$?
        printf '%s\n' "$exit_code" > native-exit
        if [[ "$v" == correct ]]; then
            [[ $exit_code == 0 ]]
        else
            [[ $exit_code == 101 ]]
            grep -F 'all five observations must match' native.log >/dev/null
        fi
        rm ./native
        "$c" rustc --preset=aeneas --error-on-warnings --sysroot default \
            --targets x86_64-unknown-linux-gnu --start-from crate::route_matches \
            --include crate --dest-file actual.llbc -- --edition 2024 --crate-type lib \
            --crate-name branch_observation_guard "$src" > charon.log 2>&1
        mkdir generated
        "$a" -backend lean -abort-on-error -warnings-as-errors -split-files -emit-json \
            -namespace "$view" -subdir "$view" -dest generated actual.llbc > aeneas.log 2>&1
        diff -ru "$root/verification/experiments/branch-observation-wait/generated/$v/$view" "generated/$view"
        sha256sum "$guard" "$src" actual.llbc generated/"$view"/*.lean native.log > raw.sha256
    )
done
