//! Exact metadata check for a pending branch observation.
pub(crate) const fn metadata_matches(matches: (bool, bool, bool, bool, bool)) -> bool {
    let (same_request, same_center, same_kind, same_parent, same_port) = matches;
    same_request && same_center && same_kind && same_parent && same_port
}
