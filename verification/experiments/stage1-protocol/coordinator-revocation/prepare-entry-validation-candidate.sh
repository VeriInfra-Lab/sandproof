#!/usr/bin/env bash
# Reproduce the reviewed entry-validation trial from the #1116 + #1109 candidate.
set -euo pipefail
if [[ $# != 2 ]]; then
  echo "usage: bash $0 COMBINED_CHECKOUT NEW_DIRECTORY" >&2
  exit 2
fi
umask 077
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
patch_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
source_repo=$(cd -- "$1" && pwd -P)
base=61ddc7b13c8dc95346b3984d2e8e45041f827684
if [[ $(git -C "$source_repo" rev-parse HEAD) != "$base" ]]; then
  echo "expected the combined #1116 --with-refusal-watch candidate" >&2
  exit 1
fi
mkdir -- "$2"
cd -- "$2"
git init --quiet --template= --object-format=sha1 .
git config core.autocrlf false
# SQLite admission follows the reviewed capture through the combined candidate’s Git parents.
git fetch --quiet --no-tags -- "$source_repo" "$base"
git -c core.hooksPath=/dev/null switch --quiet --detach "$base"
git apply --index "$patch_dir/entry-validation-coordinator-input-candidate.patch"
git diff --cached --check
tree=$(git write-tree)
[[ $tree == d969e2a804e37c43824f8c0b1691aa2b562ebb3c ]] || { echo "unexpected trial tree" >&2; exit 1; }
shasum -a 256 --check --quiet verification/stage1-protocol-inputs.sha256
export GIT_AUTHOR_NAME='Sandproof candidate assembly' GIT_AUTHOR_EMAIL='assembly@sandproof.invalid'
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export GIT_AUTHOR_DATE=2026-11-29T01:45:00Z GIT_COMMITTER_DATE=2026-11-29T01:45:00Z
head=$(git -c commit.gpgSign=false -c i18n.commitEncoding=UTF-8 commit-tree "$tree" -p "$base" \
  -m 'Recheck entry validation on the combined coordinator candidate')
[[ $head == 277eece90bce22efb371c5c3174cdaed13673811 ]] || { echo "unexpected trial commit" >&2; exit 1; }
git update-ref --no-deref HEAD "$head" "$base"
bash scripts/python-entry.sh -B -c '
from pathlib import Path
import sys
sys.path.insert(0, "verification/experiments/stage1-protocol")
from archive import committed_inputs
from sqlite_convergence import inventory
inventory(Path.cwd())
record, _ = committed_inputs(Path.cwd())
if (record["commit"], record["tree"]) != tuple(sys.argv[1:]):
    raise ValueError("physical checkout differs from the entry-validation trial")
print(record["commit"], record["tree"], len(record["files"]), "files")
' "$head" "$tree"
