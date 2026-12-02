//! First boot only. Restore owns a separate runtime binding protocol.
use super::NodeResult;
use sandproof_protocol::{ResourceId, checkpoint::host::InitialWorkspaceTarget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::num::NonZeroU64;

const OBSERVE: &str = "checkpoint_observe_initial_runtime";
const BIND: &str = "checkpoint_bind_initial_runtime";
const REGISTER: &str = "checkpoint_register_workspace";
const OBSERVE_WORKSPACE: &str = "checkpoint_observe_workspace";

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

    pub(super) fn confirm_workspace(
        &self,
        workspace: &InitialWorkspaceTarget,
        scope: &ResourceId,
        may_install: bool,
        mut exchange: impl FnMut(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<()> {
        let registration = json!({
            "runtime": {"runtime_id": self.runtime_id, "generation": self.generation},
            "scope": scope, "slot": "original", "create": workspace.create,
            "target": {"session_id": workspace.session, "kind": "session",
                       "target_id": workspace.session, "generation": 1},
        });
        let request = |action: &str| {
            serde_json::to_vec(&json!({
                "operation": action, "version": 1, "registration": registration,
            }))
        };
        let registered =
            json!({"version": 1, "status": "registered", "registration": registration});
        let unknown = json!({"version": 1, "status": "unknown", "registration": registration});
        let validate = |raw: &[u8]| -> NodeResult<bool> {
            let reply: Value = serde_json::from_slice(raw)?;
            if reply == registered {
                return Ok(true);
            }
            if reply == unknown {
                return Ok(false);
            }
            Err("workspace reply differs from original accepted Create and target".into())
        };
        let query = request(OBSERVE_WORKSPACE)?;
        if validate(&exchange(&query)?)? {
            return Ok(());
        }
        if !may_install {
            return Err("original workspace registration is not observed".into());
        }
        if let Ok(reply) = exchange(&request(REGISTER)?) {
            validate(&reply)?;
        }
        if !validate(&exchange(&query)?)? {
            return Err("original workspace registration remains unconfirmed".into());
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

    #[test]
    fn workspace_replays_exact_create_and_refuses_a_changed_generation_or_key() {
        let binding = fixture();
        let workspace: InitialWorkspaceTarget = serde_json::from_value(json!({
            "create": {"deployment":"deployment-a", "owner":"7", "window":3, "sequence":9},
            "session":"session-original"
        }))
        .unwrap();
        let scope = "training-workspace".try_into().unwrap();
        let mut installed = false;
        let mut writes = 0;
        let mut exchange = |raw: &[u8]| {
            let wire: Value = serde_json::from_slice(raw).unwrap();
            let registration = &wire["registration"];
            assert_eq!(registration["create"]["sequence"], 9);
            assert_eq!(registration["target"]["target_id"], "session-original");
            assert_eq!(registration["target"]["generation"], 1);
            assert_eq!(registration["runtime"]["generation"], 4);
            if wire["operation"] == REGISTER {
                installed = true;
                writes += 1;
                return Err("lost registration reply".into());
            }
            assert_eq!(wire["operation"], OBSERVE_WORKSPACE);
            Ok(
                serde_json::to_vec(&json!({"version":1, "registration":registration,
                "status": if installed {"registered"} else {"unknown"}}))
                .unwrap(),
            )
        };
        binding
            .confirm_workspace(&workspace, &scope, true, &mut exchange)
            .unwrap();
        binding
            .confirm_workspace(&workspace, &scope, false, &mut exchange)
            .unwrap();
        assert_eq!(writes, 1);
        for field in ["runtime", "create"] {
            assert!(
                binding
                    .confirm_workspace(&workspace, &scope, true, |raw| {
                        let wire: Value = serde_json::from_slice(raw).unwrap();
                        assert_eq!(wire["operation"], OBSERVE_WORKSPACE);
                        let mut registration = wire["registration"].clone();
                        registration[field] = json!({});
                        Ok(serde_json::to_vec(
                            &json!({"version":1,"status":"registered","registration":registration}),
                        )
                        .unwrap())
                    })
                    .is_err()
            );
        }
    }
}
