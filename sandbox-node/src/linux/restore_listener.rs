//! Advance the protected management identity only under the original activation
//! permit. A readonly check must see the exact original binding and new probe.
use super::{NodeResult, WorkAction, core};
use sandproof_controller_service::{
    application::branching::{BranchResumeMemberReceipt, BranchSnapshotMember},
    capture::{BranchCleanupItem, BranchInstallEvidence, BranchInstallPlan, RestoreWorkRequest},
};
use sandproof_protocol::{
    ResourceId,
    lifecycle::{ContentDigest, IncarnationId},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberIdentity {
    binding: ListenerBinding,
    roster_sha256: String,
    decision_sha256: String,
    member: BranchSnapshotMember,
    credential_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_incarnation: Option<IncarnationId>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum MemberProof {
    Retained {
        keeper_pid: u32,
        keeper_start_ticks: u64,
        worker_pid: u32,
        worker_start_ticks: u64,
        pid_namespace: u64,
        cgroup_device: u64,
        cgroup_inode: u64,
        mount_id: u64,
        listener_port: u16,
        listener_pid: u32,
        listener_start_ticks: u64,
        listener_pid_namespace: u64,
        listener_cgroup_inode: u64,
    },
    Discard {
        processes_gone: bool,
        mounts_released: bool,
        listener_closed: bool,
        authorization_revoked: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberReply {
    version: u16,
    status: String,
    restore: MemberIdentity,
    proof: MemberProof,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconfirmIdentity {
    binding: ListenerBinding,
    roster_sha256: String,
    original_decision_sha256: String,
    member: BranchSnapshotMember,
    installed_outcome_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconfirmReply {
    version: u16,
    status: String,
    cleanup: ReconfirmIdentity,
    proof: MemberProof,
}

fn hex(digest: &ContentDigest) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(64);
    for byte in digest.as_bytes() {
        write!(encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}

impl MemberIdentity {
    fn exchange(
        self,
        token: Option<&str>,
        observe_only: bool,
        exchange: impl FnOnce(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<MemberReply> {
        let operation = if observe_only {
            "checkpoint_observe_restored_whole_vm_branch"
        } else {
            "checkpoint_restore_whole_vm_branch"
        };
        let mut request = serde_json::json!({
            "operation": operation, "version": 1, "restore": &self,
        });
        if let Some(token) = token.filter(|_| !observe_only) {
            request["token"] = token.into();
        }
        let reply: MemberReply =
            serde_json::from_slice(&exchange(&serde_json::to_vec(&request)?)?)?;
        if reply.version != 1 || reply.status != "installed" || reply.restore != self {
            return Err("restore branch reply does not match the authorized member".into());
        }
        Ok(reply)
    }
}

impl ListenerBinding {
    pub(super) fn reconfirm_branch(
        &self,
        plan: &BranchInstallPlan,
        item: &BranchCleanupItem,
        observe_only: bool,
        exchange: impl FnOnce(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<BranchResumeMemberReceipt> {
        if !plan.permit().selection.retained.contains(&item.member)
            || item.installed_outcome.as_bytes() == &[0; 32]
        {
            return Err("branch cleanup is outside the original installation".into());
        }
        let cleanup = ReconfirmIdentity {
            binding: self.clone(),
            roster_sha256: hex(&plan.permit().frozen_members),
            original_decision_sha256: hex(&plan.decision_digest()?),
            member: item.member.clone(),
            installed_outcome_sha256: hex(&item.installed_outcome),
        };
        let operation = if observe_only {
            "checkpoint_observe_reconfirmed_whole_vm_branch"
        } else {
            "checkpoint_reconfirm_restored_whole_vm_branch"
        };
        let request = serde_json::to_vec(&serde_json::json!({
            "operation": operation, "version": 1, "cleanup": &cleanup,
        }))?;
        let reply: ReconfirmReply = serde_json::from_slice(&exchange(&request)?)?;
        if reply.version != 1
            || reply.status != "cleaned"
            || reply.cleanup != cleanup
            || !matches!(
                reply.proof,
                MemberProof::Discard {
                    processes_gone: true,
                    mounts_released: true,
                    listener_closed: true,
                    authorization_revoked: true,
                }
            )
        {
            return Err("target branch cleanup is not fully confirmed".into());
        }
        Ok(BranchResumeMemberReceipt {
            member: item.member.clone(),
            durable_outcome: ContentDigest::from_sha256(
                Sha256::digest(serde_json::to_vec(&reply)?).into(),
            ),
        })
    }

    pub(super) fn branch_install(
        &self,
        plan: &BranchInstallPlan,
        observe_only: bool,
        revoked: &[BranchSnapshotMember],
        mut exchange: impl FnMut(&[u8]) -> NodeResult<Vec<u8>>,
    ) -> NodeResult<BranchInstallEvidence> {
        let decision = plan.decision_digest()?;
        let mut result = BranchInstallEvidence {
            decision,
            retained: Vec::new(),
            discard: Vec::new(),
            restored_routes: Vec::new(),
        };
        let mut processes = BTreeSet::new();
        let mut namespaces = BTreeSet::new();
        let mut cgroups = BTreeSet::new();
        let mut workspace_mounts = BTreeSet::new();
        for target in plan.targets() {
            if observe_only && revoked.contains(target.member) {
                continue;
            }
            let restore = MemberIdentity {
                binding: self.clone(),
                roster_sha256: hex(&plan.permit().frozen_members),
                decision_sha256: hex(&decision),
                member: target.member.clone(),
                target_incarnation: target
                    .member
                    .restored
                    .as_ref()
                    .map(|_| plan.permit().selection.target_incarnation),
                credential_sha256: target.token.map(|token| {
                    hex(&ContentDigest::from_sha256(
                        Sha256::digest(token.as_bytes()).into(),
                    ))
                }),
            };
            let reply = restore.exchange(target.token, observe_only, &mut exchange)?;
            let digest =
                ContentDigest::from_sha256(Sha256::digest(serde_json::to_vec(&reply)?).into());
            match reply.proof {
                MemberProof::Retained {
                    keeper_pid,
                    keeper_start_ticks,
                    worker_pid,
                    worker_start_ticks,
                    pid_namespace,
                    cgroup_device,
                    cgroup_inode,
                    mount_id,
                    listener_port,
                    listener_pid,
                    listener_start_ticks,
                    listener_pid_namespace,
                    listener_cgroup_inode,
                } if target.token.is_some()
                    && keeper_pid != 0
                    && worker_pid != 0
                    && keeper_pid != worker_pid
                    && keeper_start_ticks != 0
                    && worker_start_ticks != 0
                    && pid_namespace != 0
                    && cgroup_device != 0
                    && cgroup_inode != 0
                    && mount_id != 0
                    && listener_port == target.member.effective_port().get()
                    && listener_pid != 0
                    && listener_start_ticks != 0
                    && listener_pid_namespace == pid_namespace
                    && listener_cgroup_inode == cgroup_inode =>
                {
                    if ![keeper_pid, worker_pid, listener_pid]
                        .into_iter()
                        .all(|pid| processes.insert(pid))
                        || !namespaces.insert(pid_namespace)
                        || !cgroups.insert((cgroup_device, cgroup_inode))
                        || !workspace_mounts.insert(mount_id)
                    {
                        return Err(
                            "retained branch proof reuses another execution identity".into()
                        );
                    }
                    if let Some(source) = &target.member.restored {
                        let mut route = source.clone();
                        route.execution.incarnation = plan.permit().selection.target_incarnation;
                        route.listener = ContentDigest::from_sha256(
                            Sha256::new()
                                .chain_update(b"whole-machine-selected-listener-v1\0")
                                .chain_update(serde_json::to_vec(&reply)?)
                                .finalize()
                                .into(),
                        );
                        result.restored_routes.push(route);
                    }
                    result.retained.push(digest);
                }
                MemberProof::Discard {
                    processes_gone: true,
                    mounts_released: true,
                    listener_closed: true,
                    authorization_revoked: true,
                } if target.token.is_none() => result.discard.push(digest),
                _ => return Err("missing exact target-generation branch proof".into()),
            }
        }
        Ok(result)
    }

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

    fn branch_install_fixture(retain_sibling: bool) -> (ListenerBinding, BranchInstallPlan) {
        let binding: ListenerBinding = serde_json::from_value(serde_json::json!({
            "operation_id": "op-test-1", "work_sha256": "work", "manifest_sha256": "manifest",
            "previous": {"runtime_id": "vm-old", "generation": 1},
            "runtime": {"runtime_id": "vm-new", "generation": 2}
        }))
        .unwrap();
        let token = "a".repeat(64);
        let member = |branch: &str, port: u16| {
            serde_json::json!({
                "selector": {
                    "batch":{"parent":"session","incarnation":1,"checkpoint":"checkpoint","batch":"batch"},
                    "operation":{"deployment":"deployment","owner":"tenant","window":1,"sequence":2},
                    "branch":branch
                },
                "target":{"sandbox":branch,"port":port}
            })
        };
        let sibling = member("b", 31001);
        let (retained, discard, tokens) = if retain_sibling {
            (
                vec![member("a", 31000), sibling],
                vec![],
                vec![token, "b".repeat(64)],
            )
        } else {
            (vec![member("a", 31000)], vec![sibling], vec![token])
        };
        let plan: BranchInstallPlan = serde_json::from_value(serde_json::json!({
            "permit":{
                "resume":{
                    "request":{
                        "binding":{
                            "protocol_version":sandproof_protocol::lifecycle::PROTOCOL_VERSION,
                            "node":{"deployment_id":"deployment","node_id":"node","node_generation":1},
                            "session":"session",
                            "key":{"deployment":"deployment","owner":"tenant","window":1,"sequence":5},
                            "expected":{"state":"version","version":3}
                        },
                        "operation":{"kind":"resume","source_incarnation":1,"capture":1,
                            "target_incarnation":2,"manifest_digest":vec![42;32]}
                    },
                    "accepted_version":4,"center":{"deployment":"deployment","center":"center"},
                    "retention":{"slot":1,"window":1}
                },
                "frozen_members":vec![7;32],
                "selection":{"target_incarnation":2,"retained":retained,"discard":discard}
            },
            "tokens":tokens
        })).unwrap();
        (binding, plan)
    }

    #[test]
    fn restored_branches_require_exact_member_proof_and_never_send_tokens_on_observe() {
        let (binding, plan) = branch_install_fixture(false);
        let exchange = |read_only: bool, valid: bool, port: u16| {
            move |bytes: &[u8]| -> NodeResult<Vec<u8>> {
                let received: serde_json::Value = serde_json::from_slice(bytes)?;
                let restore = &received["restore"];
                let retained = restore["member"]["target"]["sandbox"] == "a";
                assert_eq!(received.get("token").is_some(), retained && !read_only);
                assert_eq!(
                    received["operation"],
                    if read_only {
                        "checkpoint_observe_restored_whole_vm_branch"
                    } else {
                        "checkpoint_restore_whole_vm_branch"
                    }
                );
                let proof = if retained {
                    serde_json::json!({
                        "kind":"retained","keeper_pid":6,"keeper_start_ticks":84,"worker_pid":7,"worker_start_ticks":86,
                        "pid_namespace":9,"cgroup_device":10,"cgroup_inode":11,"mount_id":12,
                        "listener_port":port,"listener_pid":13,"listener_start_ticks":90,"listener_pid_namespace":9,"listener_cgroup_inode":11
                    })
                } else {
                    serde_json::json!({"kind":"discard","processes_gone":true,"mounts_released":true,"listener_closed":valid,"authorization_revoked":true})
                };
                Ok(serde_json::to_vec(&serde_json::json!({
                    "version":1,"status":"installed","restore":restore,"proof":proof
                }))?)
            }
        };
        let written = binding
            .branch_install(&plan, false, &[], exchange(false, true, 31_000))
            .unwrap();
        let observed = binding
            .branch_install(&plan, true, &[], exchange(true, true, 31_000))
            .unwrap();
        assert_eq!(written, observed);
        assert!(observed.matches(&plan).unwrap());
        assert!(
            binding
                .branch_install(&plan, true, &[], exchange(true, false, 31_000))
                .is_err()
        );

        let mut value = serde_json::to_value(&plan).unwrap();
        value["permit"]["selection"]["retained"][0]["restored"] = serde_json::json!({
            "operation":{"deployment":"deployment","owner":"tenant","window":1,"sequence":3},
            "execution":{"target":{"kind":"branch","branch":"a"},"session":"session",
                         "incarnation":1,"generation":2},
            "port":31002, "listener":vec![23;32]
        });
        let plan = serde_json::from_value(value).unwrap();
        assert!(
            binding
                .branch_install(&plan, true, &[], exchange(true, true, 31_002))
                .is_ok()
        );
        assert!(
            binding
                .branch_install(&plan, true, &[], exchange(true, true, 31_000))
                .is_err()
        );
    }

    #[test]
    fn restored_siblings_require_distinct_workspace_and_execution_identities() {
        let (binding, plan) = branch_install_fixture(true);
        let exchange = |alias: Option<&'static str>| {
            move |bytes: &[u8]| -> NodeResult<Vec<u8>> {
                let request: serde_json::Value = serde_json::from_slice(bytes)?;
                let restore = &request["restore"];
                let port = restore["member"]["target"]["port"].as_u64().unwrap();
                let sibling = port == 31001;
                let offset = if sibling { 20 } else { 0 };
                let identity = |name, original| {
                    if sibling && alias != Some(name) {
                        original + offset
                    } else {
                        original
                    }
                };
                let namespace = identity("namespace", 9);
                let scope = identity("cgroup", 11);
                Ok(serde_json::to_vec(&serde_json::json!({
                    "version": 1, "status": "installed", "restore": restore,
                    "proof": {
                        "kind": "retained",
                        "keeper_pid": 6 + offset, "keeper_start_ticks": 84,
                        "worker_pid": identity("process", 7), "worker_start_ticks": 86,
                        "pid_namespace": namespace, "cgroup_device": 10, "cgroup_inode": scope,
                        "mount_id": identity("mount", 12), "listener_port": port,
                        "listener_pid": 13 + offset, "listener_start_ticks": 90,
                        "listener_pid_namespace": namespace, "listener_cgroup_inode": scope
                    }
                }))?)
            }
        };
        for observe_only in [false, true] {
            let received = binding
                .branch_install(&plan, observe_only, &[], exchange(None))
                .unwrap();
            assert!(received.matches(&plan).unwrap());
            for alias in ["mount", "cgroup", "namespace", "process"] {
                assert!(
                    binding
                        .branch_install(&plan, observe_only, &[], exchange(Some(alias)))
                        .is_err(),
                    "aliased {alias} was accepted"
                );
            }
        }
    }

    #[test]
    fn reconfirm_branch_requires_exact_target_and_complete_absence_without_credentials() {
        let (binding, plan) = branch_install_fixture(false);
        let item = BranchCleanupItem {
            member: plan.permit().selection.retained[0].clone(),
            installed_outcome: ContentDigest::from_sha256([12; 32]),
        };
        let exchange = |operation: &'static str, closed: bool, wrong_target: bool| {
            move |bytes: &[u8]| -> NodeResult<Vec<u8>> {
                let request: serde_json::Value = serde_json::from_slice(bytes)?;
                assert_eq!(request["operation"], operation);
                assert!(request.get("token").is_none());
                let mut cleanup = request["cleanup"].clone();
                assert_eq!(cleanup["installed_outcome_sha256"], "0c".repeat(32));
                assert!(cleanup.get("credential_sha256").is_none());
                if wrong_target {
                    cleanup["binding"]["runtime"]["generation"] = 1.into();
                }
                Ok(serde_json::to_vec(&serde_json::json!({
                    "version": 1, "status": "cleaned", "cleanup": cleanup,
                    "proof": {
                        "kind":"discard", "processes_gone":true, "mounts_released":true,
                        "listener_closed":closed, "authorization_revoked":true
                    }
                }))?)
            }
        };
        let observed = "checkpoint_observe_reconfirmed_whole_vm_branch";
        let dispatched = "checkpoint_reconfirm_restored_whole_vm_branch";
        let first = binding
            .reconfirm_branch(&plan, &item, false, exchange(dispatched, true, false))
            .unwrap();
        assert_eq!(
            first,
            binding
                .reconfirm_branch(&plan, &item, true, exchange(observed, true, false))
                .unwrap()
        );
        assert!(
            binding
                .reconfirm_branch(&plan, &item, true, exchange(observed, false, false))
                .is_err()
        );
        assert!(
            binding
                .reconfirm_branch(&plan, &item, true, exchange(observed, true, true))
                .is_err()
        );
    }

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
