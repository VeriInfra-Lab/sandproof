//! Pure guard decisions for the 4 `DeltaBox` extension callback sites in the
//! durable host controller.
//!
//! Keeping these predicates pure (plain booleans and enums, zero SQLite/IO)
//! allows Charon/Aeneas extraction and `L3:KernelProved` verification in Lean 4
//! that Mode 1 kernel mode deterministically takes `NoOp` while active `DeltaBox`
//! protections are never bypassed.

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
    RejectUnresolvedAction,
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
#[must_use]
#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn decide_window_terminal_hooks(
    has_local: bool,
    native_retired: bool,
    has_incarnation: bool,
    has_release_witness: bool,
    has_matching_fence: bool,
    has_fenced_exit_schema: bool,
    branching_registered: bool,
) -> WindowTerminalHookDecision {
    if !has_local {
        return WindowTerminalHookDecision {
            fenced_exit: WindowFencedExitAction::NoOp,
            branch: WindowBranchAction::NoOp,
        };
    }
    if !native_retired {
        if has_incarnation && has_release_witness && has_matching_fence {
            return WindowTerminalHookDecision {
                fenced_exit: WindowFencedExitAction::RejectUnresolvedAction,
                branch: WindowBranchAction::NoOp,
            };
        }
        return WindowTerminalHookDecision {
            fenced_exit: WindowFencedExitAction::NoOp,
            branch: if branching_registered {
                WindowBranchAction::RetireClosedParent
            } else {
                WindowBranchAction::NoOp
            },
        };
    }
    WindowTerminalHookDecision {
        fenced_exit: if has_fenced_exit_schema {
            WindowFencedExitAction::PreserveTerminal
        } else {
            WindowFencedExitAction::NoOp
        },
        branch: if branching_registered {
            WindowBranchAction::RetireClosedParent
        } else {
            WindowBranchAction::NoOp
        },
    }
}

/// Fenced-exit recording decision at `native_retirement::record`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeRetirementHookDecision {
    NoOp,
    RecordRetirement,
}

/// Decide whether `native_retirement::record` must record a fenced-exit retirement.
#[must_use]
pub(crate) fn decide_native_retirement_hook(
    has_release: bool,
    has_incarnation: bool,
    has_matching_fence: bool,
) -> NativeRetirementHookDecision {
    if has_release && has_incarnation && has_matching_fence {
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
            decide_window_terminal_hooks(true, false, true, true, true, true, true),
            WindowTerminalHookDecision {
                fenced_exit: WindowFencedExitAction::RejectUnresolvedAction,
                branch: WindowBranchAction::NoOp,
            }
        );
        assert_eq!(
            decide_window_terminal_hooks(true, true, false, false, false, true, true),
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
