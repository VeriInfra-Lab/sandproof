#![forbid(unsafe_code)]

mod cli;

#[cfg(target_os = "linux")]
mod storage;

#[cfg(not(target_os = "linux"))]
fn main() {
    // Exercise the same parser, but never expose another platform backend.
    let _ = cli::parse(std::env::args_os().skip(1));
    eprintln!("sandproof-host requires Linux/KVM");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let command = cli::parse(std::env::args_os().skip(1))?;
    // The original gated child reads its finite job and invokes only the Node
    // worker. It must run before Tokio, NodeHost or any product HostLease exists.
    if let cli::Command::CaptureWorker(digest) = command {
        return sandproof_node::run_capture_worker(&digest);
    }
    run(command)
}

#[cfg(target_os = "linux")]
pub(crate) fn restore_freeze_evidence_enabled() -> bool {
    option_env!("SANDPROOF_RESTORE_FREEZE_EVIDENCE") == Some("1")
}

#[cfg(target_os = "linux")]
#[tokio::main]
async fn run(command: cli::Command) -> Result<(), Box<dyn std::error::Error>> {
    use cli::Command;
    match command {
        Command::Initialize(path) => linux::host_entry::initialize(&path),
        Command::ProvisionBootstrap(path) => linux::host_entry::provision_bootstrap(&path),
        Command::ProvisionCaptureLayout(path) => linux::host_entry::provision_capture_layout(&path),
        Command::Serve(path) => linux::host_entry::serve(&path).await,
        Command::Audit(path) => linux::host_entry::audit(&path),
        Command::ObserveCenter(path) => linux::host_entry::observe_center(&path).await,
        Command::PrewarmTemplate(path) => linux::host_entry::prewarm_template(&path),
        Command::RetireCheckpointCache(config, request) => {
            linux::host_entry::retire_checkpoint_cache(&config, &request).await
        }
        Command::Relay => sandproof_host_service::data_gateway::relay().await,
        Command::RelayBranch(port) => {
            sandproof_host_service::data_gateway::relay_branch(port).await
        }
        Command::ContractVersions => {
            use std::io::Write;
            let mut output = std::io::stdout().lock();
            serde_json::to_writer(
                &mut output,
                &sandproof_protocol::internal::ContractVersions::current(),
            )?;
            writeln!(output)?;
            Ok(())
        }
        Command::RestoreFreezeEvidence => {
            use std::io::Write;
            let mut output = std::io::stdout().lock();
            writeln!(
                output,
                "{{\"enabled\":{}}}",
                restore_freeze_evidence_enabled()
            )?;
            Ok(())
        }
        Command::CaptureWorker(_) => {
            Err("capture worker must execute before the async runtime".into())
        }
    }
}
