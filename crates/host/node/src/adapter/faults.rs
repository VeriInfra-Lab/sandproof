//! Existing deterministic fault boundaries, absent from ordinary deployment releases.
use crate::HostObservation;
use sandbox_controller_core as core;
use sandproof_controller_service::WorkerTransportError;
use sandproof_protocol::{WorkAction, WorkOutcome, WorkReceipt};
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

mod restore_gate;
pub(crate) use restore_gate::RestoreActivationGate;
mod capture_cancel;
pub(super) use capture_cancel::CaptureCancelGate;
mod capture_copy;
pub(crate) use capture_copy::CaptureCopyGate;
mod material_retirement;
pub(super) use material_retirement::after_material_delete;

#[cfg(debug_assertions)]
fn matches_command_target(target: &str, command: &core::Command) -> bool {
    match command {
        core::Command::InstallFence {
            terminal: false, ..
        } => matches!(target, "open_fence" | "install_fence"),
        core::Command::InstallFence { terminal: true, .. } => {
            matches!(target, "terminal_fence" | "install_fence")
        }
        core::Command::PrepareVm { .. } => target == "prepare_vm",
        core::Command::ConfigureNetwork { .. } => target == "configure_network",
        core::Command::ActivateVm { .. } => target == "activate_vm",
        core::Command::FreezeVm { .. } => target == "freeze_vm",
        core::Command::ApplyFilePolicy { .. } => target == "apply_file_policy",
        core::Command::SealSnapshot { .. } => target == "seal_snapshot",
        core::Command::CommitSnapshot { .. } => target == "commit_snapshot",
        core::Command::StopVm { .. } => target == "stop_vm",
        core::Command::AbortPrepare { .. } => target == "abort_prepare",
        core::Command::CleanupVm { .. } => target == "cleanup_vm",
        core::Command::CleanupSlot { .. } => target == "cleanup_slot",
    }
}

pub(super) fn before_execute(action: &WorkAction<core::EffectId>) {
    // Debug-only deterministic crash after the outbox dispatch claim,
    // before any host side effect. Recovery must not assume the
    // action was either executed or safely retryable.
    #[cfg(debug_assertions)]
    {
        if let Ok(target) = std::env::var("SANDPROOF_TEST_EXIT_BEFORE_HOST_ACTION")
            && matches_command_target(&target, action.command.command())
        {
            std::process::exit(87);
        }
    }
    // Test-only, one-shot synchronization point after the durable
    // revocation/fence and before the physical stop. It lets a second
    // HTTP kill arrive while the first owns the lifecycle lock.
    #[cfg(debug_assertions)]
    if matches!(action.command.command(), core::Command::StopVm { .. })
        && let Some(path) = std::env::var_os("SANDPROOF_TEST_STOP_GATE")
    {
        use std::io::Read;
        use std::os::unix::net::UnixListener;
        let path = PathBuf::from(path);
        let parent = path.parent().expect("stop gate must have a parent");
        let metadata = fs::metadata(parent).expect("stop gate parent missing");
        assert_eq!(metadata.uid(), 0, "stop gate parent must be root owned");
        assert_eq!(
            metadata.mode() & 0o077,
            0,
            "stop gate parent must be private"
        );
        let listener = UnixListener::bind(&path).expect("bind stop gate");
        let (mut peer, _) = listener.accept().expect("accept stop gate");
        let mut release = [0_u8; 1];
        peer.read_exact(&mut release)
            .expect("read stop gate release");
        assert_eq!(release, [b'g']);
        drop(listener);
        fs::remove_file(path).expect("remove stop gate");
    }
}

pub(super) fn after_execute(
    action: &WorkAction<core::EffectId>,
    result: &Result<WorkReceipt<HostObservation>, WorkerTransportError>,
) {
    // The integration test exits the *whole service* after a real
    // host result but before the journal records its receipt. Ordinary release
    // binaries omit it; the fixed controlled CI build enables debug assertions.
    #[cfg(debug_assertions)]
    if result
        .as_ref()
        .is_ok_and(|receipt| matches!(receipt.outcome, WorkOutcome::ObservedSuccess(_)))
        && let Ok(target) = std::env::var("SANDPROOF_TEST_EXIT_AFTER_HOST_ACTION")
        && matches_command_target(&target, action.command.command())
    {
        std::process::exit(86);
    }
}

pub(super) fn before_host_slot_release() {
    #[cfg(debug_assertions)]
    if let Ok(target) = std::env::var("SANDPROOF_TEST_EXIT_BEFORE_HOST_ACTION")
        && matches!(
            target.as_str(),
            "host_slot_release" | "after_begin_host_slot_release"
        )
    {
        std::process::exit(87);
    }
}

pub(super) fn after_host_slot_release() {
    #[cfg(debug_assertions)]
    if let Ok(target) = std::env::var("SANDPROOF_TEST_EXIT_AFTER_HOST_ACTION")
        && matches!(
            target.as_str(),
            "host_slot_release" | "before_confirm_host_slot_release"
        )
    {
        std::process::exit(86);
    }
}

pub(super) fn refuse_reclaim(action: &WorkAction<core::EffectId>, variable: &str) -> bool {
    std::env::var(variable)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        == Some(action.command.command().sandbox().0)
}

#[cfg(debug_assertions)]
pub(crate) fn hit_promote_stage(stage: &str) {
    if matches!(
        stage,
        "after_promote_pin_winner" | "mid_promote_mode1_apply" | "after_promote_mode1_commit"
    ) && std::env::var("SANDPROOF_TEST_EXIT_PROMOTE_STAGE")
        .ok()
        .as_deref()
        == Some(stage)
    {
        std::process::exit(86);
    }
}

#[cfg(debug_assertions)]
pub(crate) fn hit_prewarm_stage(stage: &str) {
    if matches!(stage, "after_netns_create" | "after_meta_ready")
        && std::env::var("SANDPROOF_TEST_EXIT_PREWARM_STAGE")
            .ok()
            .as_deref()
            == Some(stage)
    {
        std::process::exit(86);
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::{hit_prewarm_stage, hit_promote_stage};

    #[test]
    fn promote_stage_exit_child() {
        if std::env::var("SANDPROOF_TEST_RUN_PROMOTE_CHILD").as_deref() == Ok("1") {
            let stage = std::env::var("SANDPROOF_TEST_EXIT_PROMOTE_STAGE").unwrap_or_default();
            hit_promote_stage(&stage);
            panic!("expected hit_promote_stage({stage}) to exit with 86");
        }
    }

    #[test]
    fn promote_fault_stages_exit_with_86_in_subprocess() {
        let exe = std::env::current_exe().expect("current_exe");
        let child_test = "adapter::faults::tests::promote_stage_exit_child";
        for stage in [
            "after_promote_pin_winner",
            "mid_promote_mode1_apply",
            "after_promote_mode1_commit",
        ] {
            let status = std::process::Command::new(&exe)
                .args(["--exact", child_test, "--nocapture"])
                .env("SANDPROOF_TEST_RUN_PROMOTE_CHILD", "1")
                .env("SANDPROOF_TEST_EXIT_PROMOTE_STAGE", stage)
                .status()
                .expect("spawn child test process");
            assert_eq!(
                status.code(),
                Some(86),
                "expected exit code 86 for promote fault stage {stage}"
            );
        }
    }

    #[test]
    fn prewarm_stage_exit_child() {
        if std::env::var("SANDPROOF_TEST_RUN_PREWARM_CHILD").as_deref() == Ok("1") {
            let stage = std::env::var("SANDPROOF_TEST_EXIT_PREWARM_STAGE").unwrap_or_default();
            hit_prewarm_stage(&stage);
            panic!("expected hit_prewarm_stage({stage}) to exit with 86");
        }
    }

    #[test]
    fn prewarm_fault_stages_exit_with_86_in_subprocess() {
        let exe = std::env::current_exe().expect("current_exe");
        let child_test = "adapter::faults::tests::prewarm_stage_exit_child";
        for stage in ["after_netns_create", "after_meta_ready"] {
            let status = std::process::Command::new(&exe)
                .args(["--exact", child_test, "--nocapture"])
                .env("SANDPROOF_TEST_RUN_PREWARM_CHILD", "1")
                .env("SANDPROOF_TEST_EXIT_PREWARM_STAGE", stage)
                .status()
                .expect("spawn child test process");
            assert_eq!(
                status.code(),
                Some(86),
                "expected exit code 86 for prewarm fault stage {stage}"
            );
        }
    }
}
