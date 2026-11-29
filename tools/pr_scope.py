"""Read the reviewed PR checklist as data. No shell commands in the checklist."""
import json
import re

if __package__:
    from .check_kvm_host import unique_keys
else:
    from check_kvm_host import unique_keys

IDENT = r'[A-Za-z_][A-Za-z_0-9]*'
NAME = r'[A-Za-z0-9_][A-Za-z0-9_-]*'
RUST = re.compile(rf'({NAME})/(lib|(?:test|bin):{NAME}) ({IDENT}(?:::{IDENT})*)')
LEAN = re.compile(rf'(?:{NAME}/)*{IDENT}\.lean')
FENCE = re.compile(r'^\x60{3}sandproof-scope[ \t]*\n(.*?)^\x60{3}[ \t]*$', re.M | re.S)


def checklist(body):
    if not isinstance(body, str):
        raise ValueError('expected a PR body')
    blocks = FENCE.findall(body.replace('\r\n', '\n'))
    if len(blocks) != 1:
        raise ValueError('include exactly one sandproof-scope JSON block from the PR template')
    plan = json.loads(blocks[0], object_pairs_hook=unique_keys)
    if not isinstance(plan, dict) or set(plan) != {'change', 'impact', 'rust', 'lean', 'other'}:
        raise ValueError('expected change, impact, rust, lean and other in sandproof-scope')
    for field in ('change', 'impact'):
        if not isinstance(plan[field], str) or not plan[field].strip():
            raise ValueError(f'explain {field} in the checklist')
    for field in ('rust', 'lean', 'other'):
        values = plan[field]
        if (not isinstance(values, list) or any(not isinstance(v, str) or not v.strip() for v in values)
                or len(set(values)) != len(values)):
            raise ValueError(f'{field} requires a list of distinct nonempty strings')
    for test in plan['rust']:
        if not RUST.fullmatch(test):
            raise ValueError(f'invalid Rust selection: {test}')
    for page in plan['lean']:
        if not LEAN.fullmatch(page):
            raise ValueError(f'invalid Lean page: {page}')
    return plan
