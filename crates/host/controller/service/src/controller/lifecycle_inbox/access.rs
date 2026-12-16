//! Resolve the current authenticated data identity to the original local row.
use super::{ControllerJournal, codec};
use crate::{InternalLocalBinding, JournalError};
use sandproof_protocol::lifecycle::{
    AuthenticatedCenterContext, LifecycleAccessIdentity, LifecycleOperation,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalAccessDecision {
    Allow,
    RejectConflict,
    CorruptMissingRecord,
}

/// Pure lifecycle local-access authorization guard extracted from
/// `ControllerJournal::lifecycle_access_local`.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "pure gate mirrors session, incarnation, operation, and sandbox-record preconditions"
)]
pub(crate) fn decide_lifecycle_local_access(
    session_terminal: bool,
    session_current_version: u64,
    identity_accepted_version: u64,
    session_incarnation: Option<sandproof_protocol::lifecycle::IncarnationId>,
    identity_incarnation: sandproof_protocol::lifecycle::IncarnationId,
    operation: &LifecycleOperation,
    entry_local_operation: Option<sandbox_controller_core::OperationId>,
    local_operation: sandbox_controller_core::OperationId,
    applied_deadline: Option<i64>,
    unload_resolved: bool,
    record: Option<&sandbox_controller_core::SandboxRecord>,
    local_owner: sandbox_controller_core::TenantId,
) -> LocalAccessDecision {
    if session_terminal
        || session_current_version != identity_accepted_version
        || session_incarnation != Some(identity_incarnation)
    {
        return LocalAccessDecision::RejectConflict;
    }
    let operation_allows = match operation {
        LifecycleOperation::Create { .. } | LifecycleOperation::Resume { .. } => {
            entry_local_operation == Some(local_operation)
        }
        LifecycleOperation::Renew { .. } => applied_deadline.is_some(),
        LifecycleOperation::Unload { .. } => unload_resolved,
        LifecycleOperation::Destroy {} => false,
    };
    if !operation_allows {
        return LocalAccessDecision::RejectConflict;
    }
    let Some(record) = record else {
        return LocalAccessDecision::CorruptMissingRecord;
    };
    if record.owner != local_owner
        || record.terminal
        || record.phase != sandbox_controller_core::Phase::Running
    {
        return LocalAccessDecision::RejectConflict;
    }
    LocalAccessDecision::Allow
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckpointRouteDecision {
    CleanedTerminalNone,
    ForwardCurrent,
    UnresolvedAction,
}

/// Pure checkpoint management route decision extracted from
/// `ControllerJournal::checkpoint_management_route`.
#[must_use]
pub(crate) fn decide_checkpoint_route(
    session_terminal: bool,
    destroy_cleaned_ok: bool,
    session_incarnation: Option<sandproof_protocol::lifecycle::IncarnationId>,
    original_incarnation: sandproof_protocol::lifecycle::IncarnationId,
    node_matches: bool,
) -> CheckpointRouteDecision {
    if session_terminal {
        if destroy_cleaned_ok {
            CheckpointRouteDecision::CleanedTerminalNone
        } else {
            CheckpointRouteDecision::UnresolvedAction
        }
    } else if session_incarnation != Some(original_incarnation) || !node_matches {
        CheckpointRouteDecision::UnresolvedAction
    } else {
        CheckpointRouteDecision::ForwardCurrent
    }
}

impl ControllerJournal {
    /// Observe exact current Destroy against original cleanup/release evidence.
    /// Recording the terminal intent alone is never a positive result.
    /// # Errors
    /// Wrong full key, stale request, changed writer and corrupt facts refuse.
    pub fn lifecycle_destroy_cleaned(
        &self,
        intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
    ) -> Result<bool, JournalError> {
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let cleaned = destroy_cleaned(&tx, &world, &inbox, intent, context)?;
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(cleaned)
    }

    /// This lookup supplies no native Access permission or relay launch. The
    /// caller must keep its authority lock through the original checks/pinning.
    /// # Errors
    /// Stale order/incarnation, terminal, foreign or unknown full keys refuse.
    pub fn lifecycle_access_local(
        &self,
        identity: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
    ) -> Result<InternalLocalBinding, JournalError> {
        identity
            .validate(context)
            .map_err(|_| JournalError::Conflict)?;
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        inbox.verify_context(context)?;
        let session = inbox
            .sessions
            .iter()
            .find(|session| {
                session.id == identity.session && session.owner == identity.operation.owner
            })
            .ok_or(JournalError::Conflict)?;
        let entry = session
            .entries
            .iter()
            .find(|entry| {
                entry.intent.accepted_version == identity.accepted_version
                    && entry.intent.request.binding.key == identity.operation
                    && entry.intent.request.binding.node == identity.node
            })
            .ok_or(JournalError::Conflict)?;
        let local = session.local.ok_or(JournalError::Conflict)?;
        // A continued Unload retains this execution/incarnation but has its
        // own exact current access key. Historical Ready alone grants nothing.
        match decide_lifecycle_local_access(
            session.terminal,
            session.current_version,
            identity.accepted_version,
            session.incarnation,
            identity.incarnation,
            &entry.intent.request.operation,
            entry.local_operation,
            local.operation,
            entry.applied_deadline,
            entry
                .unload_resolution
                .as_ref()
                .is_some_and(|r| r.result().is_some()),
            world.sandbox_record(local.sandbox),
            local.owner,
        ) {
            LocalAccessDecision::Allow => {}
            LocalAccessDecision::RejectConflict => return Err(JournalError::Conflict),
            LocalAccessDecision::CorruptMissingRecord => return Err(JournalError::CorruptStore),
        }
        tx.commit()?;
        Ok(local)
    }

    /// Resolve the same physical incarnation after an adopted Save. A newer
    /// access key may select that incarnation, but never a replacement VM.
    /// A missing/currently inaccessible execution alone is not exit evidence.
    pub(crate) fn checkpoint_staging_route(
        &self,
        original: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<LifecycleAccessIdentity>, JournalError> {
        self.checkpoint_management_route(original, context, false)
    }

    // Only published retirement may use a compacted Renew as a lookup hint.
    // Its caller also compares the full original Restore fence, preparation
    // and selected listener under the native gate before any guest action.
    pub(crate) fn checkpoint_restore_retirement_route(
        &self,
        original: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<LifecycleAccessIdentity>, JournalError> {
        self.checkpoint_management_route(original, context, true)
    }

    fn checkpoint_management_route(
        &self,
        original: &LifecycleAccessIdentity,
        context: &AuthenticatedCenterContext,
        allow_compacted_renew: bool,
    ) -> Result<Option<LifecycleAccessIdentity>, JournalError> {
        use sandproof_protocol::lifecycle::TerminalStatus;

        original
            .validate(context)
            .map_err(|_| JournalError::Conflict)?;
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        codec::validate(&tx, &world)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        inbox.verify_context(context)?;
        let Some(session) = inbox.sessions.iter().find(|session| {
            session.id == original.session && session.owner == original.operation.owner
        }) else {
            if inbox.lanes.iter().any(|lane| {
                lane.last_retired.as_ref().is_some_and(|last| {
                    let binding = &last.request.request.binding;
                    last.status == TerminalStatus::Cleaned
                        && last.request.center == original.center
                        && binding.session == original.session
                        && binding.key.owner == original.operation.owner
                        && binding.node == original.node
                        && last.request.accepted_version > original.accepted_version
                })
            }) {
                return Ok(None);
            }
            return Err(JournalError::UnresolvedAction);
        };
        let retained = session
            .entries
            .iter()
            .find(|entry| entry.intent.accepted_version == original.accepted_version);
        let readback = match retained {
            Some(entry) => {
                entry.intent.request.binding.key == original.operation
                    && entry.intent.request.binding.node == original.node
            }
            None => {
                allow_compacted_renew
                    && original.operation.window.get() == 2
                    && session
                        .compacted_sdk_through
                        .is_some_and(|through| original.accepted_version <= through)
            }
        };
        if !readback {
            return Err(JournalError::Conflict);
        }
        let current = &session
            .last_entry()
            .ok_or(JournalError::CorruptStore)?
            .intent;
        let destroy_cleaned_ok = if session.terminal {
            destroy_cleaned(&tx, &world, &inbox, current, context)?
        } else {
            false
        };
        match decide_checkpoint_route(
            session.terminal,
            destroy_cleaned_ok,
            session.incarnation,
            original.incarnation,
            current.request.binding.node == original.node,
        ) {
            CheckpointRouteDecision::CleanedTerminalNone => Ok(None),
            CheckpointRouteDecision::UnresolvedAction => Err(JournalError::UnresolvedAction),
            CheckpointRouteDecision::ForwardCurrent => {
                let mut route = original.clone();
                route.operation = current.request.binding.key.clone();
                route.accepted_version = current.accepted_version;
                Ok(Some(route))
            }
        }
    }
}

// Shared by readonly observation, durable confirmation and retirement. This
// exact native/provider condition cannot be supplied by a wire success flag.
pub(super) fn destroy_cleaned(
    connection: &rusqlite::Connection,
    world: &sandbox_controller_core::World,
    inbox: &super::model::Inbox,
    intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
    context: &AuthenticatedCenterContext,
) -> Result<bool, JournalError> {
    super::authenticated(inbox, intent, context)?;
    if !matches!(intent.request.operation, LifecycleOperation::Destroy {}) {
        return Err(JournalError::Conflict);
    }
    if inbox.lanes.iter().any(|lane| {
        lane.last_retired.as_ref().is_some_and(|last| {
            last.request == *intent
                && last.status == sandproof_protocol::lifecycle::TerminalStatus::Cleaned
        })
    }) {
        return Ok(true);
    }
    let (s, e) = inbox.find(intent)?.ok_or(JournalError::Conflict)?;
    let state = inbox.state(s, e);
    if !state.current || !state.terminal {
        return Err(JournalError::Conflict);
    }
    if super::source_work::retains_session(connection, &intent.request.binding.session)? {
        return Ok(false);
    }
    if super::native_retirement::cleaned(&inbox.sessions[s], world)? {
        return Ok(true);
    }
    let Some(local) = state.local else {
        return Ok(true);
    };
    let no_extended_work = world.resource_index(local.sandbox).snapshots.is_empty()
        && world.operation_records().iter().all(|(key, _)| {
            key.sandbox != local.sandbox
                || world
                    .operation_plan(*key)
                    .is_some_and(|plan| plan.capture.is_none() && plan.restore_from.is_none())
        })
        && world.effect_ids().iter().all(|effect| {
            effect.command().sandbox() != local.sandbox
                || !matches!(
                    world.effect_status(effect),
                    Some(
                        sandbox_controller_core::EffectStatus::Dispatched
                            | sandbox_controller_core::EffectStatus::OutcomeUnknown
                    )
                )
        });
    Ok(no_extended_work && super::internal_inbox::native_cleaned(connection, world, local)?)
}

impl ControllerJournal {
    /// Check the global descriptor from the original accepted Create. The
    /// caller already checked access to this parent and holds its authority lock.
    pub(crate) fn checkpoint_validation_template_matches(
        &self,
        identity: &LifecycleAccessIdentity,
        revision: &sandproof_protocol::ResourceId,
        digest: &sandproof_protocol::lifecycle::ContentDigest,
    ) -> Result<bool, JournalError> {
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let inbox = codec::load(&tx)?.ok_or(JournalError::UnsupportedStore)?;
        let session = inbox.sessions.iter().find(|session| {
            session.id == identity.session && session.owner == identity.operation.owner
        });
        let matches = session.is_some_and(|session| {
            session.entries.iter().any(|entry| {
                matches!(&entry.intent.request.operation,
                    LifecycleOperation::Create { create, .. }
                    if create.template_revision == *revision
                        && &create.template_digest == digest.as_bytes())
            })
        });
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(matches)
    }

    /// Resolve the current native operation and its exact credential purpose.
    /// # Errors
    /// Stale work, a mismatched generation or missing `RestoreClaim` is refused.
    pub fn lifecycle_launch_target(
        &self,
        key: sandbox_controller_core::OperationKey,
    ) -> Result<crate::application::LifecycleLaunchTarget, JournalError> {
        use crate::application::LifecycleLaunchTarget;
        let world = self.world()?;
        let tx = self.journal.connection.unchecked_transaction()?;
        self.committed_world.check_identity(&tx)?;
        let Some(inbox) = codec::load(&tx)? else {
            return Ok(LifecycleLaunchTarget::Unmanaged);
        };
        codec::validate(&tx, &world)?;
        let Some(session) = inbox.sessions.iter().find(|session| {
            session
                .local
                .is_some_and(|local| local.sandbox == key.sandbox)
        }) else {
            return Ok(LifecycleLaunchTarget::Unmanaged);
        };
        let entry = session
            .entries
            .iter()
            .find(|entry| {
                entry.intent.accepted_version == session.current_version
                    && entry.local_operation == Some(key.operation)
            })
            .filter(|_| !session.terminal && session.refusal.is_none())
            .ok_or(JournalError::Conflict)?;
        let target = match &entry.intent.request.operation {
            LifecycleOperation::Create {
                target_incarnation, ..
            } if session.incarnation == Some(*target_incarnation) => {
                LifecycleLaunchTarget::Create(create_workspace(&entry.intent)?)
            }
            LifecycleOperation::Resume {
                target_incarnation, ..
            } if session.incarnation == Some(*target_incarnation) => {
                let original = session
                    .entries
                    .iter()
                    .find(|entry| {
                        matches!(
                            entry.intent.request.operation,
                            LifecycleOperation::Create { .. }
                        )
                    })
                    .ok_or(JournalError::CorruptStore)?;
                LifecycleLaunchTarget::Resume(super::source_work::restore::launch_target(
                    &tx,
                    &world,
                    &entry.intent,
                    key,
                    create_workspace(&original.intent)?,
                )?)
            }
            _ => return Err(JournalError::Conflict),
        };
        self.committed_world.check_identity(&tx)?;
        tx.commit()?;
        Ok(target)
    }
}

fn create_workspace(
    intent: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
) -> Result<sandproof_protocol::checkpoint::host::InitialWorkspaceTarget, JournalError> {
    let LifecycleOperation::Create { create, .. } = &intent.request.operation else {
        return Err(JournalError::CorruptStore);
    };
    Ok(
        sandproof_protocol::checkpoint::host::InitialWorkspaceTarget {
            create: intent.request.binding.key.clone(),
            session: intent.request.binding.session.clone(),
            startup_deadline_ms: Some(
                create
                    .startup_deadline_ms
                    .try_into()
                    .map_err(|_| JournalError::CorruptStore)?,
            ),
        },
    )
}
