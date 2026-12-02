//! Dispatch data only to the confirmed replacement listener in its original carrier.
use super::{
    ApplicationError, ControllerApplication, ControllerHost, DataAuthorization, DataKind,
    DataLease, DataTarget, Inner, RelayReaper, TrackedRelayChild, core, map_journal, same_secret,
    watch,
};
use crate::{
    JournalError,
    application::{HostBranchParent, branching::BranchAccessIdentity},
    capture::SourceProcessIdentity,
    controller::RestoreSdkAssignment,
};
use sandproof_protocol::{
    checkpoint::{TargetId, restore::RestoreRouteIdentity},
    lifecycle::{AuthenticatedCenterContext, LifecycleAccessIdentity},
};
use std::path::{Path, PathBuf};

/// Pins the carrier and its selected listener through tracked relay launch.
pub struct RestoredDataPermit {
    root: PathBuf,
    identity: LifecycleAccessIdentity,
    route: RestoreRouteIdentity,
    context: AuthenticatedCenterContext,
    kind: DataKind,
    carrier: HostBranchParent,
    process: SourceProcessIdentity,
    assignment: RestoreSdkAssignment,
    revoked: watch::Receiver<bool>,
    drain: DataLease,
    _gate: std::fs::File,
}

impl DataAuthorization for RestoredDataPermit {
    fn target(&self) -> DataTarget {
        DataTarget {
            vm: self.carrier.vm(),
            generation: self.carrier.generation(),
        }
    }

    fn revocation(&mut self) -> &mut watch::Receiver<bool> {
        &mut self.revoked
    }

    fn drain(&self) -> &DataLease {
        &self.drain
    }
}

#[derive(Clone, Copy)]
struct RestoredAccess<'a> {
    root: &'a Path,
    identity: &'a LifecycleAccessIdentity,
    route: &'a RestoreRouteIdentity,
    context: &'a AuthenticatedCenterContext,
    kind: DataKind,
}

fn route_error(error: JournalError) -> ApplicationError {
    match error {
        JournalError::Conflict | JournalError::UnsupportedStore => ApplicationError::NotFound,
        other => map_journal(other),
    }
}

fn resolve<H: ControllerHost>(
    inner: &Inner<H>,
    access: RestoredAccess<'_>,
    now: i64,
) -> Result<
    (
        HostBranchParent,
        SourceProcessIdentity,
        RestoreSdkAssignment,
    ),
    ApplicationError,
> {
    let RestoredAccess {
        root,
        identity,
        route,
        context,
        kind,
    } = access;
    if !route.matches_parent(identity) {
        return Err(ApplicationError::NotFound);
    }
    let journal = &inner.journal;
    let carrier = journal
        .current_branch_parent(identity, context, now)
        .map_err(route_error)?;
    let branch = match &route.execution.target {
        TargetId::Original { .. } => {
            let world = journal.world().map_err(map_journal)?;
            let record = world
                .sandbox_record(carrier.sandbox())
                .ok_or(ApplicationError::NotFound)?;
            let actor = core::Actor::Tenant(record.owner);
            let access = match kind {
                DataKind::Exec => core::AccessInput::Exec(actor, carrier.sandbox(), carrier.vm()),
                DataKind::FileRead => {
                    core::AccessInput::FileRead(actor, carrier.sandbox(), carrier.generation())
                }
                DataKind::FileWrite => {
                    core::AccessInput::FileWrite(actor, carrier.sandbox(), carrier.generation())
                }
            };
            journal
                .check(core::ControllerInput::Access(access))
                .map_err(route_error)?;
            None
        }
        TargetId::Branch { branch } => {
            let selector = journal
                .checkpoint_restore_branch_selector(&carrier, branch)
                .map_err(route_error)?;
            let original = journal
                .host_branch_data_route(
                    &BranchAccessIdentity {
                        parent: identity.clone(),
                        selector: selector.clone(),
                    },
                    context,
                    kind,
                    now,
                )
                .map_err(route_error)?;
            if original.parent() != &carrier {
                return Err(ApplicationError::NotFound);
            }
            Some(selector)
        }
    };
    let process = journal
        .source_for_capture::<H::Evidence>(carrier.sandbox())
        .map_err(route_error)?;
    let assignment = journal
        .checkpoint_restored_sdk_route(root, route, &carrier, &process, branch.as_ref())
        .map_err(route_error)?;
    Ok((carrier, process, assignment))
}

impl<H: ControllerHost> ControllerApplication<H> {
    /// Resolve host-only credentials from the selected assignment and hold a
    /// shared gate and drain pin. The original listener is never a fallback.
    ///
    /// # Errors
    /// Incomplete, expired or changed bindings are denied before any relay.
    pub fn lifecycle_restored_data_authorization(
        &self,
        root: &Path,
        identity: &LifecycleAccessIdentity,
        route: &RestoreRouteIdentity,
        context: &AuthenticatedCenterContext,
        kind: DataKind,
        verify: impl FnOnce(
            &H,
            &HostBranchParent,
            &SourceProcessIdentity,
        ) -> Result<(), ApplicationError>,
    ) -> Result<(RestoredDataPermit, String), ApplicationError> {
        let mut inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        let (carrier, process, assignment) = resolve(
            &inner,
            RestoredAccess {
                root,
                identity,
                route,
                context,
                kind,
            },
            self.clock.now_ms()?,
        )?;
        let sandbox = carrier.sandbox();
        let gate = inner
            .host
            .acquire_data_gate(sandbox, carrier.vm(), carrier.generation())?
            .ok_or(ApplicationError::Busy)?;
        verify(&inner.host, &carrier, &process)?;
        let signals = inner
            .restored_data_revocations
            .entry(sandbox.0)
            .or_default();
        signals.retain(|sender| sender.receiver_count() != 0 || !*sender.borrow());
        if signals.last().is_none_or(|sender| *sender.borrow()) {
            signals.push(watch::channel(false).0);
        }
        let revoked = signals.last().ok_or(ApplicationError::Busy)?.subscribe();
        let drain = inner.data_drains.entry(sandbox.0).or_default().clone();
        let credential = assignment.credential().to_owned();
        Ok((
            RestoredDataPermit {
                root: root.to_owned(),
                identity: identity.clone(),
                route: route.clone(),
                context: context.clone(),
                kind,
                carrier,
                process,
                assignment,
                revoked,
                drain,
                _gate: gate,
            },
            credential,
        ))
    }

    /// Recheck the entire selection while starting the tracked relay. The
    /// body and response continue using the original host transfer budget.
    ///
    /// # Errors
    /// Revoked, foreign or changed assignments never open a relay.
    pub fn spawn_restored_data_relay(
        &self,
        permit: &RestoredDataPermit,
        control: bool,
        verify: impl FnOnce(
            &H,
            &HostBranchParent,
            &SourceProcessIdentity,
        ) -> Result<(), ApplicationError>,
    ) -> Result<TrackedRelayChild, ApplicationError> {
        let inner = self.inner.lock().map_err(|_| ApplicationError::Busy)?;
        if *permit.revoked.borrow() {
            return Err(ApplicationError::NotFound);
        }
        let (carrier, process, assignment) = resolve(
            &inner,
            RestoredAccess {
                root: &permit.root,
                identity: &permit.identity,
                route: &permit.route,
                context: &permit.context,
                kind: permit.kind,
            },
            self.clock.now_ms()?,
        )?;
        if carrier != permit.carrier
            || process != permit.process
            || assignment.port() != permit.assignment.port()
            || !same_secret(
                assignment.credential().as_bytes(),
                permit.assignment.credential().as_bytes(),
            )
        {
            return Err(ApplicationError::NotFound);
        }
        verify(&inner.host, &carrier, &process)?;
        let reaper = RelayReaper::new()?;
        inner
            .host
            .spawn_branch_data_relay(
                carrier.sandbox(),
                carrier.vm(),
                carrier.generation(),
                assignment.port(),
                control,
            )
            .map(|child| reaper.attach(child))
    }
}
