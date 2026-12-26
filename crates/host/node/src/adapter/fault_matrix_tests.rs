//! Deterministic subprocess matrix covering all 12 `core::Command` variants
//! (with `open_fence`, `terminal_fence`, and `install_fence` alias) plus the
//! two `host_slot_release` debug-only hooks.
use super::*;

const COMPLETED: &str = "SANDPROOF_FAULT_MATRIX_ASSERTIONS_PASSED";

const ALL_TARGETS: &[&str] = &[
    "open_fence",
    "terminal_fence",
    "prepare_vm",
    "configure_network",
    "activate_vm",
    "freeze_vm",
    "apply_file_policy",
    "seal_snapshot",
    "commit_snapshot",
    "stop_vm",
    "abort_prepare",
    "cleanup_vm",
    "cleanup_slot",
];

#[allow(clippy::too_many_lines, reason = "constructs all 12 core commands")]
fn sample_action(target: &str) -> WorkAction<core::EffectId> {
    use sandproof_protocol::{
        ActionIdentity, LogicalActionId, OperationId, PROTOCOL_VERSION, ResourceId, ResourceKind,
        ResourceRef, SandboxId, TenantId,
    };
    let manifest = core::SnapshotManifestRef {
        digest: core::ManifestDigest(1),
    };
    let command = match target {
        "open_fence" => core::Command::InstallFence {
            sandbox: core::SandboxId(1),
            epoch: 2,
            terminal: false,
        },
        "terminal_fence" => core::Command::InstallFence {
            sandbox: core::SandboxId(1),
            epoch: 2,
            terminal: true,
        },
        "prepare_vm" => core::Command::PrepareVm {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            vm: core::VmId(4),
            slot: core::NetSlotId(5),
            source: None,
        },
        "configure_network" => core::Command::ConfigureNetwork {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            vm: core::VmId(4),
            slot: core::NetSlotId(5),
            policy: core::NetworkPolicy::DenyAll,
        },
        "activate_vm" => core::Command::ActivateVm {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            vm: core::VmId(4),
        },
        "freeze_vm" => core::Command::FreezeVm {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            vm: core::VmId(4),
        },
        "apply_file_policy" => core::Command::ApplyFilePolicy {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            workspace: core::FsId(6),
            policy: core::FilePolicyRef {
                digest: core::PolicyDigest(7),
            },
        },
        "seal_snapshot" => core::Command::SealSnapshot {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            vm: core::VmId(4),
            workspace: core::FsId(6),
            snapshot: core::SnapshotId(8),
            manifest,
        },
        "commit_snapshot" => core::Command::CommitSnapshot {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            snapshot: core::SnapshotId(8),
            manifest,
        },
        "stop_vm" => core::Command::StopVm {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            vm: core::VmId(4),
        },
        "abort_prepare" => core::Command::AbortPrepare {
            sandbox: core::SandboxId(1),
            epoch: 2,
            generation: 3,
            vm: core::VmId(4),
            slot: core::NetSlotId(5),
        },
        "cleanup_vm" => core::Command::CleanupVm {
            sandbox: core::SandboxId(1),
            generation: 3,
            vm: core::VmId(4),
        },
        "cleanup_slot" => core::Command::CleanupSlot {
            sandbox: core::SandboxId(1),
            generation: 3,
            slot: core::NetSlotId(5),
        },
        other => panic!("unexpected fault matrix target: {other}"),
    };
    WorkAction {
        identity: ActionIdentity {
            protocol_version: PROTOCOL_VERSION,
            owner: TenantId::try_from("tenant-7").unwrap(),
            sandbox: SandboxId::try_from("sb-test-1").unwrap(),
            operation: OperationId::try_from("op-test-1").unwrap(),
            epoch: 2,
            generation: 3,
            logical_action: LogicalActionId::try_from("effect-1").unwrap(),
            attempt: 0,
            resource: ResourceRef {
                kind: ResourceKind::Vm,
                id: ResourceId::try_from("vm-test-4").unwrap(),
            },
        },
        command: core::EffectId::initial(command),
    }
}

fn synthetic_success_result(
    target: &str,
    action: &WorkAction<core::EffectId>,
) -> serde_json::Value {
    let digest = sandproof_protocol::lifecycle::ContentDigest::from_sha256([9; 32]);
    match target {
        "open_fence" => serde_json::json!({ "Fence": { "epoch": 2, "terminal": false } }),
        "terminal_fence" => serde_json::json!({ "Fence": { "epoch": 2, "terminal": true } }),
        "prepare_vm" => serde_json::json!({
            "Prepared": { "pid": 17, "start_ticks": 23, "boot_id": "00000000-0000-0000-0000-000000000001" }
        }),
        "configure_network" => serde_json::json!({ "Network": { "namespace_inode": 42 } }),
        "activate_vm" => serde_json::json!({
            "Activated": { "pid": 17, "start_ticks": 23, "boot_id": "00000000-0000-0000-0000-000000000001" }
        }),
        "freeze_vm" => serde_json::json!({
            "Frozen": { "pid": 17, "start_ticks": 23, "boot_id": "00000000-0000-0000-0000-000000000001" }
        }),
        "apply_file_policy" => serde_json::json!({ "FilePolicy": { "disk_inode": 99 } }),
        "seal_snapshot" => serde_json::json!({
            "SnapshotSealed": { "manifest_digest": digest, "material_bytes": 4096 }
        }),
        "commit_snapshot" => serde_json::json!({
            "SnapshotCommitted": { "manifest_digest": digest, "material_bytes": 4096 }
        }),
        "stop_vm" => serde_json::json!({ "Stopped": { "pid": 17, "start_ticks": 23 } }),
        "abort_prepare" => serde_json::json!("PrepareAborted"),
        "cleanup_vm" => serde_json::json!("VmCleaned"),
        "cleanup_slot" => serde_json::json!("SlotClosed"),
        other => panic!(
            "unexpected result target for {}: {other}",
            action.identity.sandbox.as_str()
        ),
    }
}

#[test]
#[ignore = "subprocess entry for deterministic fault matrix test"]
fn fault_matrix_child() {
    let mode = std::env::var("SANDPROOF_UNIT_FAULT_MATRIX_MODE").unwrap();
    match mode.as_str() {
        "before_cmd" => {
            let target = std::env::var("SANDPROOF_UNIT_FAULT_MATRIX_TARGET").unwrap();
            let action = sample_action(&target);
            faults::before_execute(&action);
        }
        "after_cmd" => {
            let target = std::env::var("SANDPROOF_UNIT_FAULT_MATRIX_TARGET").unwrap();
            let unknown = std::env::var_os("SANDPROOF_UNIT_FAULT_MATRIX_UNKNOWN").is_some();
            let action = sample_action(&target);
            let outcome = if unknown {
                sandproof_protocol::WorkOutcome::Unknown {
                    reason: sandproof_protocol::UnknownReason::ObservationUnavailable,
                    last_observation: None,
                }
            } else {
                let observation: HostObservation = serde_json::from_value(serde_json::json!({
                    "resource": action.identity.resource,
                    "command": action.command.command(),
                    "result": synthetic_success_result(&target, &action),
                }))
                .unwrap();
                sandproof_protocol::WorkOutcome::ObservedSuccess(observation)
            };
            let result = Ok(WorkReceipt {
                identity: action.identity.clone(),
                outcome,
            });
            faults::after_execute(&action, &result);
        }
        "before_host_slot" => {
            faults::before_host_slot_release();
        }
        "after_host_slot" => {
            faults::after_host_slot_release();
        }
        other => panic!("unexpected fault matrix mode: {other}"),
    }
    eprintln!("{COMPLETED}");
}

fn run_child(
    mode: &str,
    target: Option<&str>,
    before_env: Option<&str>,
    after_env: Option<&str>,
    unknown: bool,
) -> std::process::Output {
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--ignored",
        "--exact",
        "adapter::fault_matrix_tests::fault_matrix_child",
        "--nocapture",
    ])
    .env("SANDPROOF_UNIT_FAULT_MATRIX_MODE", mode)
    .env_remove("SANDPROOF_TEST_STOP_GATE")
    .env_remove("SANDPROOF_TEST_EXIT_BEFORE_HOST_ACTION")
    .env_remove("SANDPROOF_TEST_EXIT_AFTER_HOST_ACTION")
    .env_remove("SANDPROOF_UNIT_FAULT_MATRIX_TARGET")
    .env_remove("SANDPROOF_UNIT_FAULT_MATRIX_UNKNOWN");
    if let Some(target) = target {
        cmd.env("SANDPROOF_UNIT_FAULT_MATRIX_TARGET", target);
    }
    if let Some(val) = before_env {
        cmd.env("SANDPROOF_TEST_EXIT_BEFORE_HOST_ACTION", val);
    }
    if let Some(val) = after_env {
        cmd.env("SANDPROOF_TEST_EXIT_AFTER_HOST_ACTION", val);
    }
    if unknown {
        cmd.env("SANDPROOF_UNIT_FAULT_MATRIX_UNKNOWN", "1");
    }
    cmd.output().unwrap()
}

fn assert_child_exit(output: &std::process::Output, expected_code: i32, context: &str) {
    assert_eq!(
        output.status.code(),
        Some(expected_code),
        "{context}: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    if expected_code == 0 {
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .any(|line| line == COMPLETED),
            "{context}: missing completion sentinel"
        );
    }
}

#[test]
fn all_twelve_commands_and_host_slot_hooks_trigger_exact_exit_codes() {
    let debug = cfg!(debug_assertions);
    let before_code = if debug { 87 } else { 0 };
    let after_code = if debug { 86 } else { 0 };

    for &target in ALL_TARGETS {
        let mismatch = if target == "cleanup_slot" {
            "open_fence"
        } else {
            "cleanup_slot"
        };

        // before_execute: matching exits 87 (debug); mismatching exits 0.
        assert_child_exit(
            &run_child("before_cmd", Some(target), Some(target), None, false),
            before_code,
            &format!("before_execute match {target}"),
        );
        assert_child_exit(
            &run_child("before_cmd", Some(target), Some(mismatch), None, false),
            0,
            &format!("before_execute mismatch {target}"),
        );

        // after_execute: matching ObservedSuccess exits 86 (debug); Unknown and mismatch exit 0.
        assert_child_exit(
            &run_child("after_cmd", Some(target), None, Some(target), false),
            after_code,
            &format!("after_execute match {target}"),
        );
        assert_child_exit(
            &run_child("after_cmd", Some(target), None, Some(target), true),
            0,
            &format!("after_execute unknown {target}"),
        );
        assert_child_exit(
            &run_child("after_cmd", Some(target), None, Some(mismatch), false),
            0,
            &format!("after_execute mismatch {target}"),
        );
    }

    // "install_fence" alias matches both terminal=false and terminal=true.
    for fence_target in ["open_fence", "terminal_fence"] {
        assert_child_exit(
            &run_child(
                "before_cmd",
                Some(fence_target),
                Some("install_fence"),
                None,
                false,
            ),
            before_code,
            &format!("before_execute install_fence alias for {fence_target}"),
        );
        assert_child_exit(
            &run_child(
                "after_cmd",
                Some(fence_target),
                None,
                Some("install_fence"),
                false,
            ),
            after_code,
            &format!("after_execute install_fence alias for {fence_target}"),
        );
    }

    // host_slot_release hooks.
    for env_val in ["host_slot_release", "after_begin_host_slot_release"] {
        assert_child_exit(
            &run_child("before_host_slot", None, Some(env_val), None, false),
            before_code,
            &format!("before_host_slot_release match {env_val}"),
        );
    }
    assert_child_exit(
        &run_child("before_host_slot", None, Some("stop_vm"), None, false),
        0,
        "before_host_slot_release mismatch",
    );
    for env_val in ["host_slot_release", "before_confirm_host_slot_release"] {
        assert_child_exit(
            &run_child("after_host_slot", None, None, Some(env_val), false),
            after_code,
            &format!("after_host_slot_release match {env_val}"),
        );
    }
    assert_child_exit(
        &run_child("after_host_slot", None, None, Some("stop_vm"), false),
        0,
        "after_host_slot_release mismatch",
    );
}
