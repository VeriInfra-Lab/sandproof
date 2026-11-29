"""Names of same-repository PR heads eligible for main promotion."""
import re


def is_integration_source(ref, sha):
    return ref == 'integration' or (
        isinstance(sha, str) and re.fullmatch(r'[0-9a-f]{40}', sha) is not None
        and ref == 'promotion/' + sha)
