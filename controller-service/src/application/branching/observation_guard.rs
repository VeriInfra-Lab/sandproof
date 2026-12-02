//! Exact metadata check for a pending branch observation.
pub(crate) const fn metadata_matches(
    same_request: bool,
    same_center: bool,
    same_kind: bool,
    same_parent: bool,
    same_port: bool,
) -> bool {
    same_request && same_center && same_kind && same_parent && same_port
}
