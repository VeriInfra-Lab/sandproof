//! Pure decision + durable commit assembly. No host RPC under this borrow.
use crate::{ControlState, Observed, RedisLedger, StoreError};
use sandproof_center_core::{CenterState, DecisionError, NodeRegistration};

mod lifecycle;
mod window;

impl ControlState for CenterState {
    const FORMAT_VERSION: u32 = sandproof_protocol::internal::CENTER_STORE_FORMAT_VERSION;
    fn check_supported_profiles(&self) -> Result<(), StoreError> {
        if self.lifecycle_profile_version() != sandproof_center_core::LIFECYCLE_PROFILE_VERSION {
            return Err(StoreError::UnsupportedProfile);
        }
        Ok(())
    }
    fn is_valid(&self) -> bool {
        self.is_valid()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityError {
    Store(StoreError),
    Decision(DecisionError),
    RecoveryRequired,
}
impl From<StoreError> for AuthorityError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}
impl From<DecisionError> for AuthorityError {
    fn from(e: DecisionError) -> Self {
        Self::Decision(e)
    }
}

/// A single authoritative envelope. The default keeps the existing pure
/// center interface; business envelopes replace only its center projection.
pub trait AuthorityState: ControlState + Clone {
    fn center(&self) -> &CenterState;
    #[must_use]
    fn with_center(&self, center: CenterState) -> Self;
    fn required_block_bytes(&self) -> usize;
}
impl AuthorityState for CenterState {
    fn center(&self) -> &CenterState {
        self
    }
    fn with_center(&self, center: CenterState) -> Self {
        center
    }
    fn required_block_bytes(&self) -> usize {
        self.required_authority_bytes()
    }
}
pub(crate) fn permits_attach(
    required_block_bytes: usize,
    max_block_bytes: usize,
    deployment_matches: bool,
) -> Result<(), StoreError> {
    if required_block_bytes > max_block_bytes || !deployment_matches {
        return Err(StoreError::Configuration);
    }
    Ok(())
}

pub(crate) fn permits_commit(
    required_block_bytes: usize,
    max_block_bytes: usize,
    has_observed: bool,
) -> Result<(), AuthorityError> {
    if required_block_bytes > max_block_bytes {
        return Err(DecisionError::Capacity.into());
    }
    if !has_observed {
        return Err(AuthorityError::RecoveryRequired);
    }
    Ok(())
}

pub(crate) fn recover_lifts_fence(reconnected: bool, read_ok: bool, reaffirmed: bool) -> bool {
    reconnected && read_ok && reaffirmed
}

pub struct CenterAuthority<S = CenterState> {
    ledger: RedisLedger<S>,
    observed: Option<Observed<S>>,
}
impl<S: AuthorityState> CenterAuthority<S> {
    /// Attaches an EXISTING block, never initializes from missing storage.
    /// # Errors
    /// Refuses insufficient full-future capacity or deployment mismatch.
    pub fn attach(mut ledger: RedisLedger<S>) -> Result<Self, AuthorityError> {
        let observed = ledger.read()?;
        Self::attach_observed(ledger, &observed)
    }
    /// Attaches an already-read and verified `Observed<S>` snapshot, pinning the
    /// reaffirmation CAS directly to that exact revision without a second read.
    /// # Errors
    /// Refuses insufficient full-future capacity or deployment mismatch.
    pub fn attach_observed(
        mut ledger: RedisLedger<S>,
        observed: &Observed<S>,
    ) -> Result<Self, AuthorityError> {
        permits_attach(
            observed.state().required_block_bytes(),
            ledger.max_block_bytes(),
            observed.state().center().deployment() == ledger.deployment(),
        )?;
        let observed = ledger.reaffirm(observed)?.into_observed();
        Ok(Self {
            ledger,
            observed: Some(observed),
        })
    }
    /// # Errors
    /// Unknown commit invalidates even cached reads until reconciliation.
    pub fn state(&self) -> Result<&CenterState, AuthorityError> {
        self.observed
            .as_ref()
            .map(|value| value.state().center())
            .ok_or(AuthorityError::RecoveryRequired)
    }
    /// Current confirmed revision of the observed authority block.
    /// # Errors
    /// Unknown commit invalidates even cached reads until reconciliation.
    pub fn revision(&self) -> Result<u64, AuthorityError> {
        self.observed
            .as_ref()
            .map(|value| value.revision().get())
            .ok_or(AuthorityError::RecoveryRequired)
    }
    /// A public read/authorization view must be confirmed during this call,
    /// not taken from a pre-request cache. Reaffirm never lifts an unknown
    /// write fence; that requires explicit recovery of the original block.
    /// # Errors
    /// Storage failures invalidate even the previously observed view.
    pub fn snapshot(&mut self) -> Result<CenterState, AuthorityError> {
        Ok(self.snapshot_envelope()?.center().clone())
    }
    /// Fresh durable view of both lifecycle and business metadata, never a
    /// business-only cache or a second Redis key.
    /// # Errors
    /// Any shared storage fault fences every projection of this authority.
    pub fn snapshot_envelope(&mut self) -> Result<S, AuthorityError> {
        let observed = self
            .observed
            .as_ref()
            .ok_or(AuthorityError::RecoveryRequired)?;
        match self.ledger.reaffirm(observed) {
            Ok(committed) => {
                let state = committed.state().clone();
                self.observed = Some(committed.into_observed());
                Ok(state)
            }
            Err(error) => {
                self.observed = None;
                Err(error.into())
            }
        }
    }
    fn commit(&mut self, next: &S) -> Result<(), AuthorityError> {
        permits_commit(
            next.required_block_bytes(),
            self.ledger.max_block_bytes(),
            self.observed.is_some(),
        )?;
        let previous = self
            .observed
            .as_ref()
            .ok_or(AuthorityError::RecoveryRequired)?;
        match self.ledger.commit(previous, next) {
            Ok(committed) => {
                self.observed = Some(committed.into_observed());
                Ok(())
            }
            Err(error) => {
                self.observed = None;
                Err(error.into())
            }
        }
    }
    /// Apply one pure whole-envelope decision with the original CAS/unknown
    /// boundary. Callers must not perform external I/O in the decision.
    /// # Errors
    /// A rejected decision writes nothing; any commit error fences all views.
    pub fn decide<R>(
        &mut self,
        decision: impl FnOnce(&S) -> Result<(S, R), AuthorityError>,
    ) -> Result<R, AuthorityError> {
        let current = self
            .observed
            .as_ref()
            .ok_or(AuthorityError::RecoveryRequired)?
            .state();
        let (next, result) = decision(current)?;
        self.commit(&next)?;
        Ok(result)
    }
    fn commit_center(&mut self, center: CenterState) -> Result<(), AuthorityError> {
        let current = self
            .observed
            .as_ref()
            .ok_or(AuthorityError::RecoveryRequired)?
            .state();
        self.commit(&current.with_center(center))
    }
    /// # Errors
    /// Trusted observation cannot change fixed identity or capacity.
    pub fn observe_node(&mut self, observation: NodeRegistration) -> Result<(), AuthorityError> {
        let next = self.state()?.observe_node(observation)?;
        self.commit_center(next)
    }
    /// # Errors
    /// Read/reconnect alone cannot lift an unknown-write fence: reaffirm durably.
    pub fn recover(&mut self) -> Result<(), AuthorityError> {
        self.observed = None;
        let reconnect_result = self.ledger.reconnect();
        let reconnected = reconnect_result.is_ok();
        let read_result = match reconnect_result {
            Ok(()) => self.ledger.read(),
            Err(error) => Err(error),
        };
        let read_ok = read_result.is_ok();
        let reaffirm_result = match read_result {
            Ok(observed) => match permits_attach(
                observed.state().required_block_bytes(),
                self.ledger.max_block_bytes(),
                observed.state().center().deployment() == self.ledger.deployment(),
            ) {
                Ok(()) => self.ledger.reaffirm(&observed),
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        let reaffirmed = reaffirm_result.is_ok();
        match (
            recover_lifts_fence(reconnected, read_ok, reaffirmed),
            reaffirm_result,
        ) {
            (true, Ok(committed)) => {
                self.observed = Some(committed.into_observed());
                Ok(())
            }
            (_, Err(error)) => Err(error.into()),
            (false, Ok(_)) => Err(AuthorityError::RecoveryRequired),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recover_lifts_fence_requires_all_three_steps() {
        for reconnected in [false, true] {
            for read_ok in [false, true] {
                for reaffirmed in [false, true] {
                    assert_eq!(
                        recover_lifts_fence(reconnected, read_ok, reaffirmed),
                        reconnected && read_ok && reaffirmed
                    );
                }
            }
        }
    }
}
