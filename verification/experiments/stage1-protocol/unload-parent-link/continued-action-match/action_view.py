"""Install the complete generated closure, dictionary, key and matcher on the selected row and World."""
import hashlib
import re

from action_input import HERE
from capture_action import LIB, MATCH, read

MARKER = b'-- ACTUAL MATCHER'


def mapped_body(source, name):
    match, = re.findall(rb'^def ' + re.escape(name.encode()) + rb'(?=[ \n]).*?(?=\n\n|\nend )', source, re.M | re.S)
    return match.replace(b'sandbox_controller_core.', b'').split()


def declarations(capture, variant, tools, provider):
    receipt, closure = read(capture, variant, tools)
    base = capture / 'generated' / LIB
    types = (base / 'Types.lean').read_bytes()
    funs = (base / 'Funs.lean').read_bytes()
    for name, page in (('Types.lean', types), ('Funs.lean', funs)):
        if hashlib.sha256(page).hexdigest() != receipt['generated'][LIB + '/' + name]:
            raise ValueError('action output changed during materialization: ' + name)
    for name in ('model.Command.sandbox', 'model.EffectId.command', 'model.World.logical_effect'):
        path = 'SealOwnerView.lean' if name == 'model.World.logical_effect' else 'ActionOwnerView.lean'
        if mapped_body(funs, 'sandbox_controller_core.' + name) != mapped_body(provider[path], name):
            raise ValueError('different complete generated accessor in the provider: ' + name)
    end = b'\nend ' + LIB.encode() + b'\n'
    if not all(page.endswith(end) for page in (types, funs)):
        raise ValueError('expected complete generated action modules')
    fields = b'def controller.lifecycle_inbox.source_work.full.matches_action.closure :='
    key = b'def controller.lifecycle_inbox.source_work.full.key\n'
    if types.count(fields) != 1 or funs.count(key) != 1:
        raise ValueError('expected the selected closure type and key')
    body = funs[funs.index(key):-len(end)].rstrip()
    call = closure['lean_name'].removeprefix(LIB + '.').encode()
    if body.count(call) != 2 or (b'/-- [' + MATCH.encode() + b']') not in body:
        raise ValueError('expected both the action closure declaration and dictionary use')
    template = (HERE / 'MatchedActionView.lean.in').read_bytes()
    if template.count(MARKER) != 1:
        raise ValueError('expected one generated action block')
    return template.replace(MARKER, types[types.index(fields):-len(end)].rstrip() + b'\n\n' + body)
