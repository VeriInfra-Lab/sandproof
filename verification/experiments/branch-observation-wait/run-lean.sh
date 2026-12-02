#!/usr/bin/env bash
set -euo pipefail
umask 077
: "${SANDPROOF_STAGE1_STORAGE_ROOT:?use the registered proof disk}"
: "${SANDPROOF_PROOF_RUNTIME_ROOT:?use the fixed Lean runtime}"
: "${SANDPROOF_FORMAL_PACKAGES:?use the fixed Lake package checkout}"
: "${SANDPROOF_BRANCH_WAIT_MCP_ENV:?use the registered lean-lsp-mcp environment}"
: "${SANDPROOF_BRANCH_WAIT_LOCK:?use the original scoped manual lock}"
export LEAN_NUM_THREADS=1 LAKE_JOBS=4 PYTHONDONTWRITEBYTECODE=1
test -f "$SANDPROOF_BRANCH_WAIT_LOCK"
exec 9<>"$SANDPROOF_BRANCH_WAIT_LOCK"
flock -w 900 -E75 9
mkdir -m 700 .lake .tools
ln -s "$SANDPROOF_FORMAL_PACKAGES" .lake/packages
ln -s "$SANDPROOF_BRANCH_WAIT_MCP_ENV" .tools/lean-mcp
pages=(Audit LostDeadline ReplacedObservation)
targets=("${pages[@]/#/BranchObservationGuardProof.}")
bash scripts/stage1-lean-build-dev.sh "${targets[@]}" > lake.log 2>&1
for page in "${pages[@]}"; do
    lake env lean -DwarningAsError=true "BranchObservationGuardProof/$page.lean"
done > kernel.log 2>&1
/usr/bin/python3.12 -B - <<'PY' > service-input.jsonl
import hashlib,json
from pathlib import Path
paths=('Guard','Waiting','Transition','Audit','LostDeadline','ReplacedObservation')
for name in paths:
    p=Path(f'BranchObservationGuardProof/{name}.lean')
    print(json.dumps(dict(tool='lean_diagnostic_messages',arguments={'file_path':str(p)},
                          expected_sha256=hashlib.sha256(p.read_bytes()).hexdigest())))
print(json.dumps(dict(tool='exit')))
PY
.tools/lean-mcp/bin/python tools/lean_session.py < service-input.jsonl > service.log 2>&1
/usr/bin/python3.12 -B verification/experiments/branch-observation-wait/verify_service.py artifacts/lean-session.jsonl
