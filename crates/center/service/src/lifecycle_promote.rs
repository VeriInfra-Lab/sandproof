//! Center orchestration for end-to-end Mode 2 -> Mode 1 winner promotion.
//!
//! `PromoteRecord` lives solely on the hosting `host`'s `SQLite` WAL (zero Redis
//! dual-write). Center validates owner/deployment/version, queries host state,
//! drives Phase 1 (`PinAndApply`) while Mode 1 is `Running`, executes standard
//! Mode 1 synchronous `Unload` to snapshot RAM + disk, and drives Phase 2
//! (`CommitAndSettle`).

use crate::application::tenant_id;
use crate::business::SharedBusinessAuthority;
use crate::{CenterApplication, CenterConfig, HostPort, TemplateProvider};
use sandproof_api::PortError;
use sandproof_center_core::{Sandbox, SessionPhase};
use sandproof_internal::promote::{HostPromoteCall, HostPromotePhase, HostPromoteQuery};
use sandproof_protocol::TenantId;
use sandproof_protocol::lifecycle::{
    ContentDigest, LifecycleAccessIdentity, LifecycleOperation, MAX_PROMOTE_DIFF_BYTES,
    PROTOCOL_VERSION, PromoteRequestAdmission, PublicAcceptance, PublicPromoteRequest,
    PublicPromoteState, PublicPromoteView, PublicSessionPhase, PublicSessionView,
    PublicUnloadRequest, SessionId, UnloadOutcome, format_promote_key,
    valid_promote_key_for_session, validate_public_promote_request,
};
use std::time::Instant;

fn check_promote_admission(
    request: &PublicPromoteRequest,
    expected_version_matches: bool,
) -> Result<(), PortError> {
    match validate_public_promote_request(
        request.winner_branch_id,
        request.winner_snapshot_id,
        request.expected_accepted_version,
        request.diff_bytes,
        MAX_PROMOTE_DIFF_BYTES,
        expected_version_matches,
    ) {
        PromoteRequestAdmission::Admit => Ok(()),
        PromoteRequestAdmission::RejectInvalidWinner
        | PromoteRequestAdmission::RejectInvalidVersion
        | PromoteRequestAdmission::RejectDiffTooLarge => Err(PortError::Invalid),
        PromoteRequestAdmission::RejectVersionMismatch => Err(PortError::Conflict),
    }
}

fn running_access_identity(record: &Sandbox) -> Result<LifecycleAccessIdentity, PortError> {
    let last_op = record.operations().last().ok_or(PortError::Conflict)?;
    let current = last_op.intent();
    let incarnation = match &current.request.operation {
        LifecycleOperation::Create {
            target_incarnation, ..
        }
        | LifecycleOperation::Resume {
            target_incarnation, ..
        } => *target_incarnation,
        LifecycleOperation::Renew { incarnation, .. } => *incarnation,
        LifecycleOperation::Unload {
            source_incarnation, ..
        } if last_op
            .unloaded()
            .and_then(|obs| obs.outcome.continued())
            .is_some() =>
        {
            *source_incarnation
        }
        _ => return Err(PortError::Conflict),
    };
    Ok(LifecycleAccessIdentity {
        protocol_version: PROTOCOL_VERSION,
        center: current.center.clone(),
        node: current.request.binding.node.clone(),
        session: current.request.binding.session.clone(),
        operation: current.request.binding.key.clone(),
        accepted_version: current.accepted_version,
        incarnation,
    })
}

fn verify_same_request(
    view: &PublicPromoteView,
    request: &PublicPromoteRequest,
) -> Result<(), PortError> {
    if view.winner_branch_id == request.winner_branch_id
        && view.winner_snapshot_id == request.winner_snapshot_id
        && view.diff_digest == Some(request.diff_digest)
        && view.diff_bytes == request.diff_bytes
    {
        Ok(())
    } else {
        Err(PortError::Conflict)
    }
}

fn poll_unload_completion(
    session: &SessionId,
    config: &CenterConfig,
    mut query_fn: impl FnMut(&SessionId) -> Result<PublicSessionView, PortError>,
) -> Result<(), PortError> {
    let poll_deadline = Instant::now() + config.reply_timeout;
    loop {
        let view = match query_fn(session) {
            Ok(view) => view,
            Err(PortError::Busy) => {
                let remaining = poll_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(PortError::Busy);
                }
                std::thread::sleep(config.poll_interval.min(remaining));
                continue;
            }
            Err(error) => return Err(error),
        };
        match view.phase {
            PublicSessionPhase::Unloaded => match view.unload_outcome {
                Some(UnloadOutcome::OriginalContinued { .. }) => return Err(PortError::Conflict),
                Some(UnloadOutcome::Unloaded { .. }) | None => return Ok(()),
                Some(UnloadOutcome::Pending) => {}
            },
            PublicSessionPhase::Unloading => {}
            PublicSessionPhase::Running => {
                if matches!(
                    view.unload_outcome,
                    Some(UnloadOutcome::OriginalContinued { .. })
                ) {
                    return Err(PortError::Conflict);
                }
            }
            PublicSessionPhase::Creating
            | PublicSessionPhase::Renewing
            | PublicSessionPhase::Resuming
            | PublicSessionPhase::Terminating
            | PublicSessionPhase::Cleaned
            | PublicSessionPhase::StateLost => return Err(PortError::Conflict),
        }
        let remaining = poll_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(PortError::Busy);
        }
        std::thread::sleep(config.poll_interval.min(remaining));
    }
}

#[allow(clippy::too_many_arguments)]
fn commit_and_settle_phase<H: HostPort>(
    hosts: &H,
    config: &CenterConfig,
    node: sandproof_protocol::internal::NodeIdentity,
    session: SessionId,
    key: sandproof_protocol::lifecycle::OperationKey,
    mode1_commit_version: u64,
    diff_digest: ContentDigest,
    diff_bytes: u64,
) -> Result<PublicPromoteView, PortError> {
    if mode1_commit_version == 0 {
        return Err(PortError::Conflict);
    }
    let reply = hosts.promote_lifecycle(
        &HostPromoteCall {
            node,
            session,
            key,
            phase: HostPromotePhase::CommitAndSettle {
                mode1_commit_version,
                diff_digest,
                diff_bytes,
            },
        },
        config.reply_timeout,
    )?;
    Ok(reply.view)
}

fn decide_promote_plan(
    existing: &PublicPromoteView,
    request: &PublicPromoteRequest,
    record: &Sandbox,
) -> Result<PromotePlan, PortError> {
    let last_op = record
        .operations()
        .last()
        .ok_or(PortError::OutcomeUnknown)?;
    let current_version = last_op.intent().accepted_version;
    let phase = record.phase();
    match existing.state {
        PublicPromoteState::Settled => {
            verify_same_request(existing, request)?;
            let next_ver = request
                .expected_accepted_version
                .checked_add(1)
                .ok_or(PortError::Conflict)?;
            check_promote_admission(request, existing.mode1_commit_version == next_ver)?;
            Ok(PromotePlan::AlreadySettled)
        }
        PublicPromoteState::Mode1Committed => {
            verify_same_request(existing, request)?;
            let next_ver = request
                .expected_accepted_version
                .checked_add(1)
                .ok_or(PortError::Conflict)?;
            check_promote_admission(request, existing.mode1_commit_version == next_ver)?;
            Ok(PromotePlan::CommitOnly(existing.mode1_commit_version))
        }
        PublicPromoteState::Idle => {
            if record
                .operations()
                .iter()
                .any(|op| op.intent().request.binding.key == request.key)
            {
                return Err(PortError::Conflict);
            }
            check_promote_admission(
                request,
                current_version == request.expected_accepted_version,
            )?;
            if phase != SessionPhase::Running {
                return Err(PortError::Conflict);
            }
            Ok(PromotePlan::Full { run_phase_1: true })
        }
        PublicPromoteState::WinnerPinned | PublicPromoteState::Mode1Applying => {
            verify_same_request(existing, request)?;
            match phase {
                SessionPhase::Running => {
                    check_promote_admission(
                        request,
                        current_version == request.expected_accepted_version,
                    )?;
                    Ok(PromotePlan::Full { run_phase_1: true })
                }
                SessionPhase::Unloading | SessionPhase::Unloaded => {
                    if existing.state != PublicPromoteState::Mode1Applying
                        || !existing.diff_applied
                        || !matches!(
                            last_op.intent().request.operation,
                            LifecycleOperation::Unload { .. }
                        )
                        || last_op.intent().request.binding.key != request.key
                    {
                        return Err(PortError::Conflict);
                    }
                    let next_ver = request
                        .expected_accepted_version
                        .checked_add(1)
                        .ok_or(PortError::Conflict)?;
                    check_promote_admission(request, current_version == next_ver)?;
                    Ok(PromotePlan::Full { run_phase_1: false })
                }
                SessionPhase::Creating
                | SessionPhase::Renewing
                | SessionPhase::Resuming
                | SessionPhase::Terminating
                | SessionPhase::Cleaned
                | SessionPhase::StateLost => Err(PortError::Conflict),
            }
        }
    }
}

enum PromotePlan {
    AlreadySettled,
    CommitOnly(u64),
    Full { run_phase_1: bool },
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn promote_lifecycle_with<H: HostPort>(
    hosts: &H,
    config: &CenterConfig,
    owner: &str,
    session: &SessionId,
    request: &PublicPromoteRequest,
    lookup_record: impl FnOnce(&TenantId, &SessionId) -> Result<Sandbox, PortError>,
    unload_fn: impl FnOnce(&SessionId, &PublicUnloadRequest) -> Result<PublicAcceptance, PortError>,
    query_fn: impl FnMut(&SessionId) -> Result<PublicSessionView, PortError>,
) -> Result<PublicPromoteView, PortError> {
    let owner_id = tenant_id(owner)?;
    if request.key.owner != owner_id {
        return Err(PortError::Conflict);
    }
    let record = lookup_record(&owner_id, session)?;
    let last_op = record
        .operations()
        .last()
        .ok_or(PortError::OutcomeUnknown)?;
    let node = last_op.intent().request.binding.node.clone();
    if request.key.deployment != node.deployment_id {
        return Err(PortError::Conflict);
    }

    let promote_key = format_promote_key(session, &request.key);
    let mut existing = hosts
        .query_promote(
            &HostPromoteQuery {
                node: node.clone(),
                session: session.clone(),
                promote_key,
            },
            config.reply_timeout,
        )?
        .view;
    existing.key.owner = owner_id;

    let run_phase_1 = match decide_promote_plan(&existing, request, &record)? {
        PromotePlan::AlreadySettled => return Ok(existing),
        PromotePlan::CommitOnly(version) => {
            return commit_and_settle_phase(
                hosts,
                config,
                node,
                session.clone(),
                request.key.clone(),
                version,
                request.diff_digest,
                request.diff_bytes,
            );
        }
        PromotePlan::Full { run_phase_1 } => run_phase_1,
    };

    if run_phase_1 {
        let access = running_access_identity(&record)?;
        hosts.promote_lifecycle(
            &HostPromoteCall {
                node: node.clone(),
                session: session.clone(),
                key: request.key.clone(),
                phase: HostPromotePhase::PinAndApply {
                    access,
                    winner_branch_id: request.winner_branch_id,
                    winner_snapshot_id: request.winner_snapshot_id,
                    expected_accepted_version: request.expected_accepted_version,
                    diff_digest: request.diff_digest,
                    diff_bytes: request.diff_bytes,
                    diff_manifest: request.diff_manifest.clone(),
                },
            },
            config.reply_timeout,
        )?;
    }

    let unload_req = PublicUnloadRequest {
        window: request.key.window,
        sequence: request.key.sequence,
        expected_version: request.expected_accepted_version,
    };
    let unload_acceptance = unload_fn(session, &unload_req)?;
    poll_unload_completion(session, config, query_fn)?;
    commit_and_settle_phase(
        hosts,
        config,
        node,
        session.clone(),
        request.key.clone(),
        unload_acceptance.accepted_version,
        request.diff_digest,
        request.diff_bytes,
    )
}

// Promote orchestration helpers end here.

pub(crate) fn query_promote_with<H: HostPort>(
    hosts: &H,
    config: &CenterConfig,
    owner: &str,
    session: &SessionId,
    promote_key: &str,
    lookup_record: impl FnOnce(&TenantId, &SessionId) -> Result<Sandbox, PortError>,
) -> Result<PublicPromoteView, PortError> {
    let owner_id = tenant_id(owner)?;
    let record = lookup_record(&owner_id, session)?;
    if !valid_promote_key_for_session(session, promote_key) {
        return Err(PortError::NotFound);
    }
    let node = record
        .operations()
        .last()
        .ok_or(PortError::OutcomeUnknown)?
        .intent()
        .request
        .binding
        .node
        .clone();
    let mut view = hosts
        .query_promote(
            &HostPromoteQuery {
                node,
                session: session.clone(),
                promote_key: promote_key.to_owned(),
            },
            config.reply_timeout,
        )?
        .view;
    view.key.owner = owner_id;
    Ok(view)
}

impl<H: HostPort, T: TemplateProvider> CenterApplication<SharedBusinessAuthority, H, T> {
    /// End-to-end Mode 2 -> Mode 1 winner promotion across host and Mode 1 `Unload`.
    ///
    /// # Errors
    /// Rejects forged owners, missing/foreign sessions, non-`Running` phases,
    /// version/winner conflicts, invalid manifests, or host/unload failures.
    pub fn promote_lifecycle(
        &self,
        owner: &str,
        session: &SessionId,
        request: &PublicPromoteRequest,
    ) -> Result<PublicPromoteView, PortError> {
        promote_lifecycle_with(
            &self.hosts,
            &self.config,
            owner,
            session,
            request,
            |owner_id, sess| {
                self.authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?
                    .public_lifecycle_record(owner_id, sess)
            },
            |sess, unload_req| self.unload_lifecycle(owner, sess, unload_req),
            |sess| self.query_lifecycle(owner, sess),
        )
    }

    /// Query durable promote state from the hosting node's `SQLite` WAL.
    ///
    /// # Errors
    /// Returns `NotFound` for missing/foreign sessions or malformed promote keys.
    pub fn query_promote(
        &self,
        owner: &str,
        session: &SessionId,
        promote_key: &str,
    ) -> Result<PublicPromoteView, PortError> {
        query_promote_with(
            &self.hosts,
            &self.config,
            owner,
            session,
            promote_key,
            |owner_id, sess| {
                self.authority
                    .lock()
                    .map_err(|_| PortError::OutcomeUnknown)?
                    .public_lifecycle_record(owner_id, sess)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sandproof_center_core::{
        AvailableTemplate, Bounds, CenterState, LifecycleSubmission, LifecycleWindow, NodeMode,
        NodeRegistration, TenantBudget,
    };
    use sandproof_internal::promote::HostPromoteReply;
    use sandproof_protocol::internal::{NodeIdentity, lifecycle::Resources};
    use sandproof_protocol::lifecycle::{
        CenterIdentity, ContentDigest, CreateObservation, CurrentCreateReadiness,
        CurrentReadyFacts, OperationKey, UnloadObservation, UnloadedFacts,
    };
    use std::sync::Mutex;
    use std::time::Duration;

    fn node() -> NodeIdentity {
        NodeIdentity {
            deployment_id: "deployment".try_into().unwrap(),
            node_id: "host-a".try_into().unwrap(),
            node_generation: 1.try_into().unwrap(),
        }
    }

    fn center() -> CenterIdentity {
        CenterIdentity {
            deployment: node().deployment_id,
            center: "center-1".try_into().unwrap(),
        }
    }

    fn resources(count: u64) -> Resources {
        Resources {
            instances: count,
            cpu: count,
            memory_bytes: count * 256 * 1024 * 1024,
            disk_bytes: count * 1024 * 1024 * 1024,
        }
    }

    fn test_config() -> CenterConfig {
        CenterConfig {
            domain: "localhost".into(),
            max_timeout_secs: 600,
            max_lifetime_secs: 600,
            startup_timeout_secs: 60,
            reply_timeout: Duration::from_millis(200),
            poll_interval: Duration::from_millis(5),
            public_ipv4_enabled: false,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn create_running_state(unloaded: bool) -> (CenterState, SessionId) {
        let mut state = CenterState::new(
            node().deployment_id,
            Bounds {
                max_nodes: 1,
                max_templates_per_node: 1,
                max_sandboxes: 4,
                operations_per_sandbox: 8,
                max_options_bytes: 1024,
                result_retention_ms: 100,
                platform: resources(4),
            },
            vec![NodeRegistration {
                retention_slots: 4,
                role: sandproof_center_core::NodeRole::Runtime,
                identity: node(),
                limit: resources(4),
                mode: NodeMode::Accepting,
                healthy_until_ms: u64::MAX,
                free: resources(4),
                free_execution_slots: None,
                templates: vec![AvailableTemplate {
                    revision: "tmpl-r1".try_into().unwrap(),
                    digest: [7; 32],
                }],
                protocol_version: 2,
            }],
            vec![TenantBudget {
                tenant: "8".try_into().unwrap(),
                limit: resources(4),
            }],
            center(),
            vec![LifecycleWindow {
                owner: "8".try_into().unwrap(),
                window: 1.try_into().unwrap(),
            }],
        )
        .unwrap();

        let owner: TenantId = "8".try_into().unwrap();
        let create_key = OperationKey {
            deployment: node().deployment_id,
            owner: owner.clone(),
            window: 1.try_into().unwrap(),
            sequence: 1.try_into().unwrap(),
        };
        let create_sub = LifecycleSubmission::Create {
            key: create_key,
            parameters: sandproof_protocol::lifecycle::CreateParameters {
                template_revision: "tmpl-r1".try_into().unwrap(),
                template_digest: [7; 32],
                resources: resources(1),
                options: b"{}".to_vec(),
                startup_timeout_ms: 1000,
                timeout_ms: 60_000,
                max_lifetime_ms: 120_000,
            },
        };
        let (next, create_intent) = state.accept_lifecycle(&owner, &create_sub, 10).unwrap();
        state = next;
        let session = create_intent.request.binding.session.clone();
        let create_obs = CreateObservation {
            request: create_intent.clone(),
            current_request: create_intent,
            historical_create_succeeded: true,
            readiness: CurrentCreateReadiness::Observed {
                facts: CurrentReadyFacts {
                    started_at_ms: 10,
                    observed_at_ms: 20,
                    end_at_ms: 60_010,
                    max_end_at_ms: 120_010,
                    startup_deadline_ms: 1_010,
                },
            },
        };
        state = state
            .accept_lifecycle_create_observation(&create_obs)
            .unwrap();

        if unloaded {
            let unload_sub = LifecycleSubmission::Unload {
                key: OperationKey {
                    deployment: node().deployment_id,
                    owner: owner.clone(),
                    window: 1.try_into().unwrap(),
                    sequence: 2.try_into().unwrap(),
                },
                session: session.clone(),
                expected_version: 1,
            };
            let (next, unload_intent) = state.accept_lifecycle(&owner, &unload_sub, 30).unwrap();
            state = next;
            let (source_incarnation, capture) = match &unload_intent.request.operation {
                LifecycleOperation::Unload {
                    source_incarnation,
                    capture,
                } => (*source_incarnation, *capture),
                _ => unreachable!(),
            };
            let unload_obs = UnloadObservation {
                request: unload_intent,
                outcome: UnloadOutcome::Unloaded {
                    facts: UnloadedFacts {
                        source_incarnation,
                        capture,
                        manifest_digest: ContentDigest::from_sha256([9; 32]),
                        material_bytes: 4096,
                        started_at_ms: 10,
                        end_at_ms: 60_010,
                        max_end_at_ms: 120_010,
                        startup_deadline_ms: 1_010,
                    },
                },
            };
            state = state
                .accept_lifecycle_unload_observation(&unload_obs, 40)
                .unwrap();
        }
        (state, session)
    }

    #[derive(Default)]
    struct MockHost {
        state: Mutex<Option<PublicPromoteView>>,
        calls: Mutex<Vec<String>>,
    }

    impl MockHost {
        fn with_initial(view: PublicPromoteView) -> Self {
            Self {
                state: Mutex::new(Some(view)),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl HostPort for MockHost {
        fn promote_lifecycle(
            &self,
            call: &HostPromoteCall,
            _deadline: Duration,
        ) -> Result<HostPromoteReply, PortError> {
            let mut guard = self.state.lock().unwrap();
            let promote_key = format_promote_key(&call.session, &call.key);
            match &call.phase {
                HostPromotePhase::PinAndApply {
                    winner_branch_id,
                    winner_snapshot_id,
                    diff_digest,
                    diff_bytes,
                    ..
                } => {
                    self.calls.lock().unwrap().push("pin_and_apply".into());
                    let view = PublicPromoteView {
                        session: call.session.clone(),
                        promote_key,
                        key: call.key.clone(),
                        state: PublicPromoteState::Mode1Applying,
                        winner_branch_id: *winner_branch_id,
                        winner_snapshot_id: *winner_snapshot_id,
                        mode1_commit_version: 0,
                        winner_pinned_mode2: true,
                        mode1_durable: false,
                        diff_digest: Some(*diff_digest),
                        diff_bytes: *diff_bytes,
                        diff_applied: true,
                    };
                    *guard = Some(view.clone());
                    Ok(HostPromoteReply { view })
                }
                HostPromotePhase::CommitAndSettle {
                    mode1_commit_version,
                    diff_digest,
                    diff_bytes,
                } => {
                    self.calls.lock().unwrap().push("commit_and_settle".into());
                    let current = guard.clone().ok_or(PortError::Conflict)?;
                    let view = PublicPromoteView {
                        session: call.session.clone(),
                        promote_key,
                        key: call.key.clone(),
                        state: PublicPromoteState::Settled,
                        winner_branch_id: current.winner_branch_id,
                        winner_snapshot_id: current.winner_snapshot_id,
                        mode1_commit_version: *mode1_commit_version,
                        winner_pinned_mode2: false,
                        mode1_durable: true,
                        diff_digest: Some(*diff_digest),
                        diff_bytes: *diff_bytes,
                        diff_applied: true,
                    };
                    *guard = Some(view.clone());
                    Ok(HostPromoteReply { view })
                }
            }
        }

        fn query_promote(
            &self,
            query: &HostPromoteQuery,
            _deadline: Duration,
        ) -> Result<HostPromoteReply, PortError> {
            self.calls.lock().unwrap().push("query".into());
            let guard = self.state.lock().unwrap();
            let view = guard.clone().unwrap_or(PublicPromoteView {
                session: query.session.clone(),
                promote_key: query.promote_key.clone(),
                key: OperationKey {
                    deployment: query.node.deployment_id.clone(),
                    owner: "host-query".try_into().unwrap(),
                    window: 1.try_into().unwrap(),
                    sequence: 2.try_into().unwrap(),
                },
                state: PublicPromoteState::Idle,
                winner_branch_id: 0,
                winner_snapshot_id: 0,
                mode1_commit_version: 0,
                winner_pinned_mode2: false,
                mode1_durable: false,
                diff_digest: None,
                diff_bytes: 0,
                diff_applied: false,
            });
            Ok(HostPromoteReply { view })
        }
    }

    fn promote_req(
        session: &SessionId,
        expected_version: u64,
        diff_bytes: u64,
    ) -> PublicPromoteRequest {
        let _ = session;
        PublicPromoteRequest {
            key: OperationKey {
                deployment: node().deployment_id,
                owner: "8".try_into().unwrap(),
                window: 1.try_into().unwrap(),
                sequence: 2.try_into().unwrap(),
            },
            winner_branch_id: 55,
            winner_snapshot_id: 66,
            expected_accepted_version: expected_version,
            diff_digest: ContentDigest::from_sha256([0xAB; 32]),
            diff_bytes,
            diff_manifest: None,
        }
    }

    fn drive_with_state(
        state: &Mutex<CenterState>,
        host: &MockHost,
        owner: &str,
        session: &SessionId,
        request: &PublicPromoteRequest,
    ) -> Result<PublicPromoteView, PortError> {
        let owner_t: TenantId = owner.try_into().unwrap();
        let unload_called = Mutex::new(false);
        promote_lifecycle_with(
            host,
            &test_config(),
            owner,
            session,
            request,
            |o, s| {
                state
                    .lock()
                    .unwrap()
                    .lifecycle_session(o, s)
                    .cloned()
                    .ok_or(PortError::NotFound)
            },
            |s, unload_req| {
                *unload_called.lock().unwrap() = true;
                let mut guard = state.lock().unwrap();
                let req_key = OperationKey {
                    deployment: node().deployment_id,
                    owner: owner_t.clone(),
                    window: unload_req.window,
                    sequence: unload_req.sequence,
                };
                if let Some(record) = guard.lifecycle_session(&owner_t, s)
                    && record.phase() == SessionPhase::Unloaded
                    && let Some(last_op) = record.operations().last()
                    && last_op.intent().request.binding.key == req_key
                {
                    return Ok(PublicAcceptance {
                        session: s.clone(),
                        key: req_key,
                        accepted_version: last_op.intent().accepted_version,
                    });
                }
                let sub = LifecycleSubmission::Unload {
                    key: req_key,
                    session: s.clone(),
                    expected_version: unload_req.expected_version,
                };
                let (next, intent) = guard
                    .accept_lifecycle(&owner_t, &sub, 30)
                    .map_err(|_| PortError::Conflict)?;
                let (source_incarnation, capture) = match &intent.request.operation {
                    LifecycleOperation::Unload {
                        source_incarnation,
                        capture,
                    } => (*source_incarnation, *capture),
                    _ => unreachable!(),
                };
                let obs = UnloadObservation {
                    request: intent.clone(),
                    outcome: UnloadOutcome::Unloaded {
                        facts: UnloadedFacts {
                            source_incarnation,
                            capture,
                            manifest_digest: ContentDigest::from_sha256([9; 32]),
                            material_bytes: 4096,
                            started_at_ms: 10,
                            end_at_ms: 60_010,
                            max_end_at_ms: 120_010,
                            startup_deadline_ms: 1_010,
                        },
                    },
                };
                *guard = next
                    .accept_lifecycle_unload_observation(&obs, 40)
                    .map_err(|_| PortError::Conflict)?;
                Ok(PublicAcceptance {
                    session: s.clone(),
                    key: intent.request.binding.key,
                    accepted_version: intent.accepted_version,
                })
            },
            |s| {
                let guard = state.lock().unwrap();
                let record = guard
                    .lifecycle_session(&owner_t, s)
                    .ok_or(PortError::NotFound)?;
                let last = record.operations().last().unwrap();
                Ok(PublicSessionView {
                    session: s.clone(),
                    operation: last.intent().request.binding.key.clone(),
                    current_version: last.intent().accepted_version,
                    phase: match record.phase() {
                        SessionPhase::Unloaded => PublicSessionPhase::Unloaded,
                        SessionPhase::Running => PublicSessionPhase::Running,
                        _ => PublicSessionPhase::Unloading,
                    },
                    unload_outcome: last.unloaded().map(|u| u.outcome.clone()),
                    create_refusal: None,
                })
            },
        )
    }

    #[test]
    fn happy_path_promotes_and_settles_and_is_idempotent() {
        let (initial, session) = create_running_state(false);
        let state = Mutex::new(initial);
        let host = MockHost::default();
        let req = promote_req(&session, 1, 0);

        let view = drive_with_state(&state, &host, "8", &session, &req).unwrap();
        assert_eq!(view.state, PublicPromoteState::Settled);
        assert_eq!(view.winner_branch_id, 55);
        assert_eq!(view.winner_snapshot_id, 66);
        assert_eq!(view.mode1_commit_version, 2);
        assert!(!view.winner_pinned_mode2);
        assert!(view.mode1_durable);
        assert_eq!(
            *host.calls.lock().unwrap(),
            vec!["query", "pin_and_apply", "commit_and_settle"]
        );

        // Crash-retry from Settled returns idempotently without calling PinAndApply or CommitAndSettle again.
        host.calls.lock().unwrap().clear();
        let replay = drive_with_state(&state, &host, "8", &session, &req).unwrap();
        assert_eq!(replay, view);
        assert_eq!(*host.calls.lock().unwrap(), vec!["query"]);
    }

    #[test]
    fn rejects_version_mismatch_non_running_forged_owner_and_oversized_diff() {
        let (running, session) = create_running_state(false);
        let running_state = Mutex::new(running);
        let host = MockHost::default();

        // Expected accepted version mismatch -> Conflict
        let bad_ver = promote_req(&session, 99, 0);
        assert_eq!(
            drive_with_state(&running_state, &host, "8", &session, &bad_ver),
            Err(PortError::Conflict)
        );

        // Forged owner -> Conflict
        let mut forged = promote_req(&session, 1, 0);
        forged.key.owner = "999".try_into().unwrap();
        assert_eq!(
            drive_with_state(&running_state, &host, "8", &session, &forged),
            Err(PortError::Conflict)
        );

        // Diff too large -> Invalid
        let oversized = promote_req(&session, 1, MAX_PROMOTE_DIFF_BYTES + 1);
        assert_eq!(
            drive_with_state(&running_state, &host, "8", &session, &oversized),
            Err(PortError::Invalid)
        );

        // Non-Running (Unloaded) when Idle -> Conflict
        let (unloaded, unloaded_session) = create_running_state(true);
        let unloaded_state = Mutex::new(unloaded);
        let req_unloaded = promote_req(&unloaded_session, 2, 0);
        assert_eq!(
            drive_with_state(
                &unloaded_state,
                &host,
                "8",
                &unloaded_session,
                &req_unloaded
            ),
            Err(PortError::Conflict)
        );
    }

    #[test]
    fn crash_retry_from_mode1_committed_skips_phase1_and_unload_and_settles_directly() {
        let (unloaded, session) = create_running_state(true);
        let state = Mutex::new(unloaded);
        let req = promote_req(&session, 1, 0);
        let promote_key = format_promote_key(&session, &req.key);
        let host = MockHost::with_initial(PublicPromoteView {
            session: session.clone(),
            promote_key,
            key: req.key.clone(),
            state: PublicPromoteState::Mode1Committed,
            winner_branch_id: 55,
            winner_snapshot_id: 66,
            mode1_commit_version: 2,
            winner_pinned_mode2: true,
            mode1_durable: true,
            diff_digest: Some(req.diff_digest),
            diff_bytes: req.diff_bytes,
            diff_applied: true,
        });

        let view = drive_with_state(&state, &host, "8", &session, &req).unwrap();
        assert_eq!(view.state, PublicPromoteState::Settled);
        assert_eq!(view.mode1_commit_version, 2);
        assert!(view.mode1_durable);
        assert!(!view.winner_pinned_mode2);
        // Skipped PinAndApply and Unload; jumped straight to CommitAndSettle.
        assert_eq!(
            *host.calls.lock().unwrap(),
            vec!["query", "commit_and_settle"]
        );
    }

    #[test]
    fn rejects_key_reuse_on_idle_and_altered_digest_replay() {
        let (running, session) = create_running_state(false);
        let state = Mutex::new(running);
        let host = MockHost::default();

        // Reusing Create's (window=1, sequence=1) key on Idle -> Conflict
        let mut reused_key_req = promote_req(&session, 1, 0);
        reused_key_req.key.sequence = 1.try_into().unwrap();
        assert_eq!(
            drive_with_state(&state, &host, "8", &session, &reused_key_req),
            Err(PortError::Conflict)
        );
        assert_eq!(*host.calls.lock().unwrap(), vec!["query"]);

        // Altered diff_digest on Settled/Mode1Committed/Mode1Applying replay -> Conflict
        let req = promote_req(&session, 1, 0);
        drive_with_state(&state, &host, "8", &session, &req).unwrap();

        let mut altered_digest = req.clone();
        altered_digest.diff_digest = ContentDigest::from_sha256([0xCD; 32]);
        assert_eq!(
            drive_with_state(&state, &host, "8", &session, &altered_digest),
            Err(PortError::Conflict)
        );

        let mut altered_bytes = req;
        altered_bytes.diff_bytes = 123;
        assert_eq!(
            drive_with_state(&state, &host, "8", &session, &altered_bytes),
            Err(PortError::Conflict)
        );
    }

    #[test]
    fn crash_retry_on_unloaded_requires_mode1_applying_diff_applied_and_matching_unload_key() {
        let (unloaded, session) = create_running_state(true);
        let state = Mutex::new(unloaded);
        let req = promote_req(&session, 1, 0);
        let promote_key = format_promote_key(&session, &req.key);

        // 1. WinnerPinned on Unloaded -> Conflict (diff was never applied!)
        let host_pinned = MockHost::with_initial(PublicPromoteView {
            session: session.clone(),
            promote_key: promote_key.clone(),
            key: req.key.clone(),
            state: PublicPromoteState::WinnerPinned,
            winner_branch_id: 55,
            winner_snapshot_id: 66,
            mode1_commit_version: 0,
            winner_pinned_mode2: true,
            mode1_durable: false,
            diff_digest: Some(req.diff_digest),
            diff_bytes: req.diff_bytes,
            diff_applied: false,
        });
        assert_eq!(
            drive_with_state(&state, &host_pinned, "8", &session, &req),
            Err(PortError::Conflict)
        );

        // 2. Mode1Applying with diff_applied == false on Unloaded -> Conflict
        let host_unapplied = MockHost::with_initial(PublicPromoteView {
            session: session.clone(),
            promote_key: promote_key.clone(),
            key: req.key.clone(),
            state: PublicPromoteState::Mode1Applying,
            winner_branch_id: 55,
            winner_snapshot_id: 66,
            mode1_commit_version: 0,
            winner_pinned_mode2: true,
            mode1_durable: false,
            diff_digest: Some(req.diff_digest),
            diff_bytes: req.diff_bytes,
            diff_applied: false,
        });
        assert_eq!(
            drive_with_state(&state, &host_unapplied, "8", &session, &req),
            Err(PortError::Conflict)
        );

        // 3. Mode1Applying + diff_applied == true on Unloaded, but mismatched unload key -> Conflict
        let mut wrong_key_req = req.clone();
        wrong_key_req.key.sequence = 99.try_into().unwrap();
        let host_wrong_key = MockHost::with_initial(PublicPromoteView {
            session: session.clone(),
            promote_key: format_promote_key(&session, &wrong_key_req.key),
            key: wrong_key_req.key.clone(),
            state: PublicPromoteState::Mode1Applying,
            winner_branch_id: 55,
            winner_snapshot_id: 66,
            mode1_commit_version: 0,
            winner_pinned_mode2: true,
            mode1_durable: false,
            diff_digest: Some(wrong_key_req.diff_digest),
            diff_bytes: wrong_key_req.diff_bytes,
            diff_applied: true,
        });
        assert_eq!(
            drive_with_state(&state, &host_wrong_key, "8", &session, &wrong_key_req),
            Err(PortError::Conflict)
        );

        // 4. Mode1Applying + diff_applied == true on Unloaded with matching unload key -> settles!
        let host_ready = MockHost::with_initial(PublicPromoteView {
            session: session.clone(),
            promote_key,
            key: req.key.clone(),
            state: PublicPromoteState::Mode1Applying,
            winner_branch_id: 55,
            winner_snapshot_id: 66,
            mode1_commit_version: 0,
            winner_pinned_mode2: true,
            mode1_durable: false,
            diff_digest: Some(req.diff_digest),
            diff_bytes: req.diff_bytes,
            diff_applied: true,
        });
        let settled = drive_with_state(&state, &host_ready, "8", &session, &req).unwrap();
        assert_eq!(settled.state, PublicPromoteState::Settled);
        assert_eq!(
            *host_ready.calls.lock().unwrap(),
            vec!["query", "commit_and_settle"]
        );
    }

    #[test]
    fn query_promote_enforces_tenant_and_key_checks() {
        let (running, session) = create_running_state(false);
        let state = Mutex::new(running);
        let host = MockHost::default();
        let req = promote_req(&session, 1, 0);
        let valid_pk = format_promote_key(&session, &req.key);

        let lookup = |owner_id: &TenantId, sess: &SessionId| {
            state
                .lock()
                .unwrap()
                .lifecycle_session(owner_id, sess)
                .cloned()
                .ok_or(PortError::NotFound)
        };

        // Wrong tenant -> NotFound
        assert_eq!(
            query_promote_with(&host, &test_config(), "999", &session, &valid_pk, lookup),
            Err(PortError::NotFound)
        );

        // Malformed or cross-session promote key -> NotFound
        assert_eq!(
            query_promote_with(
                &host,
                &test_config(),
                "8",
                &session,
                "other-session:1:2",
                lookup,
            ),
            Err(PortError::NotFound)
        );

        // Valid tenant & key -> succeeds and scopes owner to authenticated tenant
        let view =
            query_promote_with(&host, &test_config(), "8", &session, &valid_pk, lookup).unwrap();
        assert_eq!(view.key.owner.as_str(), "8");
        assert_eq!(view.promote_key, valid_pk);
    }

    #[test]
    fn poll_unload_completion_rejects_original_continued_terminating_and_timeout() {
        let (_, session) = create_running_state(false);
        let config = CenterConfig {
            reply_timeout: Duration::from_millis(20),
            poll_interval: Duration::from_millis(5),
            ..test_config()
        };
        let op_key = OperationKey {
            deployment: node().deployment_id,
            owner: "8".try_into().unwrap(),
            window: 1.try_into().unwrap(),
            sequence: 2.try_into().unwrap(),
        };

        let make_view =
            |phase: PublicSessionPhase, unload_outcome: Option<UnloadOutcome>| PublicSessionView {
                session: session.clone(),
                operation: op_key.clone(),
                current_version: 2,
                phase,
                unload_outcome,
                create_refusal: None,
            };

        // OriginalContinued -> Conflict
        let continued = UnloadOutcome::OriginalContinued {
            facts: CurrentReadyFacts {
                started_at_ms: 10,
                observed_at_ms: 20,
                end_at_ms: 1000,
                max_end_at_ms: 2000,
                startup_deadline_ms: 100,
            },
        };
        assert_eq!(
            poll_unload_completion(&session, &config, |_| Ok(make_view(
                PublicSessionPhase::Running,
                Some(continued.clone())
            ))),
            Err(PortError::Conflict)
        );

        // Terminating -> Conflict
        assert_eq!(
            poll_unload_completion(&session, &config, |_| Ok(make_view(
                PublicSessionPhase::Terminating,
                None
            ))),
            Err(PortError::Conflict)
        );

        // Timeout while stuck in Unloading -> Busy
        assert_eq!(
            poll_unload_completion(&session, &config, |_| Ok(make_view(
                PublicSessionPhase::Unloading,
                None
            ))),
            Err(PortError::Busy)
        );
    }
}
