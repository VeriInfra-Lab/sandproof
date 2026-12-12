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
        if !check_center_bounds(
            b,
            b.platform.positive(),
            self.nodes.len(),
            self.tenants.len(),
            self.sandboxes.len(),
            self.required_authority_bytes(),
            self.operation_highwater,
            future,
        ) || !self.valid_lanes()
            || !self.valid_nodes()
            || !self.valid_tenants()
            || self
                .reserved(None, None)
                .is_none_or(|r| !r.fits(b.platform))
        {
            return false;
        }
        self.valid_lifecycle()
    }
    fn valid_nodes(&self) -> bool {
        let mut nodes = BTreeSet::new();
        let mut index = 0;
        let mut valid = true;
        while valid && index < self.nodes.len() {
            let node = &self.nodes[index];
            valid = !(node.identity.deployment_id != self.deployment
                || !nodes.insert(node.identity.node_id.as_str().to_owned())
                || !node.limit.positive()
                || node.retention_slots == 0
                || node.retention_slots > self.bounds.max_sandboxes
                || node.templates.len() > usize::from(self.bounds.max_templates_per_node)
                || node
                    .templates
                    .iter()
                    .map(|t| t.revision.as_str().to_owned())
                    .collect::<BTreeSet<_>>()
                    .len()
                    != node.templates.len()
                || (node.protocol_version != INTERNAL_PROTOCOL_VERSION
                    && node.mode == NodeMode::Accepting)
                || self
                    .reserved(None, Some(&node.identity))
                    .is_none_or(|r| !r.fits(node.limit)));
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
            valid = !(!budget.limit.positive()
                || !tenants.insert(budget.tenant.as_str().to_owned())
                || self
                    .reserved(Some(&budget.tenant), None)
                    .is_none_or(|r| !r.fits(budget.limit)));
            index += 1;
        }
        valid
    }
}
