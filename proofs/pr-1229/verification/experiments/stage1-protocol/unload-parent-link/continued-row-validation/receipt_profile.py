"""Production dependency declarations required by the recovered receipt checker."""
PROTOCOL = 'sandproof_protocol::'
EQUALITIES = ('ActionIdentity', 'TenantId', 'SandboxId', 'OperationId', 'LogicalActionId',
              'ResourceRef', 'ResourceKind', 'ResourceId')
CALLBACK = 'WorkReceipt.validate_for.closure.Insts.CoreOpsFunctionFnOnceTupleSharedEBool'


def extend_receipt(opts):
    names = ('*::validate_for', '*::observation', '*::validate_version', 'PROTOCOL_VERSION',
             'ContractError', 'ResourceEvidence', 'ResourceKind', 'ResourceRef', 'ActionIdentity', 'WorkAction',
             'WorkOutcome', 'WorkReceipt', 'TenantId', 'SandboxId', 'OperationId', 'ResourceId', 'LogicalActionId')
    include = opts['include'] + [PROTOCOL + n for n in names]
    for name in EQUALITIES:
        t = PROTOCOL + name
        include.append(PROTOCOL + '{core::cmp::PartialEq<' + t + ',' + t + '>}::eq')
    opts['include'] = list(dict.fromkeys(include))


def receipt_names():
    return {name + '.Insts.CoreCmpPartialEq' + name + '.eq' for name in EQUALITIES} | {
        'ActionIdentity.validate_version', 'WorkOutcome.observation', 'WorkReceipt.validate_for', CALLBACK + '.call_once'}


def check_receipt_mappings(view, mappings, lib):
    check_methods(view, mappings, lib, {'sandproof_protocol.' + n: 'sandbox-protocol/src/lib.rs'
                                        for n in receipt_names()}, local=False, prefix=PROTOCOL)


def check_methods(view, mappings, lib, sources, *, local, prefix):
    for name, path in sorted(sources.items()):
        entry, = (m for m in mappings if m['lean_name'] == lib + '.' + name)
        decl, = (f for f in view['fun_decls'] if f and f['def_id'] == entry['def_id'])
        span = decl['item_meta']['span']['Untagged']['data']
        if (entry['is_local'] != local or entry['is_opaque'] or not entry['rust_name'].startswith(prefix)
                or entry['lean_file'] != lib + '/Funs.lean' or decl['item_meta']['opacity'] != 'Transparent'
                or 'Structured' not in decl['body'] or view['files'][span['file_id']]['name'] != {'Local': path}
                or (local and view['files'][span['file_id']]['contents'] is None)
                or entry['source'] != dict(file=path, begin_line=span['beg']['line'], end_line=span['end']['line'])):
            raise ValueError('different extracted protocol receipt declaration: ' + name)

PROCESS = 'capture.SourceProcessIdentity'
REQUIREMENT = 'capture.source.SourceObservationRequirement'
QUESTION = 'capture.continuation.OriginalContinueWorkRequest'
CLONE = '.Insts.CoreCloneClone.clone'
PROCESS_EQ = PROCESS + '.Insts.CoreCmpPartialEqSourceProcessIdentity.eq'


def extend_process(opts):
    mod = 'sandproof_controller_service::capture'
    process = mod + '::SourceProcessIdentity'
    for ns, name in ((mod, process), (mod + '::continuation', mod + '::continuation::OriginalContinueWorkRequest'),
                     (mod + '::source', mod + '::source::SourceObservationRequirement')):
        opts['include'].append(ns + '::{core::clone::Clone<' + name + '>}::clone')
    opts['include'] += [mod + '::{core::cmp::PartialEq<' + process + ',' + process + '>}::eq',
                        mod + '::continuation::*::source']
    opts['include'] = list(dict.fromkeys(opts['include']))


def check_process_mappings(view, mappings, lib):
    path = 'controller-service/src/capture'
    sources = {PROCESS + CLONE: path + '.rs', PROCESS_EQ: path + '.rs',
               REQUIREMENT + CLONE: path + '/source.rs', QUESTION + CLONE: path + '/continuation.rs',
               QUESTION + '.impl.source': path + '/continuation.rs'}
    check_methods(view, mappings, lib, sources, local=True, prefix='sandproof_controller_service::capture::')

CORE = 'sandbox_controller_core'
ACTIVATION_METHODS = {
    'model.EffectId.command': 'model.rs',
    'capture.continuation.OriginalContinueIdentity.activation_command': 'capture/continuation.rs',
    'model.Command.Insts.CoreCmpPartialEqCommand.eq': 'model.rs',
    'ids.SandboxId.Insts.CoreCmpPartialEqSandboxId.eq': 'ids.rs',
    'ids.VmId.Insts.CoreCmpPartialEqVmId.eq': 'ids.rs',
}


def extend_activation(opts):
    include = opts['include'] + [CORE + '::model::*::command', CORE + '::capture::continuation::*::activation_command']
    for module, name in (('model', 'Command'), ('ids', 'SandboxId'), ('ids', 'VmId')):
        owner = CORE + '::' + module
        ty = owner + '::' + name
        if module == 'ids':
            include.append(ty)
        include.append(owner + '::{core::cmp::PartialEq<' + ty + ',' + ty + '>}::eq')
    opts['include'] = list(dict.fromkeys(include))


def check_activation_mappings(view, mappings, lib):
    sources = {CORE + '.' + name: 'controller-core/src/' + path for name, path in ACTIVATION_METHODS.items()}
    check_methods(view, mappings, lib, sources, local=False, prefix=CORE + '::')
