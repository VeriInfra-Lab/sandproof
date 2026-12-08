"""Install the complete full::key declaration from the admitted Aeneas output."""

import hashlib
import re

KEY = rb"^def controller\.lifecycle_inbox\.source_work\.full\.key\n.*?(?=\n\n(?:/-- |def ))"
KEY_DIGEST = "fd6a610da48f94b22c4cb31b134b44cda09ab9339c0fe6e128449d9b67464274"
MARKER = b"-- INSERT GENERATED full.key"


def key_body(data):
    blocks = re.findall(KEY, data, flags=re.MULTILINE | re.DOTALL)
    if len(blocks) != 1 or hashlib.sha256(blocks[0]).hexdigest() != KEY_DIGEST:
        raise ValueError("missing, ambiguous or changed generated full::key")
    return blocks[0]


def render_key(template, generated, saved_question_view):
    body = key_body(generated)
    if key_body(saved_question_view) != body:
        raise ValueError("saved-question and record projection declarations disagree")
    if template.count(MARKER) != 1:
        raise ValueError("expected a single full::key insertion point")
    return template.replace(MARKER, body)


def check_function_mapping(declarations, functions, rust_name, namespace, filename, *, has_loop=False):
    path = [{'Ident': [part, 0]} for part in rust_name.split('::')]
    declaration, = [d for d in declarations if d and d['item_meta']['name'] == path]
    if (declaration['item_meta']['opacity'] != 'Transparent' or not isinstance(declaration['body'], dict)
            or 'Structured' not in declaration['body']):
        raise ValueError('missing transparent Charon body: ' + rust_name)
    name = namespace + '.' + '.'.join(rust_name.split('::')[1:])
    expected = {name, name + '_loop', name + '_loop.body'} if has_loop else {name}
    entries = [row for row in functions if row['rust_name'] == rust_name]
    if len(entries) != len(expected) or {row['lean_name'] for row in entries} != expected:
        raise ValueError('different generated declarations for ' + rust_name)
    for entry in entries:
        if (entry['def_id'] != declaration['def_id'] or entry['lean_file'] != namespace + '/Funs.lean'
                or entry['source']['file'] != filename or entry['is_local'] is not True or entry['is_opaque'] is not False):
            raise ValueError('generated function is not the selected Charon declaration: ' + rust_name)
