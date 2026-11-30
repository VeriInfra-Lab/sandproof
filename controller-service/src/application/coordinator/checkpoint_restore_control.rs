//! Protected control exchange for restore effects outside material preparation.

use super::{
    ApplicationError, ControllerApplication, ControllerHost, Inner, core, data_credentials,
    map_journal, token,
};
use crate::{
    JournalError,
    application::{HostBranchParent, HostBranchRoute, branching::BranchRelayPort},
    capture::SourceProcessIdentity,
    controller::{
        CheckpointPreparation, CheckpointPreparationDomain, CheckpointPreparationStatus,
        PreparationBinding, RestoreBranchScope, RestoreFenceStatus, RestoreSdkAssignment,
    },
};
use sandproof_protocol::lifecycle::{
    AuthenticatedCenterContext, ContentDigest, LifecycleAccessIdentity,
};
use std::path::Path;

type Admission<B> = Box<
    dyn FnOnce(&B, &str, Option<BranchRelayPort>) -> Result<Option<ContentDigest>, JournalError>
        + Send,
>;

/// Policy for access to the exact original carrier's private control channel.
pub enum CheckpointRestoreIngress<B> {
    /// Source or admission observation before affecting ingress.
    Read,
    /// Confirm a physical coexistence reservation before first closing C.
    Close(Admission<B>),
    /// Require the original durable fence, drain and never create a fence.
    Drained,
    /// Keep-source phases may never proceed after a replacement assignment.
    KeepSource,
    /// Read the original assignment. Only the confirmed original activation
    /// receives a protected planned port and can create an assignment.
    SelectedSdk {
        prepared: ContentDigest,
        port: Option<BranchRelayPort>,
    },
    /// Reopen only C after the trusted caller confirms KeepSource and the
    /// callback proves the original application listener is restored.
    ReopenSource,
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
        ) -> Result<T, JournalError>,
    ) -> Result<T, ApplicationError> {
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
        let carrier = inner
            .journal
            .require_checkpoint_reader_destination(destination, context, self.clock.now_ms()?)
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
            destination,
            context,
            self.clock.now_ms()?,
            original,
            &carrier,
        )?;
        let binding = PreparationBinding {
            branch: branch.as_ref().map(|(scope, _)| scope),
            original,
            carrier: &carrier,
            process: &process,
        };
        let source_port = branch.as_ref().map(|(_, route)| route.port());
        let prior = inner
            .journal
            .checkpoint_preparation(root, &binding)
            .map_err(map_journal)?;
        let driver = connect(&inner.host, &carrier, &process)?;
        let selected_sdk = match &ingress {
            CheckpointRestoreIngress::SelectedSdk { prepared, port } => Some((*prepared, *port)),
            _ => None,
        };
        let reopen_source = matches!(ingress, CheckpointRestoreIngress::ReopenSource);
        let keep_source = reopen_source || matches!(ingress, CheckpointRestoreIngress::KeepSource);
        if !matches!(ingress, CheckpointRestoreIngress::Read) {
            let mut fence = inner
                .journal
                .bind_checkpoint_restore_fence(root, &binding, None)
                .map_err(map_journal)?;
            if fence == RestoreFenceStatus::Absent
                && let CheckpointRestoreIngress::Close(admitted) = ingress
            {
                inner
                    .journal
                    .verify_checkpoint_restore_material(root, work)
                    .map_err(map_journal)?;
                let credential = match &branch {
                    Some((_, route)) => route.token().to_owned(),
                    None => data_credentials::verify_target(
                        &inner,
                        carrier.sandbox(),
                        carrier.generation(),
                    )?,
                };
                let Some(reservation) =
                    admitted(&driver, &credential, source_port).map_err(map_journal)?
                else {
                    return Err(ApplicationError::OutcomeUnknown);
                };
                connect(&inner.host, &carrier, &process)?;
                let result =
                    inner
                        .journal
                        .bind_checkpoint_restore_fence(root, &binding, Some(reservation));
                if result.is_ok() || matches!(result, Err(JournalError::CommitUncertain(_))) {
                    revoke_restore_routes(&inner, &carrier, binding.branch);
                }
                fence = result.map_err(map_journal)?;
            }
            let source_already_open = fence == RestoreFenceStatus::SourceOpen && reopen_source;
            if source_already_open {
                let observed = apply(&driver, prior, None, source_port).map_err(map_journal)?;
                connect(&inner.host, &carrier, &process)?;
                if let Some(scope) = binding.branch {
                    inner.reopen_branch_restore_pin(carrier.sandbox(), &scope.selector)?;
                }
                return Ok(observed);
            }
            if fence != RestoreFenceStatus::Closed {
                return Err(ApplicationError::OutcomeUnknown);
            }
            require_restore_drain(&inner, &carrier, binding.branch)?;
        }
        if keep_source
            && inner
                .journal
                .checkpoint_restore_sdk(root, &binding, None)
                .map_err(map_journal)?
                .is_some()
        {
            return Err(ApplicationError::Conflict);
        }
        let assignment = if let Some((prepared, port)) = selected_sdk {
            match &prior {
                CheckpointPreparationStatus::Prepared(digests)
                    if digests.as_slice() == [prepared] => {}
                CheckpointPreparationStatus::Prepared(_) => return Err(ApplicationError::Conflict),
                _ => return Err(ApplicationError::OutcomeUnknown),
            }
            let assignment = inner
                .journal
                .checkpoint_restore_sdk(root, &binding, None)
                .map_err(map_journal)?;
            match (port, assignment) {
                (Some(port), Some(assignment)) if port != assignment.port() => {
                    return Err(ApplicationError::Conflict);
                }
                (Some(port), None) => inner
                    .journal
                    .checkpoint_restore_sdk(root, &binding, Some((port, token()?)))
                    .map_err(map_journal)?,
                (_, assignment) => assignment,
            }
        } else {
            None
        };
        let observed =
            apply(&driver, prior, assignment.as_ref(), source_port).map_err(map_journal)?;
        connect(&inner.host, &carrier, &process)?;
        if reopen_source {
            inner
                .journal
                .reopen_checkpoint_restore_source(&binding)
                .map_err(map_journal)?;
        }
        if reopen_source && let Some(scope) = binding.branch {
            inner.reopen_branch_restore_pin(carrier.sandbox(), &scope.selector)?;
        }
        Ok(observed)
    }
}

pub(super) fn resolve_restore_branch<H: ControllerHost>(
    inner: &Inner<H>,
    destination: &LifecycleAccessIdentity,
    context: &AuthenticatedCenterContext,
    now: i64,
    original: &CheckpointPreparation,
    carrier: &HostBranchParent,
) -> Result<Option<(RestoreBranchScope, HostBranchRoute)>, ApplicationError> {
    let Some(branch) = &original.restore_branch else {
        return Ok(None);
    };
    if original.domain != CheckpointPreparationDomain::Restore {
        return Err(ApplicationError::Conflict);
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
        route,
    )))
}

fn revoke_restore_routes<H: ControllerHost>(
    inner: &Inner<H>,
    carrier: &HostBranchParent,
    branch: Option<&RestoreBranchScope>,
) {
    if let Some(branch) = branch {
        if let Some(pins) = inner.restore_branch_pin(carrier.sandbox(), &branch.selector) {
            pins.revoke();
        }
    } else {
        revoke_original_routes(inner, carrier.sandbox());
    }
}

pub(super) fn require_restore_drain<H: ControllerHost>(
    inner: &Inner<H>,
    carrier: &HostBranchParent,
    branch: Option<&RestoreBranchScope>,
) -> Result<(), ApplicationError> {
    revoke_restore_routes(inner, carrier, branch);
    if let Some(branch) = branch {
        if inner
            .restore_branch_pin(carrier.sandbox(), &branch.selector)
            .is_some_and(|pins| !pins.drained())
            || !inner.host.branch_data_gate_drained(
                carrier.sandbox(),
                carrier.vm(),
                carrier.generation(),
                BranchRelayPort::new(branch.port).ok_or(ApplicationError::Conflict)?,
            )?
        {
            return Err(ApplicationError::Busy);
        }
        return Ok(());
    }
    if inner
        .original_data_drains
        .get(&carrier.sandbox().0)
        .is_some_and(|drain| !drain.routes_dropped())
    {
        return Err(ApplicationError::Busy);
    }
    let slot = inner
        .journal
        .host_slot_context(carrier.sandbox())
        .map_err(map_journal)?
        .ok_or(ApplicationError::OutcomeUnknown)?;
    if slot.binding.vm != carrier.vm() || slot.binding.generation != carrier.generation() {
        return Err(ApplicationError::OutcomeUnknown);
    }
    if !inner.host.restore_original_data_drained(&slot)? {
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
