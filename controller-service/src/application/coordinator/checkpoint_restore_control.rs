//! Protected control exchange for restore effects outside material preparation.

use super::{
    ApplicationError, ControllerApplication, ControllerHost, Inner, branching::BranchPins,
    checkpoint_sdk_data::RestoredDataPins, core, data_credentials, map_journal, token,
};
use crate::{
    HostCheckpointMaterialPlan, JournalError,
    application::{DataLease, HostBranchParent, HostBranchRoute, branching::BranchRelayPort},
    capture::SourceProcessIdentity,
    controller::{
        CheckpointPreparation, CheckpointPreparationDomain, CheckpointPreparationStatus,
        PreparationBinding, RestoreBranchScope, RestoreFenceStatus, RestoreSdkAssignment,
    },
};
use sandproof_protocol::{
    checkpoint::restore::RestoreRouteIdentity,
    lifecycle::{AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity},
};
use std::path::Path;

type MaterialCheck =
    Box<dyn FnOnce(&HostCheckpointMaterialPlan) -> Result<(), JournalError> + Send>;

type Admission<B> = Box<
    dyn FnOnce(&B, &str, Option<BranchRelayPort>) -> Result<Option<ContentDigest>, JournalError>
        + Send,
>;

/// Two independent drain checks for an original Restore operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreDrainCheck {
    ResponsePins,
    HostRoutes,
}

/// Optional observation of an original drain check and its unchanged result.
pub type RestoreDrainObserver = dyn Fn(RestoreDrainCheck, &Result<bool, ApplicationError>) + Send;

/// Policy for access to the exact original carrier's private control channel.
pub enum CheckpointRestoreIngress<B> {
    /// Source or admission observation before affecting ingress.
    Read,
    /// Observe a durable guest refusal only while this exact source has no
    /// host reader, admission fence, or prepared work for the operation.
    ObserveAdmissionRefusal,
    /// Confirm a physical coexistence reservation before first closing C.
    Close {
        reader_profiles: Vec<crate::CheckpointCarrierReader>,
        check_material: MaterialCheck,
        admit: Admission<B>,
    },
    /// Require the original durable fence, drain and never create a fence.
    Drained(Option<Box<RestoreDrainObserver>>),
    /// Continue only the still-unprepared, exactly fenced original work.
    ResumePreparation(Option<Box<RestoreDrainObserver>>),
    /// Recover only C after confirming the original preparation refusal and
    /// the matching center `KeepSource` decision.
    DiscardCandidate(ContentDigest),
    /// Continue the same C after confirming discard of B.
    ContinueSource(ContentDigest),
    /// Observe C's authenticated listener before reopening local ingress.
    ReopenSource(ContentDigest),
    /// Read the original assignment. Only the confirmed original activation
    /// receives a protected planned port and can create an assignment.
    SelectedSdk {
        prepared: ContentDigest,
        port: Option<BranchRelayPort>,
    },
    /// Retire the source of the exact already selected and published route.
    RetirePublished {
        prepared: ContentDigest,
        route: RestoreRouteIdentity,
    },
}

/// An original guest observation that must commit before the host may reply.
pub enum CheckpointRestoreControlEvidence {
    SelectedRoute(RestoreRouteIdentity),
    SourceRetired {
        selected: RestoreRouteIdentity,
        evidence: ContentDigest,
    },
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Run one bounded private restore control exchange under the original
    /// carrier/process gate. This does not create a reader or preparation claim.
    ///
    /// # Errors
    /// Refuses a changed carrier, node, private plan or uncertain evidence.
    pub fn with_checkpoint_restore_control<B, T>(
        &self,
        context: &AuthenticatedCenterContext,
        root: &Path,
        original: &CheckpointPreparation,
        ingress: CheckpointRestoreIngress<B>,
        connect: impl Fn(&H, &HostBranchParent, &SourceProcessIdentity) -> Result<B, ApplicationError>,
        apply: impl FnOnce(
            &B,
            CheckpointPreparationStatus,
            Option<&RestoreSdkAssignment>,
            Option<BranchRelayPort>,
            bool,
        )
            -> Result<(T, Option<CheckpointRestoreControlEvidence>), JournalError>,
    ) -> Result<T, ApplicationError> {
        // A refusal before invoking the provider leaves its captures to be
        // dropped after the original management guard has been released.
        let mut ingress = Some(ingress);
        let mut apply = Some(apply);
        let work = &original.reader;
        let destination = work
            .destination
            .as_ref()
            .ok_or(ApplicationError::Conflict)?;
        if original.domain != CheckpointPreparationDomain::Restore
            || destination.node != work.node
            || destination.operation.owner != work.operation.owner
            || destination.operation.deployment != work.operation.deployment
            || destination.operation == work.operation
        {
            return Err(ApplicationError::Conflict);
        }

        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let current = current_checkpoint_control_identity(
            &inner.journal,
            destination,
            context,
            matches!(
                ingress,
                Some(CheckpointRestoreIngress::RetirePublished { .. })
            ),
        )?;
        let carrier = inner
            .journal
            .require_checkpoint_reader_destination(&current, context, self.clock.now_ms()?)
            .map_err(map_journal)?;
        if carrier.generation() != original.runtime_generation.get() {
            return Err(ApplicationError::Conflict);
        }
        let _gate = inner
            .host
            .acquire_data_gate(carrier.sandbox(), carrier.vm(), carrier.generation())?
            .ok_or(ApplicationError::Busy)?;
        let process = inner
            .journal
            .source_for_capture::<H::Evidence>(carrier.sandbox())
            .map_err(map_journal)?;
        let branch = resolve_restore_branch(
            &inner,
            &current,
            context,
            self.clock.now_ms()?,
            original,
            (root, &carrier, &process),
        )?;
        let binding = PreparationBinding {
            branch: branch.as_ref().map(|(scope, _)| scope),
            original,
            carrier: &carrier,
            process: &process,
        };
        let source_port = branch
            .as_ref()
            .and_then(|(scope, _)| BranchRelayPort::new(scope.port));
        let prior = inner
            .journal
            .checkpoint_preparation(root, &binding)
            .map_err(map_journal)?;
        let driver = connect(&inner.host, &carrier, &process)?;
        let plan = RestoreControlPlan {
            root,
            destination,
            binding: &binding,
            route: branch.as_ref().map(|(_, route)| route),
            source_port,
        };
        exchange_restore_control(
            &mut inner,
            &plan,
            prior,
            &mut ingress,
            &driver,
            |host| connect(host, &carrier, &process).map(drop),
            |driver, prior, assignment, source_port, send_rollback| {
                apply.take().ok_or(JournalError::InvalidHostEvidence)?(
                    driver,
                    prior,
                    assignment,
                    source_port,
                    send_rollback,
                )
            },
        )
    }
}

fn current_checkpoint_control_identity(
    journal: &crate::ControllerJournal,
    original: &LifecycleAccessIdentity,
    context: &AuthenticatedCenterContext,
    retiring: bool,
) -> Result<LifecycleAccessIdentity, ApplicationError> {
    if !retiring {
        return Ok(original.clone());
    }
    journal
        .checkpoint_restore_retirement_route(original, context)
        .map_err(map_journal)?
        .ok_or(ApplicationError::NotFound)
}

pub(super) enum RestoreBranchCredential {
    Initial(HostBranchRoute),
    Selected(RestoreSdkAssignment),
}

impl RestoreBranchCredential {
    fn credential(&self) -> &str {
        match self {
            Self::Initial(route) => route.token(),
            Self::Selected(assignment) => assignment.credential(),
        }
    }
}

impl<B> CheckpointRestoreIngress<B> {
    fn drain_observer(&self) -> Option<&RestoreDrainObserver> {
        match self {
            Self::Drained(observer) | Self::ResumePreparation(observer) => observer.as_deref(),
            _ => None,
        }
    }
}

struct RestoreControlPlan<'a> {
    root: &'a Path,
    destination: &'a LifecycleAccessIdentity,
    binding: &'a PreparationBinding<'a>,
    route: Option<&'a RestoreBranchCredential>,
    source_port: Option<BranchRelayPort>,
}

fn exchange_restore_control<H: ControllerHost, B, T>(
    inner: &mut Inner<H>,
    plan: &RestoreControlPlan<'_>,
    prior: CheckpointPreparationStatus,
    ingress: &mut Option<CheckpointRestoreIngress<B>>,
    driver: &B,
    recheck: impl Fn(&H) -> Result<(), ApplicationError>,
    apply: impl FnOnce(
        &B,
        CheckpointPreparationStatus,
        Option<&RestoreSdkAssignment>,
        Option<BranchRelayPort>,
        bool,
    ) -> Result<(T, Option<CheckpointRestoreControlEvidence>), JournalError>,
) -> Result<T, ApplicationError> {
    let binding = plan.binding;
    let carrier = binding.carrier;
    let source_port = plan.source_port;
    let selected_sdk = checkpoint_selected_sdk(&inner.journal, plan, ingress.as_ref())?;
    let rollback = match ingress.as_ref() {
        Some(CheckpointRestoreIngress::DiscardCandidate(refusal)) => Some((*refusal, 1)),
        Some(CheckpointRestoreIngress::ContinueSource(refusal)) => Some((*refusal, 2)),
        Some(CheckpointRestoreIngress::ReopenSource(refusal)) => Some((*refusal, 3)),
        _ => None,
    };
    let reopen_source = rollback.is_some_and(|(_, step)| step == 3);
    let mut send_rollback = false;
    if matches!(
        ingress,
        Some(CheckpointRestoreIngress::ObserveAdmissionRefusal)
    ) {
        if prior != CheckpointPreparationStatus::Absent {
            return Err(ApplicationError::Conflict);
        }
        inner
            .journal
            .require_unstarted_checkpoint_restore(plan.root, binding)
            .map_err(map_journal)?;
    } else if !matches!(ingress, Some(CheckpointRestoreIngress::Read)) {
        let fence = bind_restore_exchange_fence(inner, plan, ingress, driver, &recheck)?;
        if matches!(
            ingress,
            Some(CheckpointRestoreIngress::ResumePreparation(_))
        ) {
            require_restore_resume(&inner.journal, plan, fence)?;
        }
        match fence {
            RestoreFenceStatus::Closed => {
                let observer = ingress
                    .as_ref()
                    .and_then(CheckpointRestoreIngress::drain_observer);
                require_restore_drain(inner, binding, observer)?;
            }
            RestoreFenceStatus::SourceOpen if rollback.is_some() => {}
            _ => return Err(ApplicationError::OutcomeUnknown),
        }
        if let Some((refusal, step)) = rollback {
            if prior != CheckpointPreparationStatus::RestoreRefused(refusal) {
                return Err(ApplicationError::Conflict);
            }
            send_rollback = inner
                .journal
                .permit_checkpoint_restore_rollback(binding, refusal, step)
                .map_err(map_journal)?;
            if fence == RestoreFenceStatus::SourceOpen {
                let (observed, route) =
                    apply(driver, prior, None, source_port, false).map_err(map_journal)?;
                if route.is_some() {
                    return Err(ApplicationError::Conflict);
                }
                recheck(&inner.host)?;
                if reopen_source
                    && binding.original.source_route.is_none()
                    && let Some(scope) = binding.branch
                {
                    inner.reopen_branch_restore_pin(carrier.sandbox(), &scope.selector)?;
                }
                return Ok(observed);
            }
        }
    }
    let assignment = selected_restore_assignment(inner, plan.root, binding, selected_sdk, &prior)?;
    let (observed, route) = apply(
        driver,
        prior,
        assignment.as_ref(),
        source_port,
        send_rollback,
    )
    .map_err(map_journal)?;
    recheck(&inner.host)?;
    if let Some(observation) = route {
        confirm_restore_route(inner, plan, assignment.as_ref(), observation)?;
    }
    if reopen_source {
        inner
            .journal
            .reopen_checkpoint_restore_source(binding)
            .map_err(map_journal)?;
    }
    if reopen_source
        && binding.original.source_route.is_none()
        && let Some(scope) = binding.branch
    {
        inner.reopen_branch_restore_pin(carrier.sandbox(), &scope.selector)?;
    }
    Ok(observed)
}

fn checkpoint_selected_sdk<B>(
    journal: &crate::ControllerJournal,
    plan: &RestoreControlPlan<'_>,
    ingress: Option<&CheckpointRestoreIngress<B>>,
) -> Result<Option<(ContentDigest, Option<BranchRelayPort>)>, ApplicationError> {
    let binding = plan.binding;
    match ingress {
        Some(CheckpointRestoreIngress::SelectedSdk { prepared, port }) => {
            Ok(Some((*prepared, *port)))
        }
        Some(CheckpointRestoreIngress::RetirePublished { prepared, route }) => {
            if route.operation != binding.original.reader.operation {
                return Err(ApplicationError::Conflict);
            }
            journal
                .checkpoint_restored_sdk_route(
                    plan.root,
                    route,
                    binding.carrier,
                    binding.process,
                    binding.branch.map(|branch| &branch.selector),
                )
                .map_err(map_journal)?;
            Ok(Some((*prepared, None)))
        }
        _ => Ok(None),
    }
}

fn require_restore_resume(
    journal: &crate::ControllerJournal,
    plan: &RestoreControlPlan<'_>,
    fence: RestoreFenceStatus,
) -> Result<(), ApplicationError> {
    if fence == RestoreFenceStatus::Absent {
        return Err(ApplicationError::NotFound);
    }
    journal
        .require_checkpoint_restore_resume(plan.root, plan.binding)
        .map_err(map_journal)
}

fn bind_restore_exchange_fence<H: ControllerHost, B>(
    inner: &mut Inner<H>,
    plan: &RestoreControlPlan<'_>,
    ingress: &mut Option<CheckpointRestoreIngress<B>>,
    driver: &B,
    recheck: &impl Fn(&H) -> Result<(), ApplicationError>,
) -> Result<RestoreFenceStatus, ApplicationError> {
    let fence = inner
        .journal
        .bind_checkpoint_restore_fence(plan.root, plan.binding, None, None)
        .map_err(map_journal)?;
    if fence == RestoreFenceStatus::Absent
        && matches!(ingress, Some(CheckpointRestoreIngress::Close { .. }))
        && let Some(CheckpointRestoreIngress::Close {
            reader_profiles,
            check_material,
            admit,
        }) = ingress.take()
    {
        return close_restore_ingress(
            inner,
            plan,
            driver,
            (&reader_profiles, check_material, admit),
            recheck,
        );
    }
    Ok(fence)
}

fn confirm_restore_route<H: ControllerHost>(
    inner: &mut Inner<H>,
    plan: &RestoreControlPlan<'_>,
    assignment: Option<&RestoreSdkAssignment>,
    observation: CheckpointRestoreControlEvidence,
) -> Result<(), ApplicationError> {
    let route = match &observation {
        CheckpointRestoreControlEvidence::SelectedRoute(route)
        | CheckpointRestoreControlEvidence::SourceRetired {
            selected: route, ..
        } => route,
    };
    if assignment.is_none_or(|assignment| assignment.port().nonzero() != route.port) {
        return Err(ApplicationError::Conflict);
    }
    match observation {
        CheckpointRestoreControlEvidence::SelectedRoute(route) => inner
            .journal
            .confirm_checkpoint_sdk_route(plan.root, plan.binding, &route),
        CheckpointRestoreControlEvidence::SourceRetired { selected, evidence } => inner
            .journal
            .confirm_checkpoint_source_retirement(plan.root, plan.binding, &selected, evidence),
    }
    .map_err(map_journal)
}

fn close_restore_ingress<H: ControllerHost, B>(
    inner: &mut Inner<H>,
    plan: &RestoreControlPlan<'_>,
    driver: &B,
    close: (
        &[crate::CheckpointCarrierReader],
        MaterialCheck,
        Admission<B>,
    ),
    recheck: impl FnOnce(&H) -> Result<(), ApplicationError>,
) -> Result<RestoreFenceStatus, ApplicationError> {
    let (reader_profiles, check_material, admit) = close;
    let binding = plan.binding;
    let carrier = binding.carrier;
    let root = plan.root;
    let destination = plan.destination;
    let work = &binding.original.reader;
    let source_port = plan.source_port;
    let reader = super::checkpoint_material::verified_checkpoint_carrier_reader(
        &inner.journal,
        destination,
        reader_profiles,
    )?;
    let readers = reader.as_ref().map(std::slice::from_ref);
    inner
        .journal
        .verify_checkpoint_restore_material(root, work, readers)
        .map_err(map_journal)?;
    let material = inner
        .journal
        .restore_material_plan(work)
        .map_err(map_journal)?;
    check_material(&material).map_err(map_journal)?;
    let credential = match plan.route {
        Some(route) => route.credential().to_owned(),
        None => data_credentials::verify_target(inner, carrier.sandbox(), carrier.generation())?,
    };
    let Some(reservation) = admit(driver, &credential, source_port).map_err(map_journal)? else {
        return Err(ApplicationError::OutcomeUnknown);
    };
    recheck(&inner.host)?;
    let result =
        inner
            .journal
            .bind_checkpoint_restore_fence(root, binding, Some(reservation), readers);
    if result.is_ok() || matches!(result, Err(JournalError::CommitUncertain(_))) {
        revoke_restore_routes(inner, binding)?;
    }
    result.map_err(map_journal)
}

fn selected_restore_assignment<H: ControllerHost>(
    inner: &mut Inner<H>,
    root: &Path,
    binding: &PreparationBinding<'_>,
    selected_sdk: Option<(ContentDigest, Option<BranchRelayPort>)>,
    prior: &CheckpointPreparationStatus,
) -> Result<Option<RestoreSdkAssignment>, ApplicationError> {
    let Some((prepared, port)) = selected_sdk else {
        return Ok(None);
    };
    match prior {
        CheckpointPreparationStatus::Prepared(digests) if digests.as_slice() == [prepared] => {}
        CheckpointPreparationStatus::Prepared(_) => return Err(ApplicationError::Conflict),
        _ => return Err(ApplicationError::OutcomeUnknown),
    }
    let assignment = inner
        .journal
        .checkpoint_restore_sdk(root, binding, None)
        .map_err(map_journal)?;
    Ok(match (port, assignment) {
        (Some(port), Some(assignment)) if port != assignment.port() => {
            return Err(ApplicationError::Conflict);
        }
        (Some(port), None) => inner
            .journal
            .checkpoint_restore_sdk(root, binding, Some((port, token()?)))
            .map_err(map_journal)?,
        (_, assignment) => assignment,
    })
}

pub(super) fn resolve_restore_branch<H: ControllerHost>(
    inner: &Inner<H>,
    destination: &LifecycleAccessIdentity,
    context: &AuthenticatedCenterContext,
    now: i64,
    original: &CheckpointPreparation,
    location: (&Path, &HostBranchParent, &SourceProcessIdentity),
) -> Result<Option<(RestoreBranchScope, RestoreBranchCredential)>, ApplicationError> {
    let (root, carrier, process) = location;
    let Some(branch) = &original.restore_branch else {
        return Ok(None);
    };
    if original.domain != CheckpointPreparationDomain::Restore {
        return Err(ApplicationError::Conflict);
    }
    if let Some(route) = &original.source_route {
        let selector = inner
            .journal
            .checkpoint_restore_branch_selector(carrier, branch)
            .map_err(map_journal)?;
        let assignment = inner
            .journal
            .checkpoint_restored_branch_source(
                root,
                (&route.execution, &original.reader.operation),
                route,
                carrier,
                process,
            )
            .map_err(map_journal)?;
        return Ok(Some((
            RestoreBranchScope {
                selector,
                port: assignment.port().get(),
            },
            RestoreBranchCredential::Selected(assignment),
        )));
    }
    let (selector, route) = inner
        .journal
        .resolve_checkpoint_restore_branch(destination, context, now, carrier, branch)
        .map_err(map_journal)?;
    Ok(Some((
        RestoreBranchScope {
            selector,
            port: route.port().get(),
        },
        RestoreBranchCredential::Initial(route),
    )))
}

fn revoke_restore_routes<H: ControllerHost>(
    inner: &Inner<H>,
    binding: &PreparationBinding<'_>,
) -> Result<(), ApplicationError> {
    let carrier = binding.carrier;
    if let Some(route) = &binding.original.source_route {
        if let Some(pins) = inner.restored_data_pin(carrier, route)? {
            pins.revoke();
        }
    } else if let Some(branch) = binding.branch {
        if let Some(pins) = inner.restore_branch_pin(carrier.sandbox(), &branch.selector) {
            pins.revoke();
        }
    } else {
        revoke_original_routes(inner, carrier.sandbox());
    }
    Ok(())
}

fn observe_restore_drain(
    observer: Option<&RestoreDrainObserver>,
    check: RestoreDrainCheck,
    result: Result<bool, ApplicationError>,
) -> Result<bool, ApplicationError> {
    if let Some(observer) = observer {
        observer(check, &result);
    }
    result
}

pub(super) fn require_restore_drain<H: ControllerHost>(
    inner: &Inner<H>,
    binding: &PreparationBinding<'_>,
    observer: Option<&RestoreDrainObserver>,
) -> Result<(), ApplicationError> {
    revoke_restore_routes(inner, binding)?;
    let carrier = binding.carrier;
    if let Some(branch) = binding.branch {
        let pins = if let Some(route) = &binding.original.source_route {
            inner
                .restored_data_pin(carrier, route)
                .map(|pin| pin.is_none_or(RestoredDataPins::drained))
        } else {
            Ok(inner
                .restore_branch_pin(carrier.sandbox(), &branch.selector)
                .is_none_or(BranchPins::drained))
        };
        if !observe_restore_drain(observer, RestoreDrainCheck::ResponsePins, pins)?
            || !observe_restore_drain(
                observer,
                RestoreDrainCheck::HostRoutes,
                BranchRelayPort::new(branch.port)
                    .ok_or(ApplicationError::Conflict)
                    .and_then(|port| {
                        inner.host.branch_data_gate_drained(
                            carrier.sandbox(),
                            carrier.vm(),
                            carrier.generation(),
                            port,
                        )
                    }),
            )?
        {
            return Err(ApplicationError::Busy);
        }
        return Ok(());
    }
    let pins = inner
        .original_data_drains
        .get(&carrier.sandbox().0)
        .is_none_or(DataLease::routes_dropped);
    if !observe_restore_drain(observer, RestoreDrainCheck::ResponsePins, Ok(pins))? {
        return Err(ApplicationError::Busy);
    }
    let physical = (|| {
        let slot = inner
            .journal
            .host_slot_context(carrier.sandbox())
            .map_err(map_journal)?
            .ok_or(ApplicationError::OutcomeUnknown)?;
        if slot.binding.vm != carrier.vm() || slot.binding.generation != carrier.generation() {
            return Err(ApplicationError::OutcomeUnknown);
        }
        inner.host.restore_original_data_drained(&slot)
    })();
    if !observe_restore_drain(observer, RestoreDrainCheck::HostRoutes, physical)? {
        return Err(ApplicationError::Busy);
    }
    Ok(())
}

// Restore owns only the source listener; lifecycle stop also revokes branches.
fn revoke_original_routes<H: ControllerHost>(inner: &Inner<H>, sandbox: core::SandboxId) {
    if let Some(signals) = inner.data_revocations.get(&sandbox.0) {
        for signal in signals {
            signal.send_replace(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ApplicationError, RestoreDrainCheck, observe_restore_drain};
    use std::sync::Mutex;

    #[test]
    fn drain_observer_preserves_an_original_busy_clear_and_failed_result() {
        let observed = Mutex::new(Vec::new());
        let observer = |check, result: &Result<bool, ApplicationError>| {
            observed.lock().unwrap().push((check, *result));
        };
        for (check, result) in [
            (RestoreDrainCheck::ResponsePins, Ok(false)),
            (RestoreDrainCheck::ResponsePins, Ok(true)),
            (
                RestoreDrainCheck::HostRoutes,
                Err(ApplicationError::OutcomeUnknown),
            ),
        ] {
            assert_eq!(
                observe_restore_drain(Some(&observer), check, result),
                result
            );
            assert_eq!(observe_restore_drain(None, check, result), result);
        }
        assert_eq!(
            observed.into_inner().unwrap(),
            [
                (RestoreDrainCheck::ResponsePins, Ok(false)),
                (RestoreDrainCheck::ResponsePins, Ok(true)),
                (
                    RestoreDrainCheck::HostRoutes,
                    Err(ApplicationError::OutcomeUnknown)
                ),
            ],
        );
    }
}
