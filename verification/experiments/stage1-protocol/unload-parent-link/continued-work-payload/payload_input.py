"""Inputs of the two independent payload mutations and the shared SQLite reader."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
WORKER = 'requires-worker'
POLICY = 'wrong-file-policy'
SWAP = 'swap-receipt-bindings'
CASES = ('original', WORKER, POLICY, SWAP, 'restored')
FULL = Path('controller-service/src/controller/lifecycle_inbox/source_work/full.rs')
CALLER = FULL.with_suffix('') / 'continuation.rs'
TESTS = FULL.parent / 'tests.rs'
WORLD = Path('controller-core/src/model.rs')
GETTER = b'    pub fn full_capture(&self) -> Option<&FullCaptureWorkRequest> {\n        Some(&self.capture.as_ref()?.full)\n    }'
EXTRA = b'        self.capture.as_ref()?.worker.as_ref()?;\n'
FILE_FIELD = b'        row.file_policy,\n'
OTHER_FILE = (b'        core::FilePolicyRef { digest: core::PolicyDigest::new('
              b'row.file_policy.digest.value() ^ 1) },\n')
KEY_ACCESS = b'''
#[cfg(test)]
pub(super) fn proof_work_key(record: &SourceWorkRecord) -> Option<core::OperationKey> {
    key(record)
}
'''
WORLD_FIXTURE = b'''
impl World {
    #[doc(hidden)]
    pub fn proof_without_recovered_sandbox(&self, sandbox: SandboxId) -> Self {
        let mut copy = self.clone();
        copy.sandboxes.retain(|key, _| *key != sandbox);
        copy
    }
}
'''


def variant(full, caller, case):
    if case not in CASES or full.count(GETTER) != 1:
        raise ValueError('expected the complete Full accessor and a known case')
    start = caller.index(b'pub(in crate::controller) fn work(')
    end = caller.index(b'\nfn action_record', start)
    body = caller[start:end]
    if body.count(FILE_FIELD) != 1 or OTHER_FILE in body:
        raise ValueError('expected the retained sandbox file policy in the work constructor')
    if case == WORKER:
        full = full.replace(GETTER, GETTER.replace(b'        Some(', EXTRA + b'        Some('))
    if case == POLICY:
        caller = caller[:start] + body.replace(FILE_FIELD, OTHER_FILE) + caller[end:]
    return full, caller
