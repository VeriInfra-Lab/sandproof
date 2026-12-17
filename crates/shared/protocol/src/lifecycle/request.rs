use super::{CaptureId, ContentDigest, ExpectedSession, IncarnationId, OperationBinding};
use crate::internal::NodeIdentity;
use crate::internal::lifecycle::CreateBinding;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationError {
    UnsupportedVersion,
    ForeignNode,
    ForeignDeployment,
    InvalidExpectation,
    InvalidCreate,
    InvalidIncarnation,
}

/// High-level requests; none contains a host path, PID or deletion list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LifecycleOperation {
    Create {
        create: CreateBinding,
        target_incarnation: IncarnationId,
    },
    Unload {
        source_incarnation: IncarnationId,
        capture: CaptureId,
    },
    Resume {
        source_incarnation: IncarnationId,
        capture: CaptureId,
        target_incarnation: IncarnationId,
        manifest_digest: ContentDigest,
    },
    /// A normalized absolute lifetime update for the original execution.
    /// The center persists the full SDK input before computing this value.
    /// The host rechecks current incarnation, expiry and original total limit;
    /// neither replay nor a changed intent version starts a new execution.
    Renew {
        incarnation: IncarnationId,
        end_at_ms: i64,
        extend_only: bool,
    },
    /// The original ledger chooses exact physical cleanup objects.
    Destroy {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleRequest {
    pub binding: OperationBinding,
    pub operation: LifecycleOperation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LifecycleOperationKind {
    Create,
    Unload,
    Resume,
    Renew,
    Destroy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RequestValidationFields {
    pub protocol_version: u16,
    pub node_matches: bool,
    pub key_deployment_matches_node: bool,
    pub op_kind: LifecycleOperationKind,
    pub expected: ExpectedSession,
    pub create_valid: bool,
    pub source_incarnation: u64,
    pub target_incarnation: u64,
}

pub(crate) fn validate_lifecycle_request_fields(
    fields: RequestValidationFields,
) -> Result<(), ValidationError> {
    if fields.protocol_version != super::PROTOCOL_VERSION {
        return Err(ValidationError::UnsupportedVersion);
    }
    if !fields.node_matches {
        return Err(ValidationError::ForeignNode);
    }
    if !fields.key_deployment_matches_node {
        return Err(ValidationError::ForeignDeployment);
    }
    match (fields.op_kind, fields.expected) {
        (LifecycleOperationKind::Create, ExpectedSession::Absent) => {}
        (
            LifecycleOperationKind::Unload
            | LifecycleOperationKind::Resume
            | LifecycleOperationKind::Renew
            | LifecycleOperationKind::Destroy,
            ExpectedSession::Version(version),
        ) if version >= 1 => {}
        _ => return Err(ValidationError::InvalidExpectation),
    }
    match fields.op_kind {
        LifecycleOperationKind::Create if !fields.create_valid => {
            Err(ValidationError::InvalidCreate)
        }
        LifecycleOperationKind::Resume
            if fields.target_incarnation <= fields.source_incarnation =>
        {
            Err(ValidationError::InvalidIncarnation)
        }
        _ => Ok(()),
    }
}

impl LifecycleRequest {
    /// Full normalized-input comparison after lookup of an authenticated key.
    /// Equal digests, operation kinds or session IDs alone cannot satisfy it.
    #[must_use]
    pub fn replay_matches(&self, original: &Self) -> bool {
        self == original
    }

    pub(crate) fn validation_inputs(&self) -> (LifecycleOperationKind, bool, u64, u64) {
        match &self.operation {
            LifecycleOperation::Create { create, .. } => {
                (LifecycleOperationKind::Create, create.is_valid(), 0, 0)
            }
            LifecycleOperation::Unload { .. } => (LifecycleOperationKind::Unload, false, 0, 0),
            LifecycleOperation::Resume {
                source_incarnation,
                target_incarnation,
                ..
            } => (
                LifecycleOperationKind::Resume,
                false,
                source_incarnation.get(),
                target_incarnation.get(),
            ),
            LifecycleOperation::Renew { .. } => (LifecycleOperationKind::Renew, false, 0, 0),
            LifecycleOperation::Destroy {} => (LifecycleOperationKind::Destroy, false, 0, 0),
        }
    }

    pub(crate) fn validation_fields(
        &self,
        expected_node: &NodeIdentity,
    ) -> RequestValidationFields {
        let (op_kind, create_valid, source_incarnation, target_incarnation) =
            self.validation_inputs();
        RequestValidationFields {
            protocol_version: self.binding.protocol_version,
            node_matches: self.binding.node == *expected_node,
            key_deployment_matches_node: self.binding.key.deployment
                == self.binding.node.deployment_id,
            op_kind,
            expected: self.binding.expected,
            create_valid,
            source_incarnation,
            target_incarnation,
        }
    }

    /// Validate representation and complete registered node binding only.
    ///
    /// Existing-key replay precedes current phase/window checks in the caller;
    /// this function neither reads that ledger nor authorizes any VM action.
    /// # Errors
    /// Refuses the first version, node, deployment, expectation or shape error.
    pub fn validate(&self, expected_node: &NodeIdentity) -> Result<(), ValidationError> {
        validate_lifecycle_request_fields(self.validation_fields(expected_node))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::PositiveCounter;
    use crate::lifecycle::{
        ContentDigest, OperationBinding, OperationKey, PROTOCOL_VERSION, RequestSequence,
        RequestWindowId, SessionId,
    };

    fn node() -> NodeIdentity {
        NodeIdentity {
            deployment_id: "deployment".try_into().unwrap(),
            node_id: "host".try_into().unwrap(),
            node_generation: PositiveCounter::try_from(1).unwrap(),
        }
    }

    fn request(operation: LifecycleOperation, expected: ExpectedSession) -> LifecycleRequest {
        let node = node();
        LifecycleRequest {
            binding: OperationBinding {
                protocol_version: PROTOCOL_VERSION,
                node: node.clone(),
                session: SessionId::try_from("session-1").unwrap(),
                key: OperationKey {
                    deployment: node.deployment_id,
                    owner: "owner".try_into().unwrap(),
                    window: RequestWindowId::try_from(1).unwrap(),
                    sequence: RequestSequence::try_from(1).unwrap(),
                },
                expected,
            },
            operation,
        }
    }

    #[test]
    fn h12_non_create_operations_reject_version_zero() {
        let ops = [
            LifecycleOperation::Unload {
                source_incarnation: 1.try_into().unwrap(),
                capture: 1.try_into().unwrap(),
            },
            LifecycleOperation::Resume {
                source_incarnation: 1.try_into().unwrap(),
                capture: 1.try_into().unwrap(),
                target_incarnation: 2.try_into().unwrap(),
                manifest_digest: ContentDigest::from_sha256([0; 32]),
            },
            LifecycleOperation::Renew {
                incarnation: 1.try_into().unwrap(),
                end_at_ms: 100,
                extend_only: false,
            },
            LifecycleOperation::Destroy {},
        ];
        for op in ops {
            assert_eq!(
                request(op.clone(), ExpectedSession::Version(0)).validate(&node()),
                Err(ValidationError::InvalidExpectation)
            );
            assert_eq!(
                request(op.clone(), ExpectedSession::Absent).validate(&node()),
                Err(ValidationError::InvalidExpectation)
            );
            assert_eq!(
                request(op, ExpectedSession::Version(1)).validate(&node()),
                Ok(())
            );
        }
    }
}
