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
    path = 'sandbox-protocol/src/lib.rs'
    for name in sorted(receipt_names()):
        entry, = (m for m in mappings if m['lean_name'] == lib + '.sandproof_protocol.' + name)
        decl, = (f for f in view['fun_decls'] if f and f['def_id'] == entry['def_id'])
        span = decl['item_meta']['span']['Untagged']['data']
        if (entry['is_local'] or entry['is_opaque'] or not entry['rust_name'].startswith(PROTOCOL)
                or entry['lean_file'] != lib + '/Funs.lean' or decl['item_meta']['opacity'] != 'Transparent'
                or 'Structured' not in decl['body'] or view['files'][span['file_id']]['name'] != {'Local': path}
                or entry['source'] != dict(file=path, begin_line=span['beg']['line'], end_line=span['end']['line'])):
            raise ValueError('different extracted protocol receipt declaration: ' + name)
