//! Bounded original Retire receipt, independent of the center's later ack.
//! It is written only alongside the actual native Retire and exact source
//! removal. A missing native row alone never establishes cleanup.
use super::{
    codec,
    model::{Inbox, Session},
    source_work,
};
use crate::{InternalLocalBinding, JournalError};
use rusqlite::Connection;
use sandbox_controller_core::{
    self as core,
    maintenance::retirement::{QuiescenceStatus, RetireRequest},
};
use sandproof_protocol::lifecycle::{ContentDigest, LifecycleOperation};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NativeRetirementReceipt {
    local: InternalLocalBinding,
    request_binding: ContentDigest,
    retirement: RetireRequest,
}

pub(super) trait RetirementEncoding {
    fn encode_intent(
        value: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
    ) -> Result<Vec<u8>, serde_json::Error>;
    fn digest(bytes: &[u8]) -> ContentDigest;
    fn encode_receipt(value: &NativeRetirementReceipt) -> Result<Vec<u8>, serde_json::Error>;
}

pub(super) struct StandardRetirementEncoding;
impl RetirementEncoding for StandardRetirementEncoding {
    fn encode_intent(
        value: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
    ) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(value)
    }
    fn digest(bytes: &[u8]) -> ContentDigest {
        source_work::digest(bytes)
    }
    fn encode_receipt(value: &NativeRetirementReceipt) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(value)
    }
}

/// Pure saved native-retirement receipt validation guard extracted from
/// `native_retirement::validate_saved_using`.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "pure decision mirrors every saved receipt, session, and quiescence invariant"
)]
pub(crate) fn native_retirement_receipt_valid(
    session_terminal: bool,
    session_local: Option<InternalLocalBinding>,
    saved_local: InternalLocalBinding,
    last_operation: &LifecycleOperation,
    last_accepted_version: u64,
    session_current_version: u64,
    last_local_operation: Option<core::OperationId>,
    saved_request_binding: ContentDigest,
    expected_request_binding: ContentDigest,
    request: RetireRequest,
    encoded_len: usize,
) -> bool {
    let qc = request.quiescence;
    session_terminal
        && session_local == Some(saved_local)
        && is_destroy_operation(last_operation)
        && last_accepted_version == session_current_version
        && last_local_operation == Some(request.operation)
        && saved_request_binding == expected_request_binding
        && request.sandbox == saved_local.sandbox
        && request.owner == saved_local.owner
        && qc.sandbox == request.sandbox
        && qc.owner == request.owner
        && qc.epoch == request.epoch
        && qc.operation == request.operation
        && matches!(qc.worker_drained, QuiescenceStatus::Confirmed)
        && matches!(qc.data_connections_drained, QuiescenceStatus::Confirmed)
        && matches!(qc.host_resources_reclaimed, QuiescenceStatus::Confirmed)
        && matches!(qc.external_pins_released, QuiescenceStatus::Confirmed)
        && encoded_len <= 8192
}

/// Pure native-retirement readiness guard extracted from `native_retirement::ready`.
#[must_use]
pub(crate) fn permits_native_retirement_ready(
    session_terminal: bool,
    has_saved_receipt: bool,
    last_operation: &LifecycleOperation,
    last_local_operation: Option<core::OperationId>,
    local_owner: core::TenantId,
    row: &core::SandboxRecord,
    world_cleanup_ok: bool,
) -> bool {
    session_terminal
        && !has_saved_receipt
        && is_destroy_operation(last_operation)
        && row.terminal
        && row.phase == core::Phase::Destroyed
        && row.owner == local_owner
        && row
            .current_operation
            .is_some_and(|op| Some(op.id) == last_local_operation)
        && world_cleanup_ok
}

pub(super) fn validate_saved(session: &Session) -> Result<(), JournalError> {
    validate_saved_using::<StandardRetirementEncoding>(session)
}

pub(super) fn validate_saved_using<E: RetirementEncoding>(
    session: &Session,
) -> Result<(), JournalError> {
    let Some(saved) = &session.native_retirement else {
        return Ok(());
    };
    let last = session.last_entry().ok_or(JournalError::CorruptStore)?;
    let expected_binding = E::digest(&E::encode_intent(&last.intent)?);
    let encoded_len = E::encode_receipt(saved)?.len();
    if !native_retirement_receipt_valid(
        session.terminal,
        session.local,
        saved.local,
        &last.intent.request.operation,
        last.intent.accepted_version,
        session.current_version,
        last.local_operation,
        saved.request_binding,
        expected_binding,
        saved.retirement,
        encoded_len,
    ) {
        return Err(JournalError::CorruptStore);
    }
    Ok(())
}

pub(super) fn cleaned(session: &Session, world: &core::World) -> Result<bool, JournalError> {
    validate_saved(session)?;
    let Some(saved) = &session.native_retirement else {
        return Ok(false);
    };
    if world.sandbox_record(saved.local.sandbox).is_some() {
        return Err(JournalError::CorruptStore);
    }
    Ok(true)
}

fn terminal_session(inbox: &Inbox, sandbox: core::SandboxId) -> Option<&Session> {
    inbox
        .sessions
        .iter()
        .find(|session| session.local.is_some_and(|local| local.sandbox == sandbox))
}

// Only the terminal original Retire path may discharge this metadata pin.
// General pinned/save logic remains unchanged for every other session.
pub(in crate::controller) fn ready(
    connection: &Connection,
    world: &core::World,
    sandbox: core::SandboxId,
) -> Result<bool, JournalError> {
    let Some(inbox) = codec::load(connection)? else {
        return Ok(false);
    };
    let Some(session) = terminal_session(&inbox, sandbox) else {
        return Ok(false);
    };
    let local = session.local.ok_or(JournalError::CorruptStore)?;
    let last = session.entries.last().ok_or(JournalError::CorruptStore)?;
    let Some(row) = world.sandbox_record(sandbox) else {
        return Ok(false);
    };
    if !permits_native_retirement_ready(
        session.terminal,
        session.native_retirement.is_some(),
        &last.intent.request.operation,
        last.local_operation,
        local.owner,
        row,
        core::maintenance::retirement::validate_terminal_cleanup(world, sandbox).is_ok(),
    ) {
        return Ok(false);
    }
    match source_work::validate_terminal_sources(connection, world, sandbox) {
        Ok(_) => Ok(true),
        Err(JournalError::UnresolvedAction) => Ok(false),
        Err(error) => Err(error),
    }
}

// Called only after the SAME transaction applied this exact native request,
// before original SQL/source details are removed. No external caller flag.
pub(in crate::controller) fn record(
    connection: &Connection,
    before: &core::World,
    after: &core::World,
    request: RetireRequest,
    release: Option<crate::HostReleaseWitness>,
) -> Result<(), JournalError> {
    let Some(mut inbox) = codec::load(connection)? else {
        return Ok(());
    };
    let Some(index) = inbox.sessions.iter().position(|session| {
        session
            .local
            .is_some_and(|local| local.sandbox == request.sandbox)
    }) else {
        return Ok(());
    };
    if !ready(connection, before, request.sandbox)?
        || after.sandbox_record(request.sandbox).is_some()
    {
        return Err(JournalError::UnresolvedAction);
    }
    let session = &mut inbox.sessions[index];
    let local = session.local.ok_or(JournalError::CorruptStore)?;
    let original = before
        .sandbox_record(request.sandbox)
        .ok_or(JournalError::CorruptStore)?;
    if request.owner != original.owner
        || request.epoch != original.epoch
        || request.quiescence.workspace != original.workspace
        || original
            .current_operation
            .is_none_or(|op| op.id != request.operation)
    {
        return Err(JournalError::Conflict);
    }
    session.native_retirement = Some(NativeRetirementReceipt {
        local,
        request_binding: source_work::digest(&serde_json::to_vec(
            &session
                .entries
                .last()
                .ok_or(JournalError::CorruptStore)?
                .intent,
        )?),
        retirement: request,
    });
    validate_saved(session)?;
    #[cfg(not(unix))]
    let _ = release;
    let has_release = release.is_some();
    let has_incarnation = session.incarnation.is_some();
    #[cfg(unix)]
    let has_matching_fence =
        if let (Some(release_witness), Some(incarnation)) = (release, session.incarnation) {
            let destroy = &session
                .last_entry()
                .ok_or(JournalError::CorruptStore)?
                .intent;
            super::super::checkpoint_material::fenced_exit::needs_native_retirement(
                connection,
                destroy,
                local,
                incarnation,
                release_witness,
            )?
        } else {
            false
        };
    #[cfg(not(unix))]
    let has_matching_fence = false;
    match super::super::deltabox_guard::decide_native_retirement_hook(
        has_release,
        has_incarnation,
        has_matching_fence,
    ) {
        super::super::deltabox_guard::NativeRetirementHookDecision::NoOp => {}
        super::super::deltabox_guard::NativeRetirementHookDecision::RecordRetirement => {
            #[cfg(unix)]
            if let (Some(release), Some(incarnation)) = (release, session.incarnation) {
                let destroy = &session
                    .last_entry()
                    .ok_or(JournalError::CorruptStore)?
                    .intent;
                super::super::checkpoint_material::fenced_exit::record_retirement(
                    connection,
                    destroy,
                    local,
                    incarnation,
                    release,
                )?;
            }
        }
    }
    codec::save(connection, &inbox)
}

pub(crate) fn is_destroy_operation(operation: &LifecycleOperation) -> bool {
    matches!(operation, LifecycleOperation::Destroy { .. })
}
