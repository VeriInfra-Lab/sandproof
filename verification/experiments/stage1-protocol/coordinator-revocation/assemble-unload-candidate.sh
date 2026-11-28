#!/usr/bin/env bash
# Materialize the two published, tested V3 candidate trees in a fresh checkout.
set -euo pipefail

usage() {
  echo "usage: bash $0 [--with-watch] NEW_DIRECTORY [LOCAL_GIT_REPOSITORY]" >&2
  exit 2
}
with_watch=false
if [[ ${1:-} == --with-watch ]]; then
  with_watch=true
  shift
fi
[[ $# -eq 1 || $# -eq 2 ]] || usage
[[ -n $1 ]] || usage
case $1 in /*) destination=$1 ;; *) destination=$PWD/$1 ;; esac
# Resolve relative cache paths before entering the output repository.
source_repo=https://github.com/VeriInfra-Lab/sandproof.git
if [[ $# -eq 2 ]]; then
  [[ -n $2 ]] || usage
  case $2 in /*) source_dir=$2 ;; *) source_dir=$PWD/$2 ;; esac
  source_repo=$(cd -- "$source_dir" && pwd -P)
fi
base=1f0f1b7efa4c5b415e54ad9e87f3d0628c3e61aa
proof=17bd4a77b4878b34c1b1f873161e26b7a2a3c5e6
scheduler=f5245e26cf7f6673b3efaacbfead627c3fd3e14e
watch=ec966bbe5adc29c99ae6d27940fcf7955144b85a
pkg=verification/experiments/stage1-protocol/coordinator-revocation
# These older patch providers are on independent branches. Fetch pinned objects
# so moving branch tips do not change the selected inputs.
config=f88293f898309e2d2cce0e812ea8465696616a4a
admission=b4ea0c40c4ad1d36057ef1ec5625a29d32254017
append=ad8b034ed0b00819149f60551ef0910b45216bad
coordinator=5ead3caddee86edac0a6dea0b54bcdce3098080d
checkpoint=3c43ceb35e0127bf7ad0d9f2a997dc05305890db
digest=865dab92cb8c8530a235ace815f1ba2e507f31e7
lookup=c62a02e7fc86af2982d7796ee28fc2f684539469
inputs=("$base" "$proof" "$scheduler" "$config" "$admission" "$append" "$coordinator" "$checkpoint" "$digest" "$lookup")
parents=(-p "$base" -p "$proof" -p "$scheduler")
expected_tree=571e7253308ef4c0a2622d74d91e5ac4e8e68a09
expected_head=735eaf9748b2f23e3b30b6a3184a5c47861c8ae1
if [[ $with_watch == true ]]; then
  inputs+=("$watch")
  parents+=(-p "$watch")
  expected_tree=c32e64f89583a1f704bb6252823f2918574cb899
  expected_head=43f185b1fcdf5a6496f7a8bae607e93f666c97c2
fi

# Leave a partially assembled checkout available for inspection on failure.
mkdir -- "$destination"
cd -- "$destination"
# Ignore caller repository state when invoked from a worktree or a Git hook.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
export GIT_AUTHOR_NAME='Sandproof candidate assembly' GIT_AUTHOR_EMAIL='assembly@sandproof.invalid'
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
# Fixed object metadata uses #1107's source date, independent of execution time.
export GIT_AUTHOR_DATE=2026-11-28T19:42:59Z GIT_COMMITTER_DATE=2026-11-28T19:42:59Z

git init --quiet --template= --object-format=sha1 .
[[ $(git rev-parse --show-toplevel) == "$(pwd -P)" ]] || { echo "unexpected Git worktree" >&2; exit 1; }
git config core.autocrlf false
# These local trial commits must not depend on user signing keys or hooks.
assembly_git() {
  git -c core.hooksPath=/dev/null -c commit.gpgSign=false -c merge.gpgSign=false \
    -c i18n.commitEncoding=UTF-8 "$@"
}
git fetch --quiet --no-tags -- "$source_repo" "${inputs[@]}"
assembly_git switch --quiet --detach "$base"
assembly_git merge --quiet --no-ff -m 'Assemble the pinned Unload proof' "$proof"
assembly_git merge --quiet --no-ff -m 'Adopt the pinned scheduler proposal' "$scheduler"
if [[ $with_watch == true ]]; then
  assembly_git merge --quiet --no-ff -m 'Include the pinned application watch tests' "$watch"
fi

adopt() {
  local rev=$1 patch
  shift
  for patch in "$@"; do
    git show "$rev:$pkg/$patch-candidate.patch" | git apply --index -
  done
}
adopt 27a65c48f4230a3707de5a9971b5ecabc0928f77 journal-provider registration coverage inputs
adopt "$config" config-consumer-inputs
adopt "$admission" admission-reader-inputs
adopt "$append" append-reader-inputs
adopt "$coordinator" coordinator-source-inputs
adopt "$scheduler" merged-scheduler-inputs
adopt "$checkpoint" parent-checkpoint-inputs
adopt "$digest" digest-uses-coordinator-checkpoint
adopt "$lookup" lookup-reader-inputs
adopt 0c420586593b402fbf7950f4f0b10962f2ca2423 save-encoding-integration
adopt d559d8893415d5069cf45c9d8e857956658c8738 save-update-integration
adopt 5d99ddcc077a2ba694d55957b3051f5661d97bea codec-ports-integration
adopt 44c1707ca28b3ed998ee6b1c48be791b0a37c7ee validation-errors-integration
adopt 9ec24caf303f11aa56011f196cd7a2cdc55ad7b3 load-validation-integration
adopt c2bd5e4c4d77ae96d8e423478ffb9f1e78ffa092 load-errors-integration
adopt 7d3b529def9ea44f75124f5872526786f48eab73 unload-commit-origin-integration
adopt 8088bc70a8507f3181b4c378a644044ed1dbfbc3 public-unload-broadcast-integration
adopt ea1f3efa4693cd4b2b397eaf2110bad221b3b4ec public-sandbox-target-integration
adopt "$proof" unload-target-session-integration

git diff --cached --check
tree=$(git write-tree)
if [[ $tree != "$expected_tree" ]]; then
  echo "assembled tree differs: expected $expected_tree, got $tree" >&2
  exit 1
fi
shasum -a 256 --check --quiet verification/stage1-protocol-inputs.sha256
# The final parents are the fixed base and the heads merged in full. The
# other providers contribute only their listed patches.
head=$(assembly_git commit-tree "$tree" "${parents[@]}" -m 'Assemble the fixed V3 Unload acceptance candidate')
if [[ $head != "$expected_head" ]]; then
  echo "candidate commit differs: expected $expected_head, got $head" >&2
  exit 1
fi
assembly_git update-ref --no-deref HEAD "$head" "$(git rev-parse HEAD)"
# The Stage1 archive reader also checks actual file bytes, kinds and owner
# executable bits against the committed blobs, independently of Git status.
bash scripts/python-entry.sh -B -c '
from pathlib import Path
import sys
sys.path.insert(0, "verification/experiments/stage1-protocol")
from archive import committed_inputs
record, _ = committed_inputs(Path.cwd())
if (record["commit"], record["tree"]) != tuple(sys.argv[1:]):
    raise ValueError("candidate identity changed during physical checkout verification")
print("commit", record["commit"])
print("tree  ", record["tree"])
print("files ", len(record["files"]))
' "$expected_head" "$expected_tree"
