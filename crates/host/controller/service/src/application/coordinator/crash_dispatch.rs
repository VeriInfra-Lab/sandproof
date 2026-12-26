//! Unified pure crash-resume routing table for all 12 `core::Command` variants.
//!
//! Both `execution::reconcile_current_actions` and `recovery::reclaim_uncertain_actions`
//! delegate uncertain (`Dispatched | OutcomeUnknown`) action routing to
//! [`classify_crash_dispatch_route`], preserving the existing verified guards
//! `recovery::matches_reclaim_target` and `execution::reconcile_dispatched_post_commit_action`.

use super::{ApplicationError, core, map_journal};
use crate::{
    ControllerJournal, SourceWorkRecord, application::AbortUnlaunchedPermit,
    capture::CommittedCaptureExpectation,
};
use sandproof_protocol::{WorkAction, WorkOutcome, WorkReceipt};

/// Exhaustive 5-way crash-resume route for an action during recovery/reconciliation.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CrashDispatchRoute {
    /// Read-only observation only; never re-dispatch or mutate host state.
    ObserveOnly,
    /// Safe idempotent forward continuation (opening fence, activation, post-commit unload).
    SafeResumeAction,
    /// Safe fail-live compensation/reclaim (`PrepareVm` unlaunched/stopped tombstone or IPv4 uplink reconcile).
    SafeCompensateFailLive,
    /// Safe monotonic terminal teardown (`TerminalFence`, terminal `StopVm`, `AbortPrepare`, terminal cleanup).
    SafeAbortTerminal,
    /// Non-uncertain, out-of-phase, unsupported policy, or mismatched binding; reject without acting.
    RejectInvalid,
}

/// Pure unified crash-resume routing table across all 12 `core::Command` variants.
///
/// Grounded in real Linux execution semantics (`crates/host/node/src/linux/execution.rs`):
/// - `ConfigureNetwork(DenyAll)` and `ApplyFilePolicy` are already established by `PrepareVm`
///   and always route to `ObserveOnly` in legal active/revoking phases.
/// - `ConfigureNetwork(Ipv4)` and `PrepareVm` (in non-terminal `Starting`) route to
///   `SafeCompensateFailLive` when unobserved and journal-bound.
/// - `ConfigureNetwork(StaticAllowlist)` is unsupported in V1 and routes to `RejectInvalid`.
/// - `FreezeVm`, `SealSnapshot`, `CommitSnapshot`, and pre-commit `StopVm`
///   (`capture_commit != Some(Registered)` and `!sandbox_terminal`) never return `SafeResumeAction`.
/// - Terminal `Revoking` never resumes or reclaims `InstallFence { terminal: false }`,
///   `PrepareVm`, `ConfigureNetwork(Ipv4)`, or `ActivateVm`; instead a `Kill` racing
///   startup crash routes to `ObserveOnly` (awaiting a physical observation receipt)
///   rather than `RejectInvalid`.
#[allow(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    clippy::too_many_lines
)]
pub(crate) fn classify_crash_dispatch_route(
    command: &core::Command,
    effect_status: Option<core::EffectStatus>,
    phase: core::Phase,
    sandbox_terminal: bool,
    capture_commit: Option<core::capture::CaptureCommit>,
    physical_observed: bool,
    journal_binding_matched: Option<bool>,
    has_committed_expectation: bool,
    capture_action_matched: bool,
    terminal_cleanup_matched: bool,
    has_unlaunched_abort_permit: bool,
    activation_continuation_matched: bool,
) -> CrashDispatchRoute {
    if !matches!(
        effect_status,
        Some(core::EffectStatus::Dispatched | core::EffectStatus::OutcomeUnknown)
    ) {
        return CrashDispatchRoute::RejectInvalid;
    }
    let terminal_revoking = sandbox_terminal && matches!(phase, core::Phase::Revoking);
    let reclaim_allowed = super::recovery::matches_reclaim_target(
        command,
        journal_binding_matched,
        terminal_revoking,
    );
    match command {
        core::Command::InstallFence {
            terminal: false, ..
        } => {
            if !sandbox_terminal && matches!(phase, core::Phase::Starting) {
                if physical_observed {
                    CrashDispatchRoute::ObserveOnly
                } else if reclaim_allowed {
                    CrashDispatchRoute::SafeResumeAction
                } else {
                    CrashDispatchRoute::RejectInvalid
                }
            } else if terminal_revoking {
                CrashDispatchRoute::ObserveOnly
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::InstallFence { terminal: true, .. } => {
            if terminal_revoking {
                if physical_observed {
                    CrashDispatchRoute::ObserveOnly
                } else if reclaim_allowed {
                    CrashDispatchRoute::SafeAbortTerminal
                } else {
                    CrashDispatchRoute::RejectInvalid
                }
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::PrepareVm { .. } => {
            if !sandbox_terminal && matches!(phase, core::Phase::Starting) {
                if physical_observed {
                    CrashDispatchRoute::ObserveOnly
                } else if reclaim_allowed {
                    CrashDispatchRoute::SafeCompensateFailLive
                } else {
                    CrashDispatchRoute::RejectInvalid
                }
            } else if sandbox_terminal
                && matches!(phase, core::Phase::Revoking | core::Phase::Destroyed)
            {
                CrashDispatchRoute::ObserveOnly
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::ConfigureNetwork {
            policy: core::NetworkPolicy::DenyAll,
            ..
        }
        | core::Command::ApplyFilePolicy { .. } => {
            if (!sandbox_terminal && matches!(phase, core::Phase::Starting)) || terminal_revoking {
                CrashDispatchRoute::ObserveOnly
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::ConfigureNetwork {
            policy: core::NetworkPolicy::Ipv4 { .. },
            ..
        } => {
            if !sandbox_terminal && matches!(phase, core::Phase::Starting) {
                if physical_observed {
                    CrashDispatchRoute::ObserveOnly
                } else if reclaim_allowed {
                    CrashDispatchRoute::SafeCompensateFailLive
                } else {
                    CrashDispatchRoute::RejectInvalid
                }
            } else if terminal_revoking {
                CrashDispatchRoute::ObserveOnly
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::ConfigureNetwork {
            policy: core::NetworkPolicy::StaticAllowlist(_),
            ..
        } => CrashDispatchRoute::RejectInvalid,
        core::Command::ActivateVm { .. } => {
            if !sandbox_terminal && matches!(phase, core::Phase::Starting) {
                if physical_observed {
                    CrashDispatchRoute::ObserveOnly
                } else if reclaim_allowed || activation_continuation_matched {
                    CrashDispatchRoute::SafeResumeAction
                } else {
                    CrashDispatchRoute::RejectInvalid
                }
            } else if !sandbox_terminal && matches!(phase, core::Phase::Pausing) {
                if physical_observed {
                    CrashDispatchRoute::ObserveOnly
                } else if activation_continuation_matched {
                    CrashDispatchRoute::SafeResumeAction
                } else {
                    CrashDispatchRoute::RejectInvalid
                }
            } else if terminal_revoking {
                CrashDispatchRoute::ObserveOnly
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::FreezeVm { .. }
        | core::Command::SealSnapshot { .. }
        | core::Command::CommitSnapshot { .. } => {
            if (!sandbox_terminal && matches!(phase, core::Phase::Pausing)) || terminal_revoking {
                CrashDispatchRoute::ObserveOnly
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::StopVm { .. } => {
            if terminal_revoking {
                if physical_observed {
                    CrashDispatchRoute::ObserveOnly
                } else if reclaim_allowed {
                    CrashDispatchRoute::SafeAbortTerminal
                } else {
                    CrashDispatchRoute::RejectInvalid
                }
            } else if !sandbox_terminal && matches!(phase, core::Phase::Pausing) {
                if physical_observed
                    || !matches!(
                        capture_commit,
                        Some(core::capture::CaptureCommit::Registered)
                    )
                {
                    CrashDispatchRoute::ObserveOnly
                } else {
                    match super::execution::reconcile_dispatched_post_commit_action(
                        command,
                        effect_status,
                        phase,
                        sandbox_terminal,
                        capture_commit,
                        has_committed_expectation,
                        capture_action_matched,
                        terminal_cleanup_matched,
                    ) {
                        super::execution::DispatchedRecoveryAction::ResumePostCommitUnload => {
                            CrashDispatchRoute::SafeResumeAction
                        }
                        super::execution::DispatchedRecoveryAction::ResumeTerminalCleanup
                        | super::execution::DispatchedRecoveryAction::Reject => {
                            CrashDispatchRoute::RejectInvalid
                        }
                    }
                }
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::AbortPrepare { .. } => {
            if terminal_revoking && reclaim_allowed {
                if physical_observed || has_unlaunched_abort_permit {
                    CrashDispatchRoute::ObserveOnly
                } else {
                    CrashDispatchRoute::SafeAbortTerminal
                }
            } else {
                CrashDispatchRoute::RejectInvalid
            }
        }
        core::Command::CleanupVm { .. } | core::Command::CleanupSlot { .. } => {
            let terminal_cleanup_phase =
                sandbox_terminal && matches!(phase, core::Phase::Revoking | core::Phase::Destroyed);
            let post_commit_cleanup_phase =
                !sandbox_terminal && matches!(phase, core::Phase::Paused);
            if !(terminal_cleanup_phase || post_commit_cleanup_phase) {
                return CrashDispatchRoute::RejectInvalid;
            }
            if physical_observed {
                return CrashDispatchRoute::ObserveOnly;
            }
            match super::execution::reconcile_dispatched_post_commit_action(
                command,
                effect_status,
                phase,
                sandbox_terminal,
                capture_commit,
                has_committed_expectation,
                capture_action_matched,
                terminal_cleanup_matched,
            ) {
                super::execution::DispatchedRecoveryAction::ResumePostCommitUnload => {
                    CrashDispatchRoute::SafeResumeAction
                }
                super::execution::DispatchedRecoveryAction::ResumeTerminalCleanup => {
                    CrashDispatchRoute::SafeAbortTerminal
                }
                super::execution::DispatchedRecoveryAction::Reject => {
                    CrashDispatchRoute::RejectInvalid
                }
            }
        }
    }
}

pub(super) struct CrashDispatchResolution {
    pub route: CrashDispatchRoute,
    pub journal_binding_matched: bool,
    pub capture_ctx: Option<(SourceWorkRecord, CommittedCaptureExpectation)>,
    pub unlaunched_abort_permit: Option<AbortUnlaunchedPermit>,
}

/// Shared terminal guard for observed receipts across `execution.rs` and `recovery.rs`:
/// - never accept any receipt for `ActivateVm` once the sandbox is terminal;
/// - never accept `ObservedSuccess` for `PrepareVm` or `ActivateVm` during terminal `Revoking`.
pub(super) fn filter_observed_receipt<E>(
    command: &core::Command,
    receipt: WorkReceipt<E>,
    phase: core::Phase,
    sandbox_terminal: bool,
) -> Option<WorkReceipt<E>> {
    if matches!(command, core::Command::ActivateVm { .. }) && sandbox_terminal {
        return None;
    }
    if matches!(
        command,
        core::Command::PrepareVm { .. } | core::Command::ActivateVm { .. }
    ) && sandbox_terminal
        && matches!(phase, core::Phase::Revoking)
        && matches!(receipt.outcome, WorkOutcome::ObservedSuccess(_))
    {
        return None;
    }
    Some(receipt)
}

fn activation_continuation_matched(
    world: &core::World,
    record: &core::SandboxRecord,
    command: &core::Command,
) -> bool {
    if !matches!(command, core::Command::ActivateVm { .. }) || record.terminal {
        return false;
    }
    match record.phase {
        core::Phase::Pausing => {
            core::capture::continuation::continuation_activation_pending(world, command)
        }
        core::Phase::Starting => record
            .current_operation
            .is_some_and(|op| op.kind == core::OperationKind::Resume),
        _ => false,
    }
}

/// Gather all real journal/world binding facts and classify the route once.
pub(super) fn resolve_crash_dispatch(
    journal: &ControllerJournal,
    world: &core::World,
    action: &WorkAction<core::EffectId>,
    physical_observed: bool,
    unlaunched_abort_permit: Option<AbortUnlaunchedPermit>,
) -> Result<Option<CrashDispatchResolution>, ApplicationError> {
    let command = action.command.command();
    let sandbox = command.sandbox();
    let Some(record) = world.sandbox_record(sandbox) else {
        return Ok(None);
    };
    let effect_status = world.effect_status(&action.command);
    let capture_commit = record
        .current_operation
        .and_then(|op| {
            world.operation_plan(core::OperationKey {
                sandbox,
                operation: op.id,
            })
        })
        .and_then(|plan| plan.capture)
        .map(core::capture::CaptureHandoff::commit);
    let journal_binding_matched =
        super::recovery::query_reclaim_journal_binding(journal, world, action)?;
    let (capture_record, committed) = if !record.terminal
        && matches!(
            command,
            core::Command::StopVm { .. }
                | core::Command::CleanupVm { .. }
                | core::Command::CleanupSlot { .. }
        ) {
        let rec = journal
            .lifecycle_capture_action_record(action)
            .map_err(map_journal)?
            .filter(|src| super::lifecycle_unload::capture_action_matches(world, src, action));
        let exp = match &rec {
            Some(src) => journal
                .committed_capture_expectation(&src.work)
                .map_err(map_journal)?,
            None => None,
        };
        (rec, exp)
    } else {
        (None, None)
    };
    let terminal_cleanup_matched = match command {
        core::Command::CleanupVm { .. } => journal
            .matches_current_cleanup(world, action)
            .map_err(map_journal)?,
        core::Command::CleanupSlot { .. } => journal
            .matches_current_slot_cleanup(world, action)
            .map_err(map_journal)?,
        _ => false,
    };
    let activation_continuation = activation_continuation_matched(world, record, command);
    let route = classify_crash_dispatch_route(
        command,
        effect_status,
        record.phase,
        record.terminal,
        capture_commit,
        physical_observed,
        journal_binding_matched,
        committed.is_some(),
        capture_record.is_some(),
        terminal_cleanup_matched,
        unlaunched_abort_permit.is_some(),
        activation_continuation,
    );
    let capture_ctx = match (capture_record, committed) {
        (Some(src), Some(expected)) => Some((src, expected)),
        _ => None,
    };
    Ok(Some(CrashDispatchResolution {
        route,
        journal_binding_matched: matches!(journal_binding_matched, Some(true)),
        capture_ctx,
        unlaunched_abort_permit,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b3_terminal_revoking_routes_open_fence_and_ipv4_to_observe_only() {
        let open_fence = core::Command::InstallFence {
            sandbox: core::SandboxId(1),
            epoch: 1,
            terminal: false,
        };
        let ipv4_net = core::Command::ConfigureNetwork {
            sandbox: core::SandboxId(1),
            epoch: 1,
            generation: 1,
            vm: core::VmId(1),
            slot: core::NetSlotId(1),
            policy: core::NetworkPolicy::Ipv4 {
                internet_access: true,
                allow_out: vec![],
                deny_out: vec![],
            },
        };
        for status in [
            Some(core::EffectStatus::Dispatched),
            Some(core::EffectStatus::OutcomeUnknown),
        ] {
            for obs in [false, true] {
                for jb in [None, Some(false), Some(true)] {
                    assert_eq!(
                        classify_crash_dispatch_route(
                            &open_fence,
                            status,
                            core::Phase::Revoking,
                            true,
                            None,
                            obs,
                            jb,
                            false,
                            false,
                            false,
                            false,
                            false,
                        ),
                        CrashDispatchRoute::ObserveOnly,
                        "B3: open fence in terminal Revoking must ObserveOnly (obs={obs}, jb={jb:?})"
                    );
                    assert_eq!(
                        classify_crash_dispatch_route(
                            &ipv4_net,
                            status,
                            core::Phase::Revoking,
                            true,
                            None,
                            obs,
                            jb,
                            false,
                            false,
                            false,
                            false,
                            false,
                        ),
                        CrashDispatchRoute::ObserveOnly,
                        "B3: Ipv4 network in terminal Revoking must ObserveOnly (obs={obs}, jb={jb:?})"
                    );
                }
            }
        }
        // Non-terminal Revoking or terminal Starting must still reject invalid states.
        assert_eq!(
            classify_crash_dispatch_route(
                &open_fence,
                Some(core::EffectStatus::Dispatched),
                core::Phase::Revoking,
                false,
                None,
                false,
                Some(true),
                false,
                false,
                false,
                false,
                false,
            ),
            CrashDispatchRoute::RejectInvalid
        );
        assert_eq!(
            classify_crash_dispatch_route(
                &ipv4_net,
                Some(core::EffectStatus::Dispatched),
                core::Phase::Starting,
                true,
                None,
                false,
                Some(true),
                false,
                false,
                false,
                false,
                false,
            ),
            CrashDispatchRoute::RejectInvalid
        );
    }
}
