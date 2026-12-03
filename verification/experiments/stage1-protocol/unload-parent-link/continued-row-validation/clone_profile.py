"""Own Rust types and derived Clone methods reachable from the complete work request."""
from receipt_profile import CLONE, check_methods

CORE = 'sandbox_controller_core'
SERVICE = 'sandproof_controller_service'
PROTOCOL = 'sandproof_protocol'

# The last column contains types carried by value without a call to their own Clone.
GROUPS = (
    (CORE + '::capture::continuation', 'controller-core/src/capture/continuation.rs',
     'CaptureWorkEndReceipt OriginalContinueIdentity', 'CaptureSealEnd CaptureWorkEnd'),
    (CORE + '::ids', 'controller-core/src/ids.rs', '', 'FsId ManifestDigest OperationId PolicyDigest SandboxId SnapshotId VmId'),
    (CORE + '::model', 'controller-core/src/model.rs', 'Endpoint FilePolicyRef Ipv4Cidr NetworkPolicy Protocol',
     'OperationKey SnapshotManifestRef'),
    (SERVICE + '::capture', 'controller-service/src/capture.rs', 'HostEpochRegistration SourceProcessIdentity', ''),
    (SERVICE + '::capture::continuation', 'controller-service/src/capture/continuation.rs', 'OriginalContinueWorkRequest', ''),
    (SERVICE + '::capture::source', 'controller-service/src/capture/source.rs',
     'SourceObservationConfig SourceObservationRequirement', ''),
    (SERVICE + '::capture::work', 'controller-service/src/capture/work.rs', 'FullCaptureWorkRequest PauseWorkRequest', ''),
    (PROTOCOL, 'sandbox-protocol/src/lib.rs', 'DeploymentId NodeId ResourceId ResourceKind ResourceRef SandboxId TenantId', ''),
    (PROTOCOL + '::internal', 'sandbox-protocol/src/internal.rs', 'NodeIdentity PositiveCounter', ''),
    (PROTOCOL + '::lifecycle::digest', 'sandbox-protocol/src/lifecycle/digest.rs', 'ContentDigest', ''),
    (PROTOCOL + '::lifecycle::identity', 'sandbox-protocol/src/lifecycle/identity.rs',
     'CaptureId ExpectedSession IncarnationId OperationBinding OperationKey RequestSequence RequestWindowId SessionId', ''),
    (PROTOCOL + '::lifecycle::manifest', 'sandbox-protocol/src/lifecycle/manifest.rs',
     'CaptureBinding VmCompatibility WritableDrive', ''),
)


def lean_type(module, name):
    return (module + '::' + name).removeprefix(SERVICE + '::').replace('::', '.')


def extend_question(opts):
    symbols = set()
    for module, _, methods, by_value in GROUPS:
        for name in (methods + ' ' + by_value).split():
            symbols.add(module + '::' + name)
        for name in methods.split():
            symbols.add(module + '::{core::clone::Clone<' + module + '::' + name + '>}::clone')
    opts['include'] = list(dict.fromkeys(opts['include'] + sorted(symbols)))


def check_clone_mappings(view, mappings, types, lib):
    for module, path, names, by_value in GROUPS:
        local = module.startswith(SERVICE)
        methods = {lean_type(module, name) + CLONE: path for name in names.split()}
        check_methods(view, mappings, lib, methods, local=local, prefix=module + '::')
        for name in names.split():
            entry, = (f for f in mappings if f['lean_name'] == lib + '.' + lean_type(module, name) + CLONE)
            expected = module + '::{impl core::clone::Clone for ' + module + '::' + name + '}::clone'
            if entry['rust_name'] != expected:
                raise ValueError('different Clone implementation: ' + name)
        for name in (names + ' ' + by_value).split():
            entry, = (t for t in types if t['rust_name'] == module + '::' + name)
            item, = (t for t in view['type_decls'] if t and t['def_id'] == entry['def_id'])
            meta = item['item_meta']
            span = meta['span']['Untagged']['data']
            if (entry['lean_name'] != lib + '.' + lean_type(module, name) or entry['lean_file'] != lib + '/Types.lean'
                    or entry['is_local'] != local or meta['opacity'] != 'Transparent'
                    or not {'Struct', 'Enum'}.intersection(item['kind'])
                    or view['files'][span['file_id']]['name'] != {'Local': path}
                    or entry['source'] != dict(file=path, begin_line=span['beg']['line'], end_line=span['end']['line'])):
                raise ValueError('different extracted work request type: ' + name)
