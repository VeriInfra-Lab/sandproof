"""Bind the joint callback's Option calls to the registered standard-library definitions."""
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-outbox-gate'))
from reader_view import LIB, ready_functions, ready_modules
from joint_view import OPTIONS

IS_NONE_OR = 'core.option.Option.is_none_or'


def row_modules(folder, reviewed):
    files = ready_modules(folder, reviewed)
    name = LIB + '/FunsExternal.lean'
    text = files[name].decode()
    # Only these polymorphic definitions are used from V0. Its separate generated
    # WorkOutcome has the same globally named Aeneas discriminant instance.
    library = HERE.parents[3] / 'aeneas/foundations/SandproofFoundations/FunsExternal.lean'
    source = library.read_text()
    definitions = []
    for symbol in sorted(OPTIONS | {IS_NONE_OR}):
        definition, = re.findall(r'(?ms)^def ' + re.escape(symbol) + r'\b.*?(?=\n\s*\n)', source)
        definitions.append(definition)
    imports = 'import SandproofFoundations.FunsExternal\n'
    if text.count(imports) != 1:
        raise ValueError('different joint external library imports')
    text = text.replace(imports, 'open Aeneas Aeneas.Std\nnamespace SandproofFoundationsRust\n' +
                        '\n\n'.join(definitions) + '\nend SandproofFoundationsRust\n')
    field = '  core_option_Option_is_none_or {T : Type} {T1 : Type} (opsfunctionFnOnceT1TupleTBoolInst : core.ops.function.FnOnce T1 T Bool) : Option T → T1 → Result Bool\n'
    alias = 'abbrev ' + IS_NONE_OR + ' [r : Representations] [io : @Calls r] := @Calls.core_option_Option_is_none_or r io\n'
    if text.count(field) != 1 or text.count(alias) != 1:
        raise ValueError('different Option::is_none_or inventory')
    files[name] = text.replace(field, '').replace(alias, 'abbrev ' + IS_NONE_OR +
                      ' := @SandproofFoundationsRust.' + IS_NONE_OR + '\n').encode()
    return files

def receipt_functions(signatures):
    calls = dict(signatures)
    string_eq = 'alloc.string.String.Insts.CoreCmpPartialEqString.eq'
    none_or = ('{T : Type} {T1 : Type} (opsfunctionFnOnceT1TupleTBoolInst : '
               'core.ops.function.FnOnce T1 T Bool) : Option T → T1 → Result Bool')
    for name, sig in ((IS_NONE_OR, none_or), (string_eq, ': String → String → Result Bool')):
        if calls.pop(name) != sig:
            raise ValueError('different protocol library signature for ' + name)
    marker = ('end ' + LIB + '\n').encode()
    data = ready_functions(calls)
    if not data.endswith(marker):
        raise ValueError('different protocol provider namespace')
    aliases = ''.join('abbrev ' + n + ' := @SandproofFoundationsRust.' + n + '\n' for n in (IS_NONE_OR, string_eq))
    return data.removesuffix(marker) + aliases.encode() + marker


def receipt_modules(folder, reviewed, *, functions=receipt_functions):
    files = ready_modules(folder, reviewed, functions=functions)
    name = LIB + '/Types.lean'
    first = ('import ' + LIB + '.TypesExternal\n').encode()
    if files[name].count(first) != 1:
        raise ValueError('different joint type imports')
    # Elaborate the frozen V0 types first so Lean allocates distinct instance names.
    files[name] = files[name].replace(first, first + b'import SandproofFoundations.Types\n')
    return files
