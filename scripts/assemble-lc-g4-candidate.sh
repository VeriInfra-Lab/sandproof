#!/usr/bin/env bash
# Rebuild the LC-G4 release candidate and, separately, its original test overlay.
set -euo pipefail

usage() {
  echo 'Usage: assemble-lc-g4-candidate.sh [--repo <git-url-or-cache>] [--without-b] [--c <sha>] [--test-tree <tree>] <output> <D-sha> <candidate-tree>' >&2
  exit 2
}

repo=https://github.com/VeriInfra-Lab/sandproof.git
gateway=
test_tree=
watch=b320fbb54e7325b890c1bb4fc84654fcac58146f
while [[ ${1:-} == --* ]]; do
  if [[ $1 == --without-b ]]; then
    watch=
    shift
    continue
  fi
  [[ $# -ge 2 && -n $2 ]] || usage
  case $1 in
    --repo) repo=$2 ;;
    --c) gateway=$2 ;;
    --test-tree) test_tree=$2 ;;
    *) usage ;;
  esac
  shift 2
done
[[ $# -eq 3 && -n $1 ]] || usage
output=$1
registration=$2
candidate_tree=$3
base=6d24b49c5f6f48e051de03bc6cc56ce3a3f572d4
coordinator=ffb621c2a569827cb044072b7fc2d43ac9305924
inputs=("$base" "$coordinator" "$registration")
[[ -z $watch ]] || inputs+=("$watch")
[[ -z $gateway ]] || inputs+=("$gateway")
for object in "${inputs[@]}" "$candidate_tree" "${test_tree:-$candidate_tree}"; do
  [[ $object =~ ^[0-9a-f]{40}$ ]] || usage
done
if [[ -d $repo ]]; then
  repo=$(cd -- "$repo" && pwd -P)
fi

umask 077
mkdir -- "$output"
output=$(cd -- "$output" && pwd -P)
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
export GIT_AUTHOR_NAME='Sandproof candidate assembly' GIT_AUTHOR_EMAIL='assembly@sandproof.invalid'
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export GIT_AUTHOR_DATE=2026-11-29T06:00:00Z
export GIT_COMMITTER_DATE="$GIT_AUTHOR_DATE"

candidate=$output/candidate
git init --quiet --template= --object-format=sha1 "$candidate"
assembly_git() {
  git -C "$candidate" -c core.hooksPath=/dev/null -c core.autocrlf=false \
    -c commit.gpgSign=false -c merge.gpgSign=false -c rerere.enabled=false "$@"
}
assembly_git fetch --quiet --no-tags -- "$repo" "${inputs[@]}"
for object in "${inputs[@]}"; do
  [[ $(assembly_git cat-file -t "$object") == commit ]] || usage
done
[[ -z $watch ]] || assembly_git merge-base --is-ancestor "$base" "$watch"
assembly_git merge-base --is-ancestor "$base" "$registration"
assembly_git switch --quiet --detach "$base"
assembly_git merge --quiet --no-ff -m 'Assemble LC-G4/A' "$coordinator"
if [[ -n $watch ]]; then
  assembly_git merge --quiet --no-ff -m 'Assemble LC-G4/B' "$watch"
fi
if [[ -n $gateway ]]; then
  assembly_git merge --quiet --no-ff -m 'Assemble LC-G4/C' "$gateway"
fi
assembly_git merge --quiet --no-ff -m 'Assemble LC-G4/D' "$registration"
actual=$(assembly_git rev-parse 'HEAD^{tree}')
if [[ $actual != "$candidate_tree" ]]; then
  echo "candidate tree differs: expected $candidate_tree, got $actual" >&2
  exit 1
fi
[[ -z $(assembly_git status --porcelain) ]] || exit 1
printf 'base      %s\nA         %s\nB         %s\nC         %s\nD         %s\ncandidate %s\ntree      %s\n' \
  "$base" "$coordinator" "${watch:-omitted}" "${gateway:-pending}" "$registration" "$(assembly_git rev-parse HEAD)" "$actual"

if [[ -n $test_tree ]]; then
  tests=$output/tests
  assembly_git worktree add --quiet --detach "$tests" HEAD
  package=verification/experiments/stage1-protocol/coordinator-revocation
  for patch in unload-target-session unload-retained-routes validated-unload-mapping; do
    git -C "$tests" apply --index "$package/$patch-native-candidate.patch"
  done
  actual=$(git -C "$tests" write-tree)
  if [[ $actual != "$test_tree" ]]; then
    echo "test tree differs: expected $test_tree, got $actual" >&2
    exit 1
  fi
  printf 'test tree %s\n' "$actual"
fi
