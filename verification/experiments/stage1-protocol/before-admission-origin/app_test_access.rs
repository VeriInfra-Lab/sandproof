//! Included only in the private test archive so the fixture can use the real owner.
use super::{ApplicationError, ControllerApplication, ControllerHost};
use crate::ControllerJournal;
use sandproof_protocol::lifecycle::{AcceptedLifecycleIntent, AuthenticatedCenterContext};

impl<H: ControllerHost> ControllerApplication<H> {
    pub(crate) fn before_admission_test_journal(&mut self) -> &mut ControllerJournal {
        &mut self.inner.get_mut().unwrap().journal
    }

    pub(crate) fn before_admission_test_advance(
        &self,
        intent: &AcceptedLifecycleIntent,
        context: &AuthenticatedCenterContext,
    ) -> Result<Option<bool>, ApplicationError> {
        self.advance_closed_unload(intent, context)
    }
}
