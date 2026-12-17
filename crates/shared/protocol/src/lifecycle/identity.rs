use crate::internal::{InternalError, NodeIdentity, PositiveCounter};
use crate::{ContractError, DeploymentId, SandboxId, TenantId};
use serde::{Deserialize, Serialize};

/// Stable logical session, distinct from one execution or a physical slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(SandboxId);

impl SessionId {
    #[must_use]
    pub const fn from_protocol_id(id: SandboxId) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn as_protocol_id(&self) -> &SandboxId {
        &self.0
    }
}

impl TryFrom<&str> for SessionId {
    type Error = ContractError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        SandboxId::try_from(value).map(Self)
    }
}

pub(crate) fn checked_next_counter(
    current: PositiveCounter,
) -> Result<PositiveCounter, InternalError> {
    match current.get().checked_add(1) {
        Some(value) => PositiveCounter::try_from(value),
        None => Err(InternalError::InvalidCounter),
    }
}

macro_rules! counter_role {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(PositiveCounter);

        impl $name {
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0.get()
            }

            /// # Errors
            /// Exhaustion is refused; a role is never wrapped back to zero.
            pub fn checked_next(self) -> Result<Self, InternalError> {
                match checked_next_counter(self.0) {
                    Ok(value) => Ok(Self(value)),
                    Err(error) => Err(error),
                }
            }
        }

        impl TryFrom<u64> for $name {
            type Error = InternalError;

            fn try_from(value: u64) -> Result<Self, Self::Error> {
                match PositiveCounter::try_from(value) {
                    Ok(value) => Ok(Self(value)),
                    Err(error) => Err(error),
                }
            }
        }
    };
}

// Logical roles are distinct from the original local core IDs.
counter_role!(IncarnationId);
counter_role!(CaptureId);
counter_role!(RequestWindowId);
counter_role!(RequestSequence);
counter_role!(RetentionWindowId);

#[allow(dead_code)]
pub(crate) fn checked_next_incarnation(
    current: IncarnationId,
) -> Result<IncarnationId, InternalError> {
    current.checked_next()
}

pub(crate) const fn retention_binding_valid_for(binding: RetentionBinding, max_slots: u16) -> bool {
    binding.slot > 0 && binding.slot <= max_slots
}

/// Center-selected finite history position and its non-reused use generation.
/// This is neither a client's request window nor a native execution `HostSlot`.
/// It is fixed for every intent/result of one session by the original allocator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionBinding {
    pub slot: u16,
    pub window: RetentionWindowId,
}
impl RetentionBinding {
    /// Position shape only. Registration, current use, close prerequisites and
    /// the persisted retired-through frontier remain real journal obligations.
    #[must_use]
    pub const fn valid_for(self, max_slots: u16) -> bool {
        retention_binding_valid_for(self, max_slots)
    }
}

/// Full persisted request key; owner is supplied by authentication, not a body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationKey {
    pub deployment: DeploymentId,
    pub owner: TenantId,
    pub window: RequestWindowId,
    pub sequence: RequestSequence,
}

/// Absence is explicit; no numeric session version is repurposed as a sentinel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    content = "version",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ExpectedSession {
    Absent,
    Version(u64),
}

/// Internal request identity. A matching value is not an authorization receipt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationBinding {
    pub protocol_version: u16,
    pub node: NodeIdentity,
    pub session: SessionId,
    pub key: OperationKey,
    pub expected: ExpectedSession,
}
