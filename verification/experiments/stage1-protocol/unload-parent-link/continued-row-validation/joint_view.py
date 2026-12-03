"""Materialize complete generator modules with explicit external types and per-symbol calls."""
import hashlib
import re
from pathlib import Path

from capture_row import BINDING, HERE, LIB, VALIDATE
from row_input import ROOT


def external_signatures(data):
    # Only inspect the signatures in the compiler's inventory. These files are never imported.
    declarations = re.findall(rb'^axiom\s+([\w.]+)\s*(.*?)(?=\n\s*\n|\nend |\Z)', data, re.M | re.S)
    if len(declarations) != len(re.findall(rb'^axiom\b', data, re.M)):
        raise ValueError('unrecognized external declaration')
    result = {n.decode(): ' '.join(sig.decode().split()) for n, sig in declarations}
    if len(result) != len(declarations):
        raise ValueError('duplicate compiler external')
    return result


def field_name(name):
    return name.replace('.', '_')


def type_provider(signatures):
    row_cursor = 'rusqlite.row.MappedRows'
    if not signatures or any(sig != ('(F : Type) : Type' if n == row_cursor else ': Type')
                             for n, sig in signatures.items()):
        raise ValueError('unexpected external type signature')
    fields = ''.join('  ' + field_name(name) + (' : Type → Type\n' if name == row_cursor else ' : Type\n')
                     for name in signatures)
    names = ''.join('abbrev ' + name + ' [r : Representations] := r.' + field_name(name) + '\n' for name in signatures)
    return ('import Aeneas\n\nnamespace ' + LIB + '\n\nclass Representations where\n' + fields + '\n' + names +
            '\nend ' + LIB + '\n').encode()


OPTIONS = {
    'core.option.Option.is_some_and', 'core.option.Option.as_ref',
    'core.option.Option.Insts.CoreOpsTry_traitTry.branch',
    'core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionInfallible.from_residual',
}
AND_THEN = 'core.option.Option.and_then'
OPTION_EQ = 'core.option.Option.Insts.CoreCmpPartialEqOption.eq'
SHIM = 'P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffOptionOriginalContinuation.call_once'


def function_provider(signatures):
    fixed = OPTIONS | {AND_THEN, SHIM, OPTION_EQ}
    if not fixed <= signatures.keys():
        raise ValueError('missing typed Rust option or continuation interface')
    calls = {n: sig for n, sig in signatures.items() if n not in fixed}
    fields = ''.join('  ' + field_name(n) + ' ' + sig + '\n' for n, sig in calls.items())
    names = ''.join('abbrev ' + n + ' [r : Representations] [io : @Calls r] := @Calls.' + field_name(n) +
                    ' r io\n' for n in calls)
    library = ''.join('abbrev ' + n + ' := @SandproofFoundationsRust.' + n + '\n' for n in sorted(OPTIONS))
    registered = HERE.parents[1] / 'source-origin/FunsExternal.lean.in'
    eq = re.findall(r'(?ms)^def ' + re.escape(OPTION_EQ) + r'\b.*?(?=\n\s*\n)', registered.read_text())
    if len(eq) != 1:
        raise ValueError('expected the registered Option equality definition')
    return (f'import {LIB}.Types\nimport SandproofFoundations.FunsExternal\n\nopen Aeneas Aeneas.Std\nnamespace {LIB}\n\n'
            + 'class Calls [Representations] where\n' + fields + '\n' + names + '\n' + library + '\n' +
            eq[0] + '\n\n' + (HERE / 'OptionCalls.lean.in').read_text() + '\nend ' + LIB + '\n').encode()


def parameterized(data, stem):
    marker = ('namespace ' + LIB + '\n').encode()
    if data.count(marker) != 1:
        raise ValueError('unreviewed generator namespace')
    binders = b'\nvariable [Representations]' + (b' [Calls]' if stem == 'Funs' else b'') + b'\n'
    data = data.replace(marker, marker + binders)
    if stem == 'Funs':
        # Aeneas impl_def constructs the dictionary before Lean generalizes section
        # variables. Bind the two parameters on its declaration, leaving its value intact.
        data = re.sub(rb'(?m)^(impl_def\s+[\w.]+)(\s*:)', rb'\1 [Representations] [Calls]\2', data)
        # The Unload pattern binds a variable called capture. Resolve the two
        # module-qualified constants in this declaration to their original names.
        start, stop = (('/-- [' + name + ']:').encode() for name in (BINDING, VALIDATE))
        if data.count(start) != 1 or data.count(stop) != 1 or data.index(start) >= data.index(stop):
            raise ValueError('expected the adjacent Full binding and row validator')
        before, binding = data.split(start)
        binding, after = binding.split(stop)
        names = ('capture.work.FullCaptureWorkRequest.valid',
                 'capture.SourceProcessIdentity.Insts.CoreCmpPartialEqSourceProcessIdentity')
        if any(binding.count(name.encode()) != 1 for name in names):
            raise ValueError('expected exactly the two qualified names inside Full binding')
        notation = ''.join(f'local notation "{n}" => _root_.{LIB}.{n}\n' for n in names)
        data = before + b'section\n' + notation.encode() + b'\n' + start + binding + b'end\n\n' + stop + after
    return data


def modules(raw, reviewed, *, functions=function_provider):
    source = raw / 'generated' / LIB
    def generated(name):
        data = (source / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != reviewed[f'{LIB}/{name}']:
            raise ValueError('changed generated proof input: ' + name)
        return data
    files = {f'{LIB}/{stem}.lean': parameterized(generated(stem + '.lean'), stem)
             for stem in ('Types', 'Funs')}
    for stem, make in (('Types', type_provider), ('Funs', functions)):
        inventory = external_signatures(generated(stem + 'External_Template.lean'))
        files[f'{LIB}/{stem}External.lean'] = make(inventory)
    return files


def common_files():
    foundation = Path('verification/aeneas/foundations/SandproofFoundations')
    files = {'SandproofFoundations/' + n + '.lean': (ROOT / foundation / (n + '.lean')).read_bytes()
             for n in ('Types', 'TypesExternal', 'IdentifierLibrary', 'FunsExternal')}
    files['SandboxModel/ProofAuditCommand.lean'] = (ROOT / 'SandboxModel/ProofAuditCommand.lean').read_bytes()
    return files
