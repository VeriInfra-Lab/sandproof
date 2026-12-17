//! Process-local route pins. A cancellation request is not an exit certificate.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Pure local-route-drop predicate: true iff the coordinator holds the sole remaining pin.
#[must_use]
pub(crate) fn lease_routes_dropped(strong_count: usize) -> bool {
    strong_count == 1
}

/// Pure drained predicate: requires sole remaining pin AND a known (non-unknown) exit.
#[must_use]
pub(crate) fn lease_drained(strong_count: usize, unknown: bool) -> bool {
    lease_routes_dropped(strong_count) && !unknown
}

/// Pure branch/restored data-pin drained predicate: watch revoked, zero live receivers,
/// sole remaining lease pin, and known exit.
#[must_use]
pub(crate) fn pin_drained(
    revoked: bool,
    receiver_count: usize,
    strong_count: usize,
    unknown: bool,
) -> bool {
    revoked && receiver_count == 0 && lease_drained(strong_count, unknown)
}

#[derive(Clone, Debug, Default)]
pub struct DataLease {
    unknown: Arc<AtomicBool>,
    parent: Option<Arc<AtomicBool>>,
}

impl DataLease {
    pub(crate) fn with_parent(&self, parent: &Self) -> Self {
        Self {
            unknown: Arc::clone(&self.unknown),
            parent: Some(Arc::clone(&parent.unknown)),
        }
    }

    pub(crate) fn strong_count(&self) -> usize {
        Arc::strong_count(&self.unknown)
    }

    pub(crate) fn is_unknown(&self) -> bool {
        self.unknown.load(Ordering::Acquire)
    }

    /// True only for the coordinator's sole remaining pin and a known exit.
    /// Call under the management lock after durable authority revocation.
    #[must_use]
    pub fn drained(&self) -> bool {
        lease_drained(self.strong_count(), self.is_unknown())
    }

    /// No response or relay lease remains. Unknown exit still requires a
    /// separate trusted durable host-gate observation before release.
    #[must_use]
    pub fn routes_dropped(&self) -> bool {
        lease_routes_dropped(self.strong_count())
    }

    /// A relay task lost its exit observation. Only restart plus exact host
    /// reconciliation can recover this conservative process-local blocker.
    pub fn mark_unknown(&self) {
        self.unknown.store(true, Ordering::Release);
        if let Some(parent) = &self.parent {
            parent.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pins_must_drop_and_unknown_exit_never_becomes_drained() {
        let pin = DataLease::default();
        let response = pin.clone();
        let relay = pin.clone();
        assert!(!pin.drained());
        drop(response);
        assert!(!pin.drained());
        drop(relay);
        assert!(pin.drained());
        let relay = pin.clone();
        relay.mark_unknown();
        drop(relay);
        assert!(!pin.drained());
    }

    #[test]
    fn branch_request_and_unknown_exit_are_also_pinned_in_the_parent_drain() {
        let parent = DataLease::default();
        let branch = DataLease::default();
        let sibling = DataLease::default();
        let request = branch.with_parent(&parent);
        let relay = request.clone();
        assert!(!branch.drained());
        assert!(!parent.drained());
        assert!(sibling.drained());
        drop(request);
        relay.mark_unknown();
        drop(relay);
        assert!(branch.routes_dropped() && parent.routes_dropped());
        assert!(!branch.drained());
        assert!(!parent.drained());
        assert!(sibling.drained());
    }
}
