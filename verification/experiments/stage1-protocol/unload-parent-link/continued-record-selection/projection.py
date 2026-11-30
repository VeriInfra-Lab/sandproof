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
