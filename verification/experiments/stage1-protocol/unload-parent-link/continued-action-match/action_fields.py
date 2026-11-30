"""Install the generated command and ownership lookups on the selected row's existing World type."""
import json
import re
import sys

from action_input import HERE
sys.path.insert(0, str(HERE.parent / 'continued-seal-owner'))
import check_seal as seal

MODEL = 'sandbox_controller_core::model::'
ORIGIN = MODEL + 'EffectOrigin'
METHODS = {
    'model.EffectId.command': MODEL + '{' + MODEL + 'EffectId}::command',
    'model.Command.sandbox': MODEL + '{' + MODEL + 'Command}::sandbox',
    'model.EffectOrigin.Insts.CoreCmpPartialEqEffectOrigin.eq':
        MODEL + '{impl core::cmp::PartialEq<' + ORIGIN + '> for ' + ORIGIN + '}::eq',
}


def action_view(captured, llbc):
    functions = json.loads(captured[seal.current_caller.MAPPING])['functions']
    bodies = []
    for name, rust in METHODS.items():
        lean = 'CaptureCallerRust.sandbox_controller_core.' + name
        entry = seal.mapping(functions, rust, lean, seal.MODULE, seal.SOURCE)
        decl, = [f for f in llbc['fun_decls'] if f and f['def_id'] == entry['def_id']]
        span = decl['item_meta']['span']['Untagged']['data']
        if (decl['item_meta']['opacity'] != 'Transparent' or 'Structured' not in decl['body']
                or llbc['files'][span['file_id']]['name'].get('Local') != seal.SOURCE
                or (span['beg']['line'], span['end']['line']) != (entry['source']['begin_line'], entry['source']['end_line'])):
            raise ValueError('different actual command or owner declaration: ' + rust)
        pattern = rb'^def ' + re.escape(name.encode()) + rb'(?=[ \n]).*?(?=\n\n)'
        body, = re.findall(pattern, captured[seal.MODULE], re.M | re.S)
        bodies.append(body)
    return (b'import SandproofSourceOrigin.Funs\n\nopen Aeneas Aeneas.Std Result Error\n'
            b'namespace SandproofSourceOriginRust.sandbox_controller_core\n' +
            b'\n\n'.join(bodies) + b'\n\nend SandproofSourceOriginRust.sandbox_controller_core\n')


def compose(provider, captured, llbc):
    if provider[seal.MODULE] != captured[seal.MODULE]:
        raise ValueError('expected the same complete CaptureCaller as the Seal proof')
    added = {'ActionOwnerView.lean': action_view(captured, llbc),
             'ActionOwnerFields.lean': (HERE / 'ActionOwnerFields.lean.in').read_bytes()}
    if added.keys() & provider.keys():
        raise ValueError('action fields shadow existing modules')
    return seal.history.select(provider | added, 'ActionOwnerFields')
