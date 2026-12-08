#[path = "unload_guards.rs"]
mod unload_guards;

pub fn run_guards<E>(
    branch: impl FnOnce() -> Result<(), E>,
    material: impl FnOnce() -> Result<(), E>,
) -> Result<(), E> {
    unload_guards::branch_then_material(branch, material)
}
