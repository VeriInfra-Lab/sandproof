#!/usr/bin/env bash
set -euo pipefail
umask 077
root=$(git rev-parse --show-toplevel)
test "$#" = 1
proof=$1
test "${proof#/}" != "$proof"
d=verification/experiments/branch-observation-wait
mkdir -m 700 "$proof"
cd "$proof"
for file in lean-toolchain lake-manifest.json tools/lean_session.py scripts/lean-mcp-server.sh \
    scripts/stage1-lean-build-dev.sh SandboxModel/ProofAuditCommand.lean \
    SandboxModel/Boundaries/Task/Model.lean SandboxModel/Boundaries/Revocation/Model.lean \
    "$d/run-lean.sh" "$d/verify_service.py"; do
    mkdir -p "$(dirname "$file")"
    cp "$root/$file" "$file"
done
mkdir -p BranchObservationGuardProof verification/aeneas/{branch-observation-good,branch-observation-wrong}
cp "$root/$d/"{Guard,Waiting,Transition,Audit,LostDeadline,ReplacedObservation}.lean BranchObservationGuardProof/
cp "$root/$d/lakefile.toml" .
cp -R "$root/$d/generated/correct/BranchObservationGood" verification/aeneas/branch-observation-good/
cp -R "$root/$d/generated/wrong/BranchObservationWrong" verification/aeneas/branch-observation-wrong/
variants=(Correct LostDeadline ReplacedObservation)
locations=(correct lost-deadline replaced-observation)
for ix in "${!variants[@]}"; do
    variant="${variants[$ix]}"
    target="verification/aeneas/branch-wait-${locations[$ix]}"
    mkdir -p "$target"
    cp -R "$root/$d/generated/transition/$variant/BranchWait$variant" "$target/"
done
bash "$d/run-lean.sh"
