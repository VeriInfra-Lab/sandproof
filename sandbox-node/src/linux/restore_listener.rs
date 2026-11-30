//! Advance the protected management identity only under the original activation
//! permit. A readonly check must see the exact original binding and new probe.
use super::{NodeResult, WorkAction, core};
use sandproof_controller_service::capture::RestoreWorkRequest;
use sandproof_protocol::{ResourceId, lifecycle::ContentDigest};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListenerIdentity {
    runtime_id: ResourceId,
    generation: core::Generation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListenerBinding {
    operation_id: sandproof_protocol::OperationId,
    work_sha256: String,
    manifest_sha256: String,
    previous: ListenerIdentity,
    runtime: ListenerIdentity,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingReply {
    version: u16,
    status: String,
    binding: ListenerBinding,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeReply {
    version: u16,
    status: String,
    runtime: ListenerIdentity,
}

fn hex(digest: &ContentDigest) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(64);
    for byte in digest.as_bytes() {
        write!(encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}

impl ListenerBinding {
    pub(super) fn for_restore(
        work: &RestoreWorkRequest,
        action: &WorkAction<core::EffectId>,
        work_binding: &ContentDigest,
    ) -> NodeResult<Self> {
        let source = &work.committed().seal_action().identity;
        let previous = &work.committed().work().pause.source_resource;
        let target = &action.identity;
        if source.generation == 0
            || target.generation != work.generation()
            || target.generation <= source.generation
            || previous != &work.source().resource
            || previous == &target.resource
        {
            return Err("restored listener source or target generation differs".into());
        }
        Ok(Self {
            operation_id: target.operation.clone(),
            work_sha256: hex(work_binding),
            manifest_sha256: hex(work.committed().manifest_digest()),
            previous: ListenerIdentity {
                runtime_id: previous.id.clone(),
                generation: source.generation,
            },
            runtime: ListenerIdentity {
                runtime_id: target.resource.id.clone(),
                generation: target.generation,
            },
        })
    }

    fn verify_binding(
        &self,
        operation: &str,
        exchange: impl FnOnce(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<()> {
        let body = serde_json::to_vec(&serde_json::json!({
            "operation": operation, "version": 1, "binding": self,
        }))?;
        let reply: BindingReply = serde_json::from_slice(&exchange(&body)?)?;
        if reply.version != 1 || reply.status != "bound" || reply.binding != *self {
            return Err("restored listener did not confirm the original binding".into());
        }
        Ok(())
    }

    pub(super) fn bind(
        &self,
        exchange: impl FnOnce(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<()> {
        self.verify_binding("checkpoint_bind_runtime", exchange)
    }

    pub(super) fn observe(
        &self,
        mut exchange: impl FnMut(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<()> {
        self.verify_binding("checkpoint_observe_runtime_binding", &mut exchange)?;
        let probe = serde_json::to_vec(&serde_json::json!({
            "operation": "checkpoint_probe", "version": 1, "runtime": self.runtime,
        }))?;
        let reply: ProbeReply = serde_json::from_slice(&exchange(&probe)?)?;
        if reply.version != 1 || reply.status != "available" || reply.runtime != self.runtime {
            return Err("restored management generation is not available".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_listener_requires_exact_binding_and_the_new_generation_probe() {
        let binding: ListenerBinding = serde_json::from_value(serde_json::json!({
            "operation_id": "op-test-1",
            "work_sha256": "work",
            "manifest_sha256": "manifest",
            "previous": {"runtime_id": "vm-old", "generation": 1},
            "runtime": {"runtime_id": "vm-new", "generation": 2},
        }))
        .unwrap();
        let reply = |binding: &ListenerBinding| {
            Ok(serde_json::to_vec(&serde_json::json!({
                "version": 1, "status": "bound", "binding": binding,
            }))?)
        };
        binding
            .bind(|request| {
                let request: serde_json::Value = serde_json::from_slice(request)?;
                assert_eq!(request["operation"], "checkpoint_bind_runtime");
                reply(&binding)
            })
            .unwrap();
        let mut wrong_binding = binding.clone();
        wrong_binding.work_sha256 = "different-restore".into();
        assert!(binding.observe(|_| reply(&wrong_binding)).is_err());
        for observed in [&binding.previous, &binding.runtime] {
            let mut calls = 0;
            let result = binding.observe(|request| {
                calls += 1;
                let request: serde_json::Value = serde_json::from_slice(request)?;
                if calls == 1 {
                    assert_eq!(request["operation"], "checkpoint_observe_runtime_binding");
                    return reply(&binding);
                }
                assert_eq!(request["operation"], "checkpoint_probe");
                assert_eq!(request["runtime"], serde_json::to_value(&binding.runtime)?);
                Ok(serde_json::to_vec(&serde_json::json!({
                    "version": 1, "status": "available", "runtime": observed,
                }))?)
            });
            assert_eq!(calls, 2);
            assert_eq!(result.is_ok(), observed == &binding.runtime);
        }
    }
}
