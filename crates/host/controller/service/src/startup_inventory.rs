//! Pure cold-start host inventory and slot-audit decisions.
//!
//! This module is intentionally unconditional (not gated behind
//! `feature = "durable"`) so both `sandproof-server` and `sandproof-node`
//! share a single source of truth for WAL lag admission, startup launch-option
//! selection, and physical observed-slot audits.

use crate::HostSlotContext;
use sandbox_controller_core::{self as core, maintenance::slots::HostSlotPhase};

/// Exact field-by-field equality for `HostSlotContext` without relying on
/// derived trait dispatch.
#[must_use]
pub fn host_slot_contexts_equal(lhs: HostSlotContext, rhs: HostSlotContext) -> bool {
    let previous_equal = match (lhs.expected_previous, rhs.expected_previous) {
        (None, None) => true,
        (Some(left), Some(right)) => left.0 == right.0,
        (None, Some(_)) | (Some(_), None) => false,
    };
    lhs.position.0 == rhs.position.0
        && previous_equal
        && lhs.binding.owner.0 == rhs.binding.owner.0
        && lhs.binding.sandbox.0 == rhs.binding.sandbox.0
        && lhs.binding.generation == rhs.binding.generation
        && lhs.binding.vm.0 == rhs.binding.vm.0
        && lhs.binding.network.0 == rhs.binding.network.0
}

/// Exact uniqueness classification for each durable or observed slot row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum SlotRecordUniqueness {
    Unique,
    DuplicatePositionOrVmId,
}

/// Classify whether inserting a slot row's position and VM ID succeeded.
pub fn classify_slot_record_uniqueness(
    position_is_new: bool,
    vm_id_is_new: bool,
) -> SlotRecordUniqueness {
    if position_is_new && vm_id_is_new {
        SlotRecordUniqueness::Unique
    } else {
        SlotRecordUniqueness::DuplicatePositionOrVmId
    }
}

/// Exact ownership classification for an observed physical slot position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ObservedSlotOwnership {
    MatchedDurable,
    OrphanObserved,
}

/// Classify whether an observed physical slot position has a durable entry.
pub fn classify_observed_slot_ownership(has_durable_position: bool) -> ObservedSlotOwnership {
    if has_durable_position {
        ObservedSlotOwnership::MatchedDurable
    } else {
        ObservedSlotOwnership::OrphanObserved
    }
}

/// Exhaustive admission decision for one `(durable, observed)` host-slot pair.
///
/// Only the two WAL transaction-boundary lags are permitted:
/// - journal bind before node bind: `(Occupied, None)` or `(Occupied, Free(prior))`;
/// - journal `BeginRelease` before node release / `ConfirmRelease`:
///   `(Releasing, Occupied)` or `(Releasing, Releasing | Free)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ContextPairAdmission {
    /// `(Occupied, None)` with `expected_previous = None` and `can_install = true`.
    AdmitFreshInstall,
    /// `(Occupied, Free(prior))` with matching position, matching
    /// `expected_previous = Some(prior.binding.vm)`, strictly greater VM ID,
    /// and `can_install = true`.
    AdmitRebindAfterFree,
    /// `(Occupied, Occupied)` with identical `HostSlotContext`.
    AdmitExactMatch,
    /// `(Releasing, Occupied)` with identical `HostSlotContext` (mid-release
    /// crash window where physical host inventory still requires launch inputs).
    AdmitReleaseLagOccupied,
    /// `(Releasing, Releasing | Free)` with identical `HostSlotContext`.
    AdmitReleaseLagRetiring,
    /// `(Free, Free)` tombstone with identical `HostSlotContext`.
    AdmitFreeTombstone,
    /// Context fields or predecessor/position binding do not match.
    RejectBindingMismatch,
    /// Rebind VM ID is not strictly greater than the `Free` predecessor VM ID.
    RejectNonMonotoneVmId,
    /// Fresh install or rebind is forbidden because host work may already have been claimed.
    RejectInstallForbidden,
    /// `(durable_phase, observed_phase)` is not a legal WAL boundary lag.
    RejectInvalidPhaseLag,
}

/// Compare one durable host-slot record against the observed physical record
/// at the same position.
pub fn audit_host_slot_context_pair(
    durable: HostSlotContext,
    durable_phase: HostSlotPhase,
    observed: Option<(HostSlotContext, HostSlotPhase)>,
    can_install: bool,
) -> ContextPairAdmission {
    match (durable_phase, observed) {
        (HostSlotPhase::Occupied, None) => match durable.expected_previous {
            Some(_) => ContextPairAdmission::RejectBindingMismatch,
            None => {
                if can_install {
                    ContextPairAdmission::AdmitFreshInstall
                } else {
                    ContextPairAdmission::RejectInstallForbidden
                }
            }
        },
        (HostSlotPhase::Occupied, Some((prior, HostSlotPhase::Free))) => {
            if durable.position.0 != prior.position.0 {
                return ContextPairAdmission::RejectBindingMismatch;
            }
            let predecessor_matches = match durable.expected_previous {
                Some(expected) => expected.0 == prior.binding.vm.0,
                None => false,
            };
            if !predecessor_matches {
                return ContextPairAdmission::RejectBindingMismatch;
            }
            if durable.binding.vm.0 <= prior.binding.vm.0 {
                return ContextPairAdmission::RejectNonMonotoneVmId;
            }
            if can_install {
                ContextPairAdmission::AdmitRebindAfterFree
            } else {
                ContextPairAdmission::RejectInstallForbidden
            }
        }
        (HostSlotPhase::Occupied, Some((current, HostSlotPhase::Occupied))) => {
            if host_slot_contexts_equal(durable, current) {
                ContextPairAdmission::AdmitExactMatch
            } else {
                ContextPairAdmission::RejectBindingMismatch
            }
        }
        (HostSlotPhase::Releasing, Some((current, HostSlotPhase::Occupied))) => {
            if host_slot_contexts_equal(durable, current) {
                ContextPairAdmission::AdmitReleaseLagOccupied
            } else {
                ContextPairAdmission::RejectBindingMismatch
            }
        }
        (
            HostSlotPhase::Releasing,
            Some((current, HostSlotPhase::Releasing | HostSlotPhase::Free)),
        ) => {
            if host_slot_contexts_equal(durable, current) {
                ContextPairAdmission::AdmitReleaseLagRetiring
            } else {
                ContextPairAdmission::RejectBindingMismatch
            }
        }
        (HostSlotPhase::Free, Some((current, HostSlotPhase::Free))) => {
            if host_slot_contexts_equal(durable, current) {
                ContextPairAdmission::AdmitFreeTombstone
            } else {
                ContextPairAdmission::RejectBindingMismatch
            }
        }
        (HostSlotPhase::Occupied, Some((_, HostSlotPhase::Releasing)))
        | (HostSlotPhase::Releasing | HostSlotPhase::Free, None)
        | (HostSlotPhase::Free, Some((_, HostSlotPhase::Occupied | HostSlotPhase::Releasing))) => {
            ContextPairAdmission::RejectInvalidPhaseLag
        }
    }
}

/// Startup launch-input action for one durable host slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum StartupSlotLaunchAction {
    /// Physical position is still `Occupied` and durable state is `Occupied`
    /// or `Releasing`: include original launch options for inventory.
    IncludeLaunchOptions,
    /// Physical position is absent, `Releasing`, or `Free`, or durable state is
    /// `Free`: omit without querying `create_options`.
    SkipSlot,
}

/// Return `true` iff `durable_phase` is `Occupied | Releasing` and the
/// physical host slot is still `Some(HostSlotPhase::Occupied)`, covering the
/// crash window between durable `BeginRelease` (`Releasing`) and physical
/// host-slot release while excluding `Free` or already-retiring physical slots.
#[must_use]
pub fn host_slot_requires_launch_options(
    durable_phase: HostSlotPhase,
    observed_phase: Option<HostSlotPhase>,
) -> bool {
    matches!(
        durable_phase,
        HostSlotPhase::Occupied | HostSlotPhase::Releasing
    ) && matches!(observed_phase, Some(HostSlotPhase::Occupied))
}

/// Decide whether cold-start inventory must include original launch options
/// for a durable host slot.
pub fn startup_slot_launch_action(
    durable_phase: HostSlotPhase,
    observed_phase: Option<HostSlotPhase>,
) -> StartupSlotLaunchAction {
    if host_slot_requires_launch_options(durable_phase, observed_phase) {
        StartupSlotLaunchAction::IncludeLaunchOptions
    } else {
        StartupSlotLaunchAction::SkipSlot
    }
}

/// Process observation state reduced for pure slot auditing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedProcessState {
    Absent,
    Stopped,
    LiveOrUnknown,
}

/// Lazily queried status of a matching current uncertain `PrepareVm` action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UncertainPrepareStatus {
    NotQueried,
    Matched,
    Absent,
}

/// Failed-prepare reclamation flags carried by an observed physical slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedPrepareFlags {
    pub aborted_unlaunched: bool,
    pub failed_prepare_reclaimed: bool,
}

/// Presence flags for observed physical host resources on a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedPhysicalResources {
    pub has_network: bool,
    pub has_disk: bool,
    pub has_cgroup: bool,
}

/// Durable VM record facts checked during observed-slot auditing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedVmRecordAudit {
    pub identity_matches: bool,
    pub reclaimed: bool,
}

/// Durable network-slot record facts checked during observed-slot auditing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedNetworkRecordAudit {
    pub identity_matches: bool,
    pub reclaimed: bool,
}

/// Complete input to the pure observed-slot audit decision function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedSlotAuditInput {
    pub sandbox_phase: core::Phase,
    pub helper_pending: bool,
    pub prepare_flags: ObservedPrepareFlags,
    pub claim_present: bool,
    pub process_state: ObservedProcessState,
    pub resources: ObservedPhysicalResources,
    pub uncertain_prepare: UncertainPrepareStatus,
    pub vm_record: Option<ObservedVmRecordAudit>,
    pub network_record: Option<ObservedNetworkRecordAudit>,
}

/// Exhaustive audit outcome for one observed physical host slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ObservedSlotAuditAction {
    Accept,
    AcceptHelperPending,
    RequireCurrentUncertainPrepare,
    RejectFailedPrepareResidue,
    RejectClaimWithoutProcess,
    RejectVmIdentityMismatch,
    RejectReclaimedVmResidue,
    RejectNetworkIdentityMismatch,
    RejectReclaimedNetworkResidue,
    RejectDestroyedLiveVm,
}

/// Pure observed-slot audit preserving the exact rejection ordering of
/// `sandproof-server`'s cold-start host inventory check.
///
/// Even when `helper_pending = true`, residual (`RejectFailedPrepareResidue`,
/// `RejectReclaimedVmResidue`, `RejectReclaimedNetworkResidue`) and
/// identity-mismatch (`RejectVmIdentityMismatch`, `RejectNetworkIdentityMismatch`)
/// checks still run and fail closed. Only claim/process-absence checks and
/// `RejectDestroyedLiveVm` yield `AcceptHelperPending` while the helper lock
/// is pending.
pub fn audit_observed_slot_state(input: ObservedSlotAuditInput) -> ObservedSlotAuditAction {
    let process_absent = matches!(input.process_state, ObservedProcessState::Absent);
    let process_live_or_unknown =
        matches!(input.process_state, ObservedProcessState::LiveOrUnknown);
    let any_resource =
        input.resources.has_network || input.resources.has_disk || input.resources.has_cgroup;
    if (input.prepare_flags.aborted_unlaunched || input.prepare_flags.failed_prepare_reclaimed)
        && ((input.prepare_flags.aborted_unlaunched && !process_absent) || any_resource)
    {
        return ObservedSlotAuditAction::RejectFailedPrepareResidue;
    }
    if !input.helper_pending
        && input.claim_present
        && process_absent
        && !input.prepare_flags.aborted_unlaunched
    {
        if matches!(input.sandbox_phase, core::Phase::Destroyed) {
            return ObservedSlotAuditAction::RejectClaimWithoutProcess;
        }
        match input.uncertain_prepare {
            UncertainPrepareStatus::Matched => {}
            UncertainPrepareStatus::Absent => {
                return ObservedSlotAuditAction::RejectClaimWithoutProcess;
            }
            UncertainPrepareStatus::NotQueried => {
                return ObservedSlotAuditAction::RequireCurrentUncertainPrepare;
            }
        }
    }
    if let Some(vm) = input.vm_record {
        if !vm.identity_matches {
            return ObservedSlotAuditAction::RejectVmIdentityMismatch;
        }
        if vm.reclaimed && (any_resource || process_live_or_unknown) {
            return ObservedSlotAuditAction::RejectReclaimedVmResidue;
        }
    }
    if let Some(network) = input.network_record {
        if !network.identity_matches {
            return ObservedSlotAuditAction::RejectNetworkIdentityMismatch;
        }
        if network.reclaimed && input.resources.has_network {
            return ObservedSlotAuditAction::RejectReclaimedNetworkResidue;
        }
    }
    if input.helper_pending {
        return ObservedSlotAuditAction::AcceptHelperPending;
    }
    if matches!(input.sandbox_phase, core::Phase::Destroyed) && process_live_or_unknown {
        return ObservedSlotAuditAction::RejectDestroyedLiveVm;
    }
    ObservedSlotAuditAction::Accept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input() -> ObservedSlotAuditInput {
        ObservedSlotAuditInput {
            sandbox_phase: core::Phase::Running,
            helper_pending: false,
            prepare_flags: ObservedPrepareFlags {
                aborted_unlaunched: false,
                failed_prepare_reclaimed: false,
            },
            claim_present: false,
            process_state: ObservedProcessState::Absent,
            resources: ObservedPhysicalResources {
                has_network: false,
                has_disk: false,
                has_cgroup: false,
            },
            uncertain_prepare: UncertainPrepareStatus::NotQueried,
            vm_record: Some(ObservedVmRecordAudit {
                identity_matches: true,
                reclaimed: false,
            }),
            network_record: Some(ObservedNetworkRecordAudit {
                identity_matches: true,
                reclaimed: false,
            }),
        }
    }

    #[test]
    fn helper_pending_cannot_skip_residual_or_identity_mismatch_checks() {
        let base = base_input();
        assert_eq!(
            audit_observed_slot_state(ObservedSlotAuditInput {
                helper_pending: true,
                ..base
            }),
            ObservedSlotAuditAction::AcceptHelperPending
        );
        assert_eq!(
            audit_observed_slot_state(ObservedSlotAuditInput {
                helper_pending: true,
                prepare_flags: ObservedPrepareFlags {
                    aborted_unlaunched: false,
                    failed_prepare_reclaimed: true,
                },
                resources: ObservedPhysicalResources {
                    has_disk: true,
                    ..base.resources
                },
                ..base
            }),
            ObservedSlotAuditAction::RejectFailedPrepareResidue
        );
        assert_eq!(
            audit_observed_slot_state(ObservedSlotAuditInput {
                helper_pending: true,
                vm_record: Some(ObservedVmRecordAudit {
                    identity_matches: false,
                    reclaimed: false,
                }),
                ..base
            }),
            ObservedSlotAuditAction::RejectVmIdentityMismatch
        );
        assert_eq!(
            audit_observed_slot_state(ObservedSlotAuditInput {
                helper_pending: true,
                vm_record: Some(ObservedVmRecordAudit {
                    identity_matches: true,
                    reclaimed: true,
                }),
                resources: ObservedPhysicalResources {
                    has_cgroup: true,
                    ..base.resources
                },
                ..base
            }),
            ObservedSlotAuditAction::RejectReclaimedVmResidue
        );
        assert_eq!(
            audit_observed_slot_state(ObservedSlotAuditInput {
                helper_pending: true,
                network_record: Some(ObservedNetworkRecordAudit {
                    identity_matches: false,
                    reclaimed: false,
                }),
                ..base
            }),
            ObservedSlotAuditAction::RejectNetworkIdentityMismatch
        );
        assert_eq!(
            audit_observed_slot_state(ObservedSlotAuditInput {
                helper_pending: true,
                network_record: Some(ObservedNetworkRecordAudit {
                    identity_matches: true,
                    reclaimed: true,
                }),
                resources: ObservedPhysicalResources {
                    has_network: true,
                    ..base.resources
                },
                ..base
            }),
            ObservedSlotAuditAction::RejectReclaimedNetworkResidue
        );
    }

    #[test]
    fn startup_slot_launch_action_matches_host_slot_requires_launch_options() {
        let phases = [
            HostSlotPhase::Occupied,
            HostSlotPhase::Releasing,
            HostSlotPhase::Free,
        ];
        for durable in phases {
            for observed in [
                None,
                Some(HostSlotPhase::Occupied),
                Some(HostSlotPhase::Releasing),
                Some(HostSlotPhase::Free),
            ] {
                let expected =
                    if crate::application::host_slot_requires_launch_options(durable, observed) {
                        StartupSlotLaunchAction::IncludeLaunchOptions
                    } else {
                        StartupSlotLaunchAction::SkipSlot
                    };
                assert_eq!(startup_slot_launch_action(durable, observed), expected);
            }
        }
    }
}
