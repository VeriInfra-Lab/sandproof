"""Install the registered Option constructor and its FnOnce adapter for the continued reader."""
import re
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-row-validation'))
from joint_view import LIB, function_provider, modules

SOME = 'core.option.Option.Some.constructor'
CALL = 'P.Insts.CoreOpsFunctionFnOnceTupleTOption.call_once'
OPTIONS = HERE.parents[1] / 'unload-continued-observation/proof-inputs/SandproofUnloadContinuedReady/FunsExternal.lean.in'


def ready_functions(signatures):
    calls = dict(signatures)
    for symbol, signature in ((SOME, '{T : Type} : T → Result (Option T)'),
                              (CALL, '{T : Type} : T → Result (Option T) → T → Result (Option T)')):
        if calls.pop(symbol) != signature:
            raise ValueError('different compiler inventory for ' + symbol)
    # The compiler inventory prints the callback without parentheses. The Rust
    # FnOnce dictionary's function field checks the registered adapter's complete type.
    definitions = []
    provider = OPTIONS.read_text()
    for symbol in (SOME, CALL):
        definition, = re.findall(r'(?m)^def ' + re.escape(symbol) + r' \{T : Type\}[^\n]*$', provider)
        definitions.append(definition)
    map_name = 'core.option.Option.map'
    map_sig = ('{T : Type} {U : Type} {F : Type} (opsfunctionFnOnceFTupleTUInst : '
               'core.ops.function.FnOnce F T U) : Option T → F → Result (Option U)')
    if calls.pop(map_name) != map_sig:
        raise ValueError('different Option map call in returned evidence')
    map_def, = re.findall(r'(?ms)^def core\.option\.Option\.map\b.*?(?=\n\s*\n)', provider)
    definitions.append(map_def.rstrip())
    bounded, = re.findall(r'(?m)^def toStr \(text : String\)\n[^\n]+\n  Aeneas.Std.toStr text bounded$', provider)
    definitions.append(bounded)
    marker = ('namespace ' + LIB + '\n').encode()
    ordinary = function_provider(calls)
    if ordinary.count(marker) != 1:
        raise ValueError('unexpected joint-row namespace')
    return ordinary.replace(marker, marker + ('\n' + '\n'.join(definitions) + '\n').encode())


def bind_in_name(data):
    """Apply #1210's reversible ArrayT1 declaration/use spelling in this view alone."""
    rust = b'ArrayT1.Insts.RusqliteParamsParams.__bind_in'
    lean = b'ArrayT1.Insts.RusqliteParamsParams.bindIn'
    if data.count(rust) != 1 or lean in data:
        raise ValueError('unexpected ArrayT1 Params binder in joint reader')
    return data.replace(rust, lean)


def ready_modules(folder, reviewed, *, functions=ready_functions):
    files = modules(folder, reviewed, functions=functions)
    for name in (LIB + '/Funs.lean', LIB + '/FunsExternal.lean'):
        files[name] = bind_in_name(files[name])
    name = LIB + '/TypesExternal.lean'
    reader_types = (OPTIONS.parent / 'TypesExternal.lean.in').read_text()
    aliases = []
    for symbol in ('core.error.Error', 'core.fmt.Display', 'core.fmt.Formatter', 'core.fmt.Error', 'core.fmt.Debug'):
        line = 'abbrev ' + symbol + ' := SandproofFoundationsRust.' + symbol
        if reader_types.splitlines().count(line) != 1:
            raise ValueError('different registered formatter type: ' + symbol)
        aliases.append(line)
    view = files[name].decode()
    end = 'end ' + LIB + '\n'
    if not view.startswith('import Aeneas\n') or not view.endswith(end):
        raise ValueError('different generated type environment')
    files[name] = (view.replace('import Aeneas\n', 'import SandproofFoundations.TypesExternal\n', 1)
                   .removesuffix(end) + '\n'.join(aliases) + '\n' + end).encode()
    return files
