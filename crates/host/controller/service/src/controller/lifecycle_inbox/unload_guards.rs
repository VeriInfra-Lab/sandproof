//! Synchronous ordering of the checks on the original Unload transaction.

pub(super) fn branch_then_material<E>(
    branch: impl FnOnce() -> Result<(), E>,
    material: impl FnOnce() -> Result<(), E>,
) -> Result<(), E> {
    branch()?;
    material()
}
