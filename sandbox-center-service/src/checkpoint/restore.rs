use super::{Allocation, CheckpointReceipt, HostDisposition, RecoverySelection};
use crate::business::SharedBusinessAuthority;
use sandproof_api::PortError;
use sandproof_protocol::{checkpoint::Action, internal::NodeIdentity};

impl SharedBusinessAuthority {
    /// Resolve a restore using committed preparation or precommit failure
    /// evidence from the original authenticated host. A durable choice is
    /// replayed without attempting another write. Neither an unknown write nor
    /// an undecided read grants any permission to reopen a route.
    ///
    /// `CleaningUp` must follow durable host quarantine and cancellation of any
    /// further preparation dispatch for this operation. It does not certify
    /// cleanup or continued execution. Those receipts are sent separately.
    ///
    /// # Errors
    /// Rejects unrelated hosts, plans and dispositions. Storage and revalidation
    /// errors convey no choice unless the original authority confirms it.
    pub fn reconcile_restore_selection(
        &self,
        authenticated_host: &NodeIdentity,
        receipt: &CheckpointReceipt,
        now_ms: u64,
    ) -> Result<RecoverySelection, PortError> {
        if authenticated_host != &receipt.plan.host {
            return Err(PortError::Conflict);
        }
        if !matches!(&receipt.plan.request.action, Action::Restore { .. })
            || !matches!(&receipt.plan.allocation, Allocation::Restore { .. })
            || !matches!(
                receipt.disposition,
                HostDisposition::Prepared { .. } | HostDisposition::CleaningUp { .. }
            )
        {
            return Err(PortError::Invalid);
        }

        let current = self.checkpoint_restore_selection(&receipt.plan)?;
        if current != RecoverySelection::Undecided {
            return Ok(current);
        }
        let submitted = self.observe_checkpoint_operation(authenticated_host, receipt, now_ms);
        let confirmed = self.checkpoint_restore_selection(&receipt.plan)?;
        if confirmed == RecoverySelection::Undecided {
            submitted?;
        }
        Ok(confirmed)
    }
}
