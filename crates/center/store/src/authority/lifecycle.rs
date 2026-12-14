//! Same original Redis CAS for canonical intent, original reservation and outbox.
//! Each observation/expiry call confirms once before its pure decision while
//! holding the same exclusive authority borrow. A no-op reuses that confirmation;
//! a real update must still commit before success. No host I/O occurs here.
use super::{AuthorityError, AuthorityState, CenterAuthority};
use sandproof_center_core::{LifecycleSubmission, Sandbox};
use sandproof_protocol::TenantId;
use sandproof_protocol::lifecycle::{AcceptedLifecycleIntent, SessionId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LifecyclePersistAction {
    CommitNew,
    ReaffirmOnly,
}

pub(crate) fn decide_lifecycle_persistence(changed: bool) -> LifecyclePersistAction {
    if changed {
        LifecyclePersistAction::CommitNew
    } else {
        LifecyclePersistAction::ReaffirmOnly
    }
}

impl<S: AuthorityState> CenterAuthority<S> {
    /// Persist the exact current restore result with the original complete
    /// business envelope and CAS. This does not authorize any host action.
    /// # Errors
    /// Unknown commit fences the same authority until explicit recovery.
    pub fn accept_lifecycle_resume_observation(
        &mut self,
        observation: &sandproof_protocol::lifecycle::ResumeObservation,
    ) -> Result<(), AuthorityError> {
        self.snapshot()?;
        let next = self
            .state()?
            .accept_lifecycle_resume_observation(observation)?;
        if &next != self.state()? {
            self.commit_center(next)?;
        }
        Ok(())
    }

    /// Persist only the original Host's exact renewal acknowledgement. The
    /// complete same envelope still validates business references before CAS.
    /// # Errors
    /// Unknown commits fence reads; no cached-only confirmation may prune.
    pub fn confirm_lifecycle_renewal(
        &mut self,
        acknowledgement: &sandproof_protocol::lifecycle::ConfirmedRenewal,
    ) -> Result<(), AuthorityError> {
        self.snapshot()?;
        let next = self.state()?.confirm_lifecycle_renewal(acknowledgement)?;
        if &next != self.state()? {
            self.commit_center(next)?;
        }
        Ok(())
    }

    /// Persist the original refusal and allocated Destroy in the same CAS.
    /// # Errors
    /// Unknown commit fences all reads; no quota or cleanup fact is fabricated.
    pub fn accept_lifecycle_create_refusal(
        &mut self,
        observation: &sandproof_protocol::lifecycle::CreateObservation,
    ) -> Result<AcceptedLifecycleIntent, AuthorityError> {
        self.snapshot()?;
        let (next, destroy) = self.state()?.accept_lifecycle_create_refusal(observation)?;
        if &next != self.state()? {
            self.commit_center(next)?;
        }
        Ok(destroy)
    }

    /// # Errors
    /// Same original authority and business pins; no host I/O or public owner bypass.
    pub fn terminate_expired(&mut self, now_ms: u64) -> Result<(), AuthorityError> {
        self.snapshot()?;
        let next = self.state()?.terminate_expired(now_ms)?;
        if &next != self.state()? {
            self.commit_center(next)?;
        }
        Ok(())
    }
    /// # Errors
    /// A rejected decision writes nothing. Unknown CAS fences every projection;
    /// recovery reads/reaffirms this same block and replays the original key.
    pub fn accept_lifecycle(
        &mut self,
        owner: &TenantId,
        submission: &LifecycleSubmission,
        now_ms: u64,
    ) -> Result<AcceptedLifecycleIntent, AuthorityError> {
        let (next, intent) = self.state()?.accept_lifecycle(owner, submission, now_ms)?;
        match decide_lifecycle_persistence(&next != self.state()?) {
            LifecyclePersistAction::ReaffirmOnly => {
                // A replay is not permission to return a stale cached acceptance.
                self.snapshot()?;
            }
            LifecyclePersistAction::CommitNew => {
                self.commit_center(next)?;
            }
        }
        Ok(intent)
    }

    /// Detached v3 work is rebuilt from the same durably reaffirmed authority.
    /// # Errors
    /// No in-memory or unknown-commit candidate may escape as dispatch work.
    pub fn lifecycle_dispatch_batch(
        &mut self,
    ) -> Result<Vec<AcceptedLifecycleIntent>, AuthorityError> {
        Ok(self.snapshot()?.pending_lifecycle())
    }

    /// # Errors
    /// Requires current durable authority and the original owner/session pair.
    pub fn query_lifecycle(
        &mut self,
        owner: &TenantId,
        session: &SessionId,
    ) -> Result<Option<Sandbox>, AuthorityError> {
        Ok(self.snapshot()?.lifecycle_session(owner, session).cloned())
    }

    /// Store one checked current observation in the original single session row.
    /// Sender/call/freshness conditions belong to the original caller; no host
    /// observation number is accepted or synthesized by this interface.
    /// # Errors
    /// A stale intent/domain, conflicting facts or unknown CAS retains work.
    pub fn accept_lifecycle_create_observation(
        &mut self,
        observation: &sandproof_protocol::lifecycle::CreateObservation,
    ) -> Result<(), AuthorityError> {
        self.snapshot()?;
        let next = self
            .state()?
            .accept_lifecycle_create_observation(observation)?;
        if &next != self.state()? {
            self.commit_center(next)?;
        }
        Ok(())
    }

    /// Persist only a completed current Unload, preserving unknown-CAS fencing.
    /// # Errors
    /// A changed original or an uncertain commit cannot publish success.
    pub fn accept_lifecycle_unload_observation(
        &mut self,
        observation: &sandproof_protocol::lifecycle::UnloadObservation,
        now_ms: u64,
    ) -> Result<(), AuthorityError> {
        self.snapshot()?;
        let next = self
            .state()?
            .accept_lifecycle_unload_observation(observation, now_ms)?;
        if &next != self.state()? {
            self.commit_center(next)?;
        }
        Ok(())
    }

    /// Save the real current terminal result before sending any confirmation.
    /// # Errors
    /// Unknown CAS fences the same block; recovery reuses its original deadline.
    pub fn accept_lifecycle_terminal_observation(
        &mut self,
        result: &sandproof_protocol::lifecycle::TerminalLifecycleObservation,
        now_ms: u64,
    ) -> Result<(), AuthorityError> {
        self.snapshot()?;
        let next = self
            .state()?
            .accept_lifecycle_terminal_observation(result, now_ms)?;
        if &next != self.state()? {
            self.commit_center(next)?;
        }
        Ok(())
    }
}
