//! Pure guard decisions for the 4 `DeltaBox` extension callback sites in the
//! durable host controller.
//!
//! Keeping these predicates pure (plain booleans and enums, zero SQLite/IO)
//! allows Charon/Aeneas extraction and `L3:KernelProved` verification in Lean 4
//! that Mode 1 kernel mode deterministically takes `NoOp` while active `DeltaBox`
//! protections are never bypassed.
//!
//! ## Exact Granularity (Per-Sandbox vs Store-Wide Per-Table Registration)
//! - **Store-wide per-table registration** (`branching_registered`,
//!   `checkpoint_registered`, `has_fenced_exit_schema`): checked via
//!   `sqlite_master` table existence across the controller `SQLite` store. In
//!   Mode 1 kernel mode no `DeltaBox` tables are ever created, so all table flags
//!   are `false` store-wide; once a `DeltaBox` feature table is registered in
//!   the store, its table-registration flag is `true` for all sessions in that
//!   store.
//! - **Per-sandbox / per-session** (`is_unload`, `has_roster`, `has_local`,
//!   `native_retired`, `has_incarnation`, `has_release_witness`, `has_release`,
//!   `confirmed`, `has_backing`, and the inside-arm `needs_native_retirement`
//!   fence lookup): scoped to the individual sandbox/session/operation.
//! - **Short-circuit ordering**: unverified `DeltaBox` helpers such as
//!   `checkpoint_material::fenced_exit::needs_native_retirement` NEVER run
//!   before `decide_window_terminal_hooks` or `decide_native_retirement_hook`;
//!   Mode 1 kernel mode (`has_fenced_exit_schema = false`) or missing local/release/
//!   incarnation prerequisites deterministically short-circuit to `NoOp` first.

/// Branch-leg decision at `StandardRecord::check_before_commit` on `Unload`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordingUnloadBranchAction {
    NoOp,
    SaveFrozenBranchRoster,
    CheckParentUnload,
}

/// Checkpoint-material-leg decision at `StandardRecord::check_before_commit` on `Unload`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordingUnloadMaterialAction {
    NoOp,
    CheckParentUnload,
}

/// Combined pure decision for the two `DeltaBox` hooks in `recording::check_before_commit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RecordingUnloadHookDecision {
    pub branch: RecordingUnloadBranchAction,
    pub material: RecordingUnloadMaterialAction,
}

/// Decide which `DeltaBox` hooks run before committing a lifecycle intent in `recording.rs`.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn decide_recording_unload_hooks(
    is_unload: bool,
    has_roster: bool,
    branching_registered: bool,
    checkpoint_registered: bool,
) -> RecordingUnloadHookDecision {
    if !is_unload {
        return RecordingUnloadHookDecision {
            branch: RecordingUnloadBranchAction::NoOp,
            material: RecordingUnloadMaterialAction::NoOp,
        };
    }
    let branch = if has_roster {
        RecordingUnloadBranchAction::SaveFrozenBranchRoster
    } else if branching_registered {
        RecordingUnloadBranchAction::CheckParentUnload
    } else {
        RecordingUnloadBranchAction::NoOp
    };
    let material = if checkpoint_registered {
        RecordingUnloadMaterialAction::CheckParentUnload
    } else {
        RecordingUnloadMaterialAction::NoOp
    };
    RecordingUnloadHookDecision { branch, material }
}

/// Fenced-exit decision at `close_lifecycle_window`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowFencedExitAction {
    NoOp,
    CheckUnresolvedFence,
    PreserveTerminal,
}

/// Parent-branch retirement decision at `close_lifecycle_window`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowBranchAction {
    NoOp,
    RetireClosedParent,
}

/// Combined pure decision for the `DeltaBox` hooks in `window::close_lifecycle_window`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowTerminalHookDecision {
    pub fenced_exit: WindowFencedExitAction,
    pub branch: WindowBranchAction,
}

/// Decide which fenced-exit and parent-branch hooks run when closing a lifecycle window.
///
/// `has_fenced_exit_schema` and `branching_registered` are store-wide per-table
/// registration flags; `has_local`, `native_retired`, `has_incarnation`, and
/// `has_release_witness` are per-sandbox/session flags. Unverified
/// `needs_native_retirement` only runs inside the `CheckUnresolvedFence` arm
/// after this verified decision permits it.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn decide_window_terminal_hooks(
    has_local: bool,
    native_retired: bool,
    has_incarnation: bool,
    has_release_witness: bool,
    has_fenced_exit_schema: bool,
    branching_registered: bool,
) -> WindowTerminalHookDecision {
    if !has_local {
        return WindowTerminalHookDecision {
            fenced_exit: WindowFencedExitAction::NoOp,
            branch: WindowBranchAction::NoOp,
        };
    }
    let branch = if branching_registered {
        WindowBranchAction::RetireClosedParent
    } else {
        WindowBranchAction::NoOp
    };
    if !native_retired {
        return WindowTerminalHookDecision {
            fenced_exit: if has_incarnation && has_release_witness && has_fenced_exit_schema {
                WindowFencedExitAction::CheckUnresolvedFence
            } else {
                WindowFencedExitAction::NoOp
            },
            branch,
        };
    }
    WindowTerminalHookDecision {
        fenced_exit: if has_fenced_exit_schema {
            WindowFencedExitAction::PreserveTerminal
        } else {
            WindowFencedExitAction::NoOp
        },
        branch,
    }
}

/// Fenced-exit recording decision at `native_retirement::record`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeRetirementHookDecision {
    NoOp,
    RecordRetirement,
}

/// Decide whether `native_retirement::record` may inspect/record a fenced-exit retirement.
///
/// `has_fenced_exit_schema` is store-wide per-table registration; `has_release`
/// and `has_incarnation` are per-sandbox/session flags. Unverified
/// `needs_native_retirement` / `record_retirement` only run inside the
/// `RecordRetirement` arm after this gate returns `RecordRetirement`.
#[must_use]
pub(crate) fn decide_native_retirement_hook(
    has_release: bool,
    has_incarnation: bool,
    has_fenced_exit_schema: bool,
) -> NativeRetirementHookDecision {
    if has_release && has_incarnation && has_fenced_exit_schema {
        NativeRetirementHookDecision::RecordRetirement
    } else {
        NativeRetirementHookDecision::NoOp
    }
}

/// Save-exit confirmation decision at `bounded::ControllerJournal::transition_host_release`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundedSaveExitHookDecision {
    NoOp,
    ConfirmSaveExit,
}

/// Decide whether `transition_host_release` must confirm a checkpoint save-exit backing release.
#[must_use]
pub(crate) fn decide_bounded_save_exit_hook(
    confirmed: bool,
    has_backing: bool,
) -> BoundedSaveExitHookDecision {
    if confirmed && has_backing {
        BoundedSaveExitHookDecision::ConfirmSaveExit
    } else {
        BoundedSaveExitHookDecision::NoOp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_unload_kernel_mode_is_noop_and_active_hooks_are_never_bypassed() {
        assert_eq!(
            decide_recording_unload_hooks(false, true, true, true),
            RecordingUnloadHookDecision {
                branch: RecordingUnloadBranchAction::NoOp,
                material: RecordingUnloadMaterialAction::NoOp,
            }
        );
        assert_eq!(
            decide_recording_unload_hooks(true, false, false, false),
            RecordingUnloadHookDecision {
                branch: RecordingUnloadBranchAction::NoOp,
                material: RecordingUnloadMaterialAction::NoOp,
            }
        );
        assert_eq!(
            decide_recording_unload_hooks(true, true, false, false),
            RecordingUnloadHookDecision {
                branch: RecordingUnloadBranchAction::SaveFrozenBranchRoster,
                material: RecordingUnloadMaterialAction::NoOp,
            }
        );
        assert_eq!(
            decide_recording_unload_hooks(true, false, true, true),
            RecordingUnloadHookDecision {
                branch: RecordingUnloadBranchAction::CheckParentUnload,
                material: RecordingUnloadMaterialAction::CheckParentUnload,
            }
        );
    }

    #[test]
    fn window_terminal_kernel_mode_is_noop_and_active_fences_are_enforced() {
        assert_eq!(
            decide_window_terminal_hooks(false, true, true, true, true, true),
            WindowTerminalHookDecision {
                fenced_exit: WindowFencedExitAction::NoOp,
                branch: WindowBranchAction::NoOp,
            }
        );
        for native_retired in [false, true] {
            for has_incarnation in [false, true] {
                for has_release_witness in [false, true] {
                    assert_eq!(
                        decide_window_terminal_hooks(
                            true,
                            native_retired,
                            has_incarnation,
                            has_release_witness,
                            false,
                            false,
                        ),
                        WindowTerminalHookDecision {
                            fenced_exit: WindowFencedExitAction::NoOp,
                            branch: WindowBranchAction::NoOp,
                        }
                    );
                }
            }
        }
        assert_eq!(
            decide_window_terminal_hooks(true, false, true, true, true, true),
            WindowTerminalHookDecision {
                fenced_exit: WindowFencedExitAction::CheckUnresolvedFence,
                branch: WindowBranchAction::RetireClosedParent,
            }
        );
        assert_eq!(
            decide_window_terminal_hooks(true, false, false, true, true, false),
            WindowTerminalHookDecision {
                fenced_exit: WindowFencedExitAction::NoOp,
                branch: WindowBranchAction::NoOp,
            }
        );
        assert_eq!(
            decide_window_terminal_hooks(true, true, false, false, true, true),
            WindowTerminalHookDecision {
                fenced_exit: WindowFencedExitAction::PreserveTerminal,
                branch: WindowBranchAction::RetireClosedParent,
            }
        );
    }

    #[test]
    fn native_retirement_and_bounded_save_exit_decisions() {
        assert_eq!(
            decide_native_retirement_hook(true, true, false),
            NativeRetirementHookDecision::NoOp
        );
        assert_eq!(
            decide_native_retirement_hook(true, true, true),
            NativeRetirementHookDecision::RecordRetirement
        );
        assert_eq!(
            decide_bounded_save_exit_hook(true, false),
            BoundedSaveExitHookDecision::NoOp
        );
        assert_eq!(
            decide_bounded_save_exit_hook(false, true),
            BoundedSaveExitHookDecision::NoOp
        );
        assert_eq!(
            decide_bounded_save_exit_hook(true, true),
            BoundedSaveExitHookDecision::ConfirmSaveExit
        );
    }
}
