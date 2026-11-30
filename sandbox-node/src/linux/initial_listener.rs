//! First boot only. Restore owns a separate runtime binding protocol.
use super::NodeResult;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

const OBSERVE: &str = "checkpoint_observe_initial_runtime";
const BIND: &str = "checkpoint_bind_initial_runtime";

#[derive(Serialize)]
pub(super) struct InitialBinding<'a> {
    pub(super) runtime_id: &'a str,
    pub(super) generation: NonZeroU64,
    pub(super) checkpoint_id: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Unbound,
    Bound,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    version: u16,
    status: Status,
    binding: ReturnedBinding,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReturnedBinding {
    runtime_id: String,
    generation: NonZeroU64,
    checkpoint_id: String,
}

impl InitialBinding<'_> {
    fn request(&self, operation: &str) -> NodeResult<Vec<u8>> {
        Ok(serde_json::to_vec(&serde_json::json!({
            "operation": operation, "version": 1, "binding": self,
        }))?)
    }

    fn status(&self, raw: &[u8]) -> NodeResult<Status> {
        let reply: Reply = serde_json::from_slice(raw)?;
        if reply.version != 1
            || reply.binding.runtime_id != self.runtime_id
            || reply.binding.generation != self.generation
            || reply.binding.checkpoint_id != self.checkpoint_id
        {
            return Err("initial guest runtime reply differs from original slot/template".into());
        }
        Ok(reply.status)
    }

    pub(super) fn confirm(
        &self,
        may_install: bool,
        mut exchange: impl FnMut(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<()> {
        let query = self.request(OBSERVE)?;
        if self.status(&exchange(&query)?)? == Status::Bound {
            return Ok(());
        }
        if !may_install {
            return Err("original guest runtime binding is not observed".into());
        }
        // A lost write reply can only be resolved by observing the same tuple.
        if let Ok(reply) = exchange(&self.request(BIND)?)
            && self.status(&reply)? != Status::Bound
        {
            return Err("guest did not accept the original initial runtime binding".into());
        }
        if self.status(&exchange(&query)?)? != Status::Bound {
            return Err("initial runtime binding remains unconfirmed".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture() -> InitialBinding<'static> {
        InitialBinding {
            runtime_id: "vm-abcd-7",
            generation: 4.try_into().unwrap(),
            checkpoint_id: "warm0",
        }
    }

    fn reply(binding: &InitialBinding<'_>, status: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"version": 1, "status": status, "binding": binding})).unwrap()
    }

    #[test]
    fn lost_initial_bind_reply_uses_only_exact_observation_and_replay() {
        let binding = fixture();
        let mut writes = 0;
        let mut run = |request: &[u8]| {
            let request: Value = serde_json::from_slice(request).unwrap();
            assert_eq!(request["binding"], serde_json::to_value(&binding).unwrap());
            if request["operation"] == BIND {
                writes += 1;
                return Err("lost reply".into());
            }
            assert_eq!(request["operation"], OBSERVE);
            Ok(reply(
                &binding,
                if writes == 0 { "unbound" } else { "bound" },
            ))
        };
        binding.confirm(true, &mut run).unwrap();
        binding.confirm(true, &mut run).unwrap();
        binding.confirm(false, &mut run).unwrap();
        assert_eq!(writes, 1);
    }

    #[test]
    fn query_only_and_foreign_or_changed_binding_never_install() {
        let binding = fixture();
        for (may_install, raw) in [
            (false, reply(&binding, "unbound")),
            (
                true,
                reply(
                    &InitialBinding {
                        runtime_id: "vm-abcd-9",
                        ..fixture()
                    },
                    "bound",
                ),
            ),
            (
                true,
                reply(
                    &InitialBinding {
                        generation: 5.try_into().unwrap(),
                        ..fixture()
                    },
                    "unbound",
                ),
            ),
            (
                true,
                reply(
                    &InitialBinding {
                        checkpoint_id: "warm1",
                        ..fixture()
                    },
                    "bound",
                ),
            ),
        ] {
            let result = binding.confirm(may_install, |request| {
                assert_eq!(
                    serde_json::from_slice::<Value>(request).unwrap()["operation"],
                    OBSERVE
                );
                Ok(raw.clone())
            });
            assert!(result.is_err());
        }
    }
}
