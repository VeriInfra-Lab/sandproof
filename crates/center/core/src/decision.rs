use crate::{CenterState, DecisionError, NodeMode, NodeRole};
use sandproof_protocol::internal::lifecycle::{CreateBinding, Resources};
use sandproof_protocol::internal::{INTERNAL_PROTOCOL_VERSION, NodeIdentity};
use sandproof_protocol::lifecycle::{RetentionBinding, SessionId};
use sandproof_protocol::{SandboxId, TenantId};

fn ratio(used: Resources, limit: Resources) -> (u64, u64) {
    used.values()
        .into_iter()
        .zip(limit.values())
        .max_by(|(a, b), (c, d)| {
            (u128::from(*a) * u128::from(*d)).cmp(&(u128::from(*c) * u128::from(*b)))
        })
        .expect("four positive denominators")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_allocation_input(
    state_valid: bool,
    create_valid: bool,
    options_len: usize,
    max_options_bytes: u32,
    startup_deadline_ms: u64,
    now_ms: u64,
    sandboxes_len: usize,
    max_sandboxes: u16,
) -> Result<(), DecisionError> {
    if !state_valid
        || !create_valid
        || options_len > max_options_bytes as usize
        || startup_deadline_ms <= now_ms
    {
        return Err(DecisionError::Invalid);
    }
    if sandboxes_len >= usize::from(max_sandboxes) {
        return Err(DecisionError::Capacity);
    }
    Ok(())
}

pub(crate) fn reserve_allocation_numbers(
    sandbox_highwater: u64,
    operation_highwater: u64,
    live_nonterminal: u64,
) -> Result<(u64, u64), DecisionError> {
    let sandbox_number = sandbox_highwater
        .checked_add(1)
        .ok_or(DecisionError::Exhausted)?;
    let operation_number = operation_highwater
        .checked_add(1)
        .ok_or(DecisionError::Exhausted)?;
    let future = live_nonterminal
        .checked_add(1)
        .ok_or(DecisionError::Exhausted)?;
    if operation_number.checked_add(future).is_none() {
        return Err(DecisionError::Exhausted);
    }
    Ok((sandbox_number, operation_number))
}

pub(crate) fn check_allocation_quotas(
    platform_fits: bool,
    tenant_fits: bool,
) -> Result<(), DecisionError> {
    if !platform_fits || !tenant_fits {
        return Err(DecisionError::Capacity);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub(crate) fn check_node_candidate_ready(
    required_matches: bool,
    role_matches: bool,
    accepting: bool,
    healthy_until_ms: u64,
    now_ms: u64,
    protocol_matches: bool,
    has_template: bool,
) -> bool {
    required_matches
        && role_matches
        && accepting
        && healthy_until_ms > now_ms
        && protocol_matches
        && has_template
}

#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn check_node_candidate_eligible(
    registered_ready: bool,
    has_lane: bool,
    fits_free: bool,
    reserved_fits_limit: bool,
) -> bool {
    registered_ready && has_lane && fits_free && reserved_fits_limit
}

pub(crate) fn decide_select_node_empty_error(any_available: bool) -> DecisionError {
    if any_available {
        DecisionError::Capacity
    } else {
        DecisionError::Unavailable
    }
}

/// Candidate fields from the ORIGINAL quota/lane/counter decision.
/// No state is allocated until the complete business envelope commits.
pub(crate) struct SessionAllocation {
    pub(crate) node: NodeIdentity,
    pub(crate) session: SessionId,
    pub(crate) retention: RetentionBinding,
    pub(crate) sandbox_number: u64,
    pub(crate) operation_number: u64,
}
impl CenterState {
    fn select_node(
        &self,
        create: &CreateBinding,
        now_ms: u64,
        role: NodeRole,
        required: Option<&NodeIdentity>,
    ) -> Result<NodeIdentity, DecisionError> {
        let mut available = false;
        let mut candidates = self
            .nodes
            .iter()
            .filter_map(|node| {
                let used = self.reserved(None, Some(&node.identity))?;
                let required_matches = required.is_none_or(|identity| identity == &node.identity);
                let role_matches = node.role == role;
                let accepting = node.mode == NodeMode::Accepting;
                let protocol_matches = node.protocol_version == INTERNAL_PROTOCOL_VERSION;
                let has_template = required_matches
                    && role_matches
                    && accepting
                    && node.healthy_until_ms > now_ms
                    && protocol_matches
                    && node.templates.iter().any(|template| {
                        template.revision == create.template_revision
                            && template.digest == create.template_digest
                    });
                let registered_ready = check_node_candidate_ready(
                    required_matches,
                    role_matches,
                    accepting,
                    node.healthy_until_ms,
                    now_ms,
                    protocol_matches,
                    has_template,
                );
                available |= registered_ready;
                let has_lane = registered_ready && self.available_lane(&node.identity).is_some();
                let fits_free = has_lane && create.resources.fits(node.free);
                let reserved_fits_limit = fits_free
                    && used
                        .checked_add(create.resources)
                        .is_some_and(|next| next.fits(node.limit));
                check_node_candidate_eligible(
                    registered_ready,
                    has_lane,
                    fits_free,
                    reserved_fits_limit,
                )
                .then_some((node, ratio(used, node.limit)))
            })
            .collect::<Vec<_>>();
        candidates.sort_by(|(a, (an, ad)), (b, (bn, bd))| {
            (u128::from(*an) * u128::from(*bd))
                .cmp(&(u128::from(*bn) * u128::from(*ad)))
                .then_with(|| a.identity.node_id.as_str().cmp(b.identity.node_id.as_str()))
        });
        Ok(candidates
            .first()
            .ok_or_else(|| decide_select_node_empty_error(available))?
            .0
            .identity
            .clone())
    }
    pub(crate) fn allocate_session(
        &self,
        tenant: &TenantId,
        create: &CreateBinding,
        now_ms: u64,
        role: NodeRole,
        required: Option<&NodeIdentity>,
    ) -> Result<SessionAllocation, DecisionError> {
        check_allocation_input(
            self.is_valid(),
            create.is_valid(),
            create.options.len(),
            self.bounds.max_options_bytes,
            create.startup_deadline_ms,
            now_ms,
            self.sandboxes.len(),
            self.bounds.max_sandboxes,
        )?;
        let budget = self
            .tenants
            .iter()
            .find(|budget| budget.tenant == *tenant)
            .ok_or(DecisionError::NotFound)?;
        let shape = create.resources;
        let platform_fits = self
            .reserved(None, None)
            .and_then(|used| used.checked_add(shape))
            .is_some_and(|used| used.fits(self.bounds.platform));
        let tenant_fits = platform_fits
            && self
                .reserved(Some(tenant), None)
                .and_then(|used| used.checked_add(shape))
                .is_some_and(|used| used.fits(budget.limit));
        check_allocation_quotas(platform_fits, tenant_fits)?;
        let node = self.select_node(create, now_ms, role, required)?;
        let lane = self.available_lane(&node).ok_or(DecisionError::Capacity)?;
        let retention = RetentionBinding {
            slot: lane.retention_slot(),
            window: lane
                .current()
                .ok_or(DecisionError::Capacity)?
                .get()
                .try_into()
                .map_err(|_| DecisionError::Exhausted)?,
        };
        // Each live nonterminal session retains one future destroy identity.
        let future = self
            .sandboxes
            .iter()
            .filter(|record| !record.released() && !record.terminating())
            .count() as u64;
        let (sandbox_number, operation_number) =
            reserve_allocation_numbers(self.sandbox_highwater, self.operation_highwater, future)?;
        let protocol_id = SandboxId::try_from(format!("sandbox-{sandbox_number}"))
            .map_err(|_| DecisionError::Exhausted)?;
        Ok(SessionAllocation {
            node,
            session: SessionId::from_protocol_id(protocol_id),
            retention,
            sandbox_number,
            operation_number,
        })
    }
    pub(crate) fn index(
        &self,
        tenant: &TenantId,
        sandbox: &SandboxId,
    ) -> Result<usize, DecisionError> {
        self.sandboxes
            .iter()
            .position(|record| {
                record.operations.first().is_some_and(|operation| {
                    operation.intent().request.binding.key.owner == *tenant
                        && operation.intent().request.binding.session.as_protocol_id() == sandbox
                })
            })
            .ok_or(DecisionError::NotFound)
    }
}
