use crate::{Bounds, CenterState, NodeMode};
use sandproof_protocol::internal::INTERNAL_PROTOCOL_VERSION;
use std::collections::BTreeSet;

/// Exact syntax/frontier check without authority to allocate or restore.
#[must_use]
pub fn number(value: &str, prefix: &str, highwater: u64) -> Option<u64> {
    sandproof_protocol::parse_allocated_number(value, prefix, highwater)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_center_bounds(
    b: &Bounds,
    platform_positive: bool,
    nodes_len: usize,
    tenants_len: usize,
    sandboxes_len: usize,
    required_bytes: usize,
    operation_highwater: u64,
    future_live: u64,
) -> bool {
    if b.max_nodes < 1
        || b.max_nodes > 256
        || b.max_templates_per_node < 1
        || b.max_templates_per_node > 1024
        || b.max_sandboxes < 1
        || b.max_sandboxes > 4096
        || b.operations_per_sandbox < 3
        || b.operations_per_sandbox > 128
        || b.max_options_bytes < 1
        || b.max_options_bytes > 65536
        || b.result_retention_ms == 0
        || !platform_positive
        || nodes_len == 0
        || nodes_len > usize::from(b.max_nodes)
        || tenants_len == 0
        || tenants_len > usize::from(b.max_sandboxes)
        || sandboxes_len > usize::from(b.max_sandboxes)
        || required_bytes > 16 * 1024 * 1024
    {
        return false;
    }
    operation_highwater.checked_add(future_live).is_some()
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub(crate) fn check_node_entry_valid(
    deployment_matches: bool,
    node_id_unique: bool,
    limit_positive: bool,
    retention_slots: u16,
    max_sandboxes: u16,
    templates_len: usize,
    max_templates_per_node: u16,
    templates_unique: bool,
    protocol_matches: bool,
    accepting: bool,
    reserved_fits_limit: bool,
) -> bool {
    deployment_matches
        && node_id_unique
        && limit_positive
        && retention_slots != 0
        && retention_slots <= max_sandboxes
        && templates_len <= usize::from(max_templates_per_node)
        && templates_unique
        && (protocol_matches || !accepting)
        && reserved_fits_limit
}

pub(crate) fn check_tenant_entry_valid(
    limit_positive: bool,
    tenant_unique: bool,
    reserved_fits_limit: bool,
) -> bool {
    limit_positive && tenant_unique && reserved_fits_limit
}

#[allow(clippy::fn_params_excessive_bools)]
pub(crate) fn check_state_validity_gates(
    bounds_ok: bool,
    lanes_ok: bool,
    nodes_ok: bool,
    tenants_ok: bool,
    platform_fits: bool,
    lifecycle_ok: bool,
) -> bool {
    bounds_ok && lanes_ok && nodes_ok && tenants_ok && platform_fits && lifecycle_ok
}

impl CenterState {
    /// Full recovery validation. History/identity/lifetime checks are performed
    /// by `valid_lifecycle` on the SINGLE canonical table, not removed.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let b = &self.bounds;
        let future = self
            .sandboxes
            .iter()
            .filter(|s| !s.released() && !s.terminating())
            .count() as u64;
        let bounds_ok = check_center_bounds(
            b,
            b.platform.positive(),
            self.nodes.len(),
            self.tenants.len(),
            self.sandboxes.len(),
            self.required_authority_bytes(),
            self.operation_highwater,
            future,
        );
        let lanes_ok = bounds_ok && self.valid_lanes();
        let nodes_ok = lanes_ok && self.valid_nodes();
        let tenants_ok = nodes_ok && self.valid_tenants();
        let platform_fits = tenants_ok
            && self
                .reserved(None, None)
                .is_some_and(|r| r.fits(b.platform));
        let lifecycle_ok = platform_fits && self.valid_lifecycle();
        check_state_validity_gates(
            bounds_ok,
            lanes_ok,
            nodes_ok,
            tenants_ok,
            platform_fits,
            lifecycle_ok,
        )
    }
    fn valid_nodes(&self) -> bool {
        let mut nodes = BTreeSet::new();
        let mut index = 0;
        let mut valid = true;
        while valid && index < self.nodes.len() {
            let node = &self.nodes[index];
            let deployment_matches = node.identity.deployment_id == self.deployment;
            let node_id_unique =
                deployment_matches && nodes.insert(node.identity.node_id.as_str().to_owned());
            let limit_positive = node.limit.positive();
            let templates_unique = node_id_unique
                && limit_positive
                && node.retention_slots != 0
                && node.retention_slots <= self.bounds.max_sandboxes
                && node.templates.len() <= usize::from(self.bounds.max_templates_per_node)
                && node
                    .templates
                    .iter()
                    .map(|t| t.revision.as_str().to_owned())
                    .collect::<BTreeSet<_>>()
                    .len()
                    == node.templates.len();
            let protocol_matches = node.protocol_version == INTERNAL_PROTOCOL_VERSION;
            let accepting = node.mode == NodeMode::Accepting;
            let reserved_fits_limit = templates_unique
                && (protocol_matches || !accepting)
                && self
                    .reserved(None, Some(&node.identity))
                    .is_some_and(|r| r.fits(node.limit));
            valid = check_node_entry_valid(
                deployment_matches,
                node_id_unique,
                limit_positive,
                node.retention_slots,
                self.bounds.max_sandboxes,
                node.templates.len(),
                self.bounds.max_templates_per_node,
                templates_unique,
                protocol_matches,
                accepting,
                reserved_fits_limit,
            ) && node
                .free_execution_slots
                .is_none_or(|slots| node.free.instances <= slots && slots <= node.limit.instances);
            index += 1;
        }
        valid
    }
    fn valid_tenants(&self) -> bool {
        let mut tenants = BTreeSet::new();
        let mut index = 0;
        let mut valid = true;
        while valid && index < self.tenants.len() {
            let budget = &self.tenants[index];
            let limit_positive = budget.limit.positive();
            let tenant_unique = limit_positive && tenants.insert(budget.tenant.as_str().to_owned());
            let reserved_fits_limit = tenant_unique
                && self
                    .reserved(Some(&budget.tenant), None)
                    .is_some_and(|r| r.fits(budget.limit));
            valid = check_tenant_entry_valid(limit_positive, tenant_unique, reserved_fits_limit);
            index += 1;
        }
        valid
    }
}
