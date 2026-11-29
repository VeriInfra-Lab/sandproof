#!/usr/bin/env bash
# Materialize one of the published, tested V3 candidate trees in a fresh checkout.
set -euo pipefail

# Columns are the final proof PR, watch selection, assembled commit and tree.
catalog() {
  cat <<'CANDIDATES'
1107 proof 735eaf9748b2f23e3b30b6a3184a5c47861c8ae1 571e7253308ef4c0a2622d74d91e5ac4e8e68a09
1107 watch 43f185b1fcdf5a6496f7a8bae607e93f666c97c2 c32e64f89583a1f704bb6252823f2918574cb899
1110 proof d59516f190315ae50d8a8571d51b79b3b35a9d1d bbad1b1ccdbab9c145b8aa60487731168adafe0a
1110 watch 182643967340d1efcedd77e6a41090017b430d6b d37e03d3ae1192549fae0737635fa84a27d023cd
1111 proof 8460ede86b33bf0a06cb450a055f466527f16952 fd91309888b7a957393141ca19cd69f2e8c9e273
1111 watch 4724777f1ca1cd60b9c8970c350740bfde9001da 6b3d80df414fe62ac7b08f127d0e2228370577e3
1112 proof 7818bd16d654835a136542d177b7ac51302c8306 71a579e97e908cf0d19c0d002ffca538283b4519
1112 watch 2d18bd8d06168e55a6035e3ec5d1817bdf15551b 0c41e7f8f50838e70fe7b51a329d89052e0a4e8e
1113 proof e2fabe52a483fb2743e2e5d7e024b8b4450ef5e7 007cd8be748187f9a2a21a74ada12bcf72bcabfa
1113 watch 49b6b976a2e8f7a513ccfccca6a7934bf0c2181c d0b23e1da9489a075adfe0b55fef0fad998e121e
1114 proof 675afdb2d0c8eebe7445369c10bfc31ba6c62061 caf5907eb0f1712e64dff609dcb3bb02dac48ca3
1114 watch 2115b2c6e131150050932542b787af209d634cda 7c26a0fa1068b50bfd3bc5bed70ced17aa068cf9
1115 proof f944653994f5cb1c192c31d2dff877a764fd01f7 a37b2535faca66fcd8682b60499aa232420923ef
1115 watch c16499adac14b139b0fb3c3666a1041c13609371 83e04b847d96b00d209f0e8d07ece5d4c407ce7d
1116 proof 850c49a016b7595cd680422358b396df0fd70fdd 5b61a627ce73c9eadebec9010b9487caaa18d487
1116 watch 4ed7cf621f853a7985df1cae52ff80ae12aeddfb b7c3c3038964c6b3c97250fc35ada8f56b0e5e14
1116 refusal-watch 61ddc7b13c8dc95346b3984d2e8e45041f827684 f1e32061209b17664060b4cde28b1452032db3cb
1117 refusal-watch 277eece90bce22efb371c5c3174cdaed13673811 d969e2a804e37c43824f8c0b1691aa2b562ebb3c
1118 refusal-watch 111ba960395b3e326d6be40a54887e5afe22f934 a8bb8df064c54dc62f2c58162fe3fad2104b2b48
1119 refusal-watch 70eb4cfbfb07d3f3fd0931f9cf3b707aa0f064b3 6a11a1fdfbfbffc86b4b869d526d0be336576c57
1120 refusal-watch e92d058de3deca268519742f7d204de35343be76 8ffb23d02a7e862005c33d8217cd919e991c6dd1
CANDIDATES
}

usage() {
  echo "usage: bash $0 [--through PR] [--with-watch | --with-refusal-watch] NEW_DIRECTORY [LOCAL_GIT_REPOSITORY]" >&2
  echo "       bash $0 --list" >&2
  exit 2
}
if [[ $# == 1 && $1 == --list ]]; then
  catalog
  exit
fi
through=1107
variant=proof
include_refusal=false
while [[ $# -gt 0 ]]; do
  case $1 in
    --with-watch) [[ $variant == proof ]] || usage; variant=watch; shift ;;
    --with-refusal-watch) [[ $variant == proof ]] || usage; variant=watch; include_refusal=true; shift ;;
    --through)
      case ${2:-} in 1107|1110|1111|1112|1113|1114|1115|1116|1117|1118|1119|1120) through=$2 ;; *) usage ;; esac
      shift 2 ;;
    --) shift; break ;;
    --*) usage ;;
    *) break ;;
  esac
done
if [[ $include_refusal == true ]] && (( through < 1116 )); then usage; fi
if (( through >= 1117 )) && [[ $include_refusal != true ]]; then
  echo "the published candidates from #1117 require --with-refusal-watch" >&2
  usage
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
refusal_watch=298eaac112d4ff00d7585cf24717b1b3c7730f40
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
if [[ $variant == watch ]]; then
  inputs+=("$watch")
  parents+=(-p "$watch")
fi
if [[ $include_refusal == true ]]; then inputs+=("$refusal_watch"); fi

retained=d5c0c85fb74a8f29881248c9e180ae6b4d2b9a92
mapped=9d9f575b265570851141f5c7334a285c29405626
destroy=87a382ee9d1eefa10576113d54814ef1f6fa8e8f
release_guard=7642636cc24dc62d61a38713f8f9b68e7312c5fc
postguard=b898d48ce44a33893e6a3f218c175587e5a8dc47
first_session=17580a0b507b07ff7b5698a782b0ccd4ebc62c03
late_create=b6dd0eaef1e9074563dff09b35559c5f8eac5940
entry_reader=233ce0f53b86ef3cd88fbfa1313ef88faa0713bc
first_replay=b7a44f91b102928d8810c3f4736e1718e7abcd1c
other_session=faf143deba0d402f7230cfd6e7fedcb4ecf2ff95
existing_destroy=2a53b03e6c7a5466fbc1667bfc84dcae5cf79599
if (( through >= 1117 )); then inputs+=("$entry_reader"); fi
# Each proof tip already contains its preceding proof commits.
case $through in
  1110) inputs+=("$retained") ;;
  1111) inputs+=("$mapped") ;;
  1112) inputs+=("$destroy") ;;
  1113) inputs+=("$release_guard") ;;
  1114) inputs+=("$postguard") ;;
  1115) inputs+=("$first_session") ;;
  1116|1117) inputs+=("$late_create") ;;
  1118) inputs+=("$first_replay") ;;
  1119) inputs+=("$other_session") ;;
  1120) inputs+=("$existing_destroy") ;;
esac

# Leave a partially assembled checkout available for inspection on failure.
# The native suite checks directory ownership and write permissions before building.
umask 077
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
if [[ $variant == watch ]]; then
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

# Check each intermediate tree and its fixed parents before using it as a base.
finish_stage() {
  local stage=$1 date=$2 subject=$3
  shift 3
  read -r expected_head expected_tree < <(catalog | awk -v pr="$stage" -v v="$variant" \
    '$1 == pr && $2 == v {print $3, $4}')
  git diff --cached --check
  local tree head
  tree=$(git write-tree)
  if [[ $tree != "$expected_tree" ]]; then
    echo "assembled tree differs at #$stage: expected $expected_tree, got $tree" >&2
    exit 1
  fi
  shasum -a 256 --check --quiet verification/stage1-protocol-inputs.sha256
  head=$(GIT_AUTHOR_DATE="$date" GIT_COMMITTER_DATE="$date" assembly_git commit-tree "$tree" "$@" -m "$subject")
  if [[ $head != "$expected_head" ]]; then
    echo "candidate commit differs at #$stage: expected $expected_head, got $head" >&2
    exit 1
  fi
  assembly_git update-ref --no-deref HEAD "$head" "$(git rev-parse HEAD)"
}

finish_stage 1107 "$GIT_AUTHOR_DATE" 'Assemble the fixed V3 Unload acceptance candidate' "${parents[@]}"

extend_stage() {
  local stage=$1 date=$2 subject=$3 patch=$4 tip=$5
  shift 5
  assembly_git cherry-pick --no-commit "$@" "$tip"
  git apply --index "$pkg/$patch-integration-candidate.patch"
  finish_stage "$stage" "$date" "$subject" -p HEAD -p "$tip"
}

if (( through >= 1110 )); then
  extend_stage 1110 2026-11-28T22:04:42Z 'Assemble the Unload no-revocation proof' \
    unload-retained-routes "$retained" ce735349f79210349c239df3478140d03de85993
fi
if (( through >= 1111 )); then
  extend_stage 1111 2026-11-28T22:24:54Z 'Assemble the validated Unload mapping proof' \
    validated-unload-mapping "$mapped"
fi
if (( through >= 1112 )); then
  extend_stage 1112 2026-11-28T22:54:20Z 'Assemble the retained Destroy proof' \
    retained-destroy "$destroy" 10c8410b821b9db37ef4b4070e2a6b0b93637852
fi
if (( through >= 1113 )); then
  extend_stage 1113 2026-11-28T23:38:00Z 'Assemble the Destroy release guard proof' \
    destroy-release-guard "$release_guard"
fi
if (( through >= 1114 )); then
  extend_stage 1114 2026-11-29T00:15:00Z 'Assemble the Destroy post-guard proof' \
    destroy-postguard "$postguard"
fi

if (( through >= 1115 )); then
  extend_stage 1115 2026-11-29T00:48:00Z 'Assemble the first-session Destroy proof' \
    destroy-first-session "$first_session"
fi

if (( through >= 1116 )); then
  extend_stage 1116 2026-11-29T01:10:00Z 'Assemble the terminal Create proof' \
    late-create "$late_create"
fi

if [[ $include_refusal == true ]]; then
  git merge-base --is-ancestor "$watch" "$refusal_watch"
  git diff --binary "$watch" "$refusal_watch" | git apply --index -
  variant=refusal-watch
  finish_stage 1116 2026-11-29T01:27:00Z 'Assemble the terminal Create proof with both-route Unload refusal tests' \
    -p HEAD -p "$refusal_watch"
fi

if (( through >= 1117 )); then
  adopt "$entry_reader" entry-validation-coordinator-input
  finish_stage 1117 2026-11-29T01:45:00Z 'Recheck entry validation on the combined coordinator candidate' -p HEAD
fi
if (( through >= 1118 )); then
  extend_stage 1118 2026-11-29T02:10:00Z 'Assemble the first-Destroy tombstone replay proof' \
    first-destroy-replay "$first_replay"
fi
if (( through >= 1119 )); then
  extend_stage 1119 2026-11-29T02:38:00Z 'Assemble the other-session recording frame proof' \
    other-session-frame "$other_session"
fi
if (( through >= 1120 )); then
  extend_stage 1120 2026-11-29T03:10:00Z 'Assemble the existing-session Destroy proof' \
    existing-destroy "$existing_destroy"
fi

# The Stage1 archive reader also checks actual file bytes, kinds and owner
# executable bits against the committed blobs, independently of Git status.
bash scripts/python-entry.sh -B -c '
from pathlib import Path
import sys
sys.path.insert(0, "verification/experiments/stage1-protocol")
from archive import committed_inputs
if int(sys.argv[3]) >= 1117:
    from sqlite_convergence import inventory
    inventory(Path.cwd())
record, _ = committed_inputs(Path.cwd())
if (record["commit"], record["tree"]) != tuple(sys.argv[1:3]):
    raise ValueError("candidate identity changed during physical checkout verification")
print("commit", record["commit"])
print("tree  ", record["tree"])
print("files ", len(record["files"]))
' "$expected_head" "$expected_tree" "$through"
