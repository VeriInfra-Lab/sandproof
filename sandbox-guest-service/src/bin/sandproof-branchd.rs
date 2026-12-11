#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    linux_main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("sandproof-branchd requires Linux");
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
struct CliArgs {
    keeper: bool,
    exit_on_stdin_eof: bool,
    control_socket: Option<PathBuf>,
    bind_host: IpAddr,
    worker_threads: usize,
    max_blocking_threads: usize,
    pid_file: Option<PathBuf>,
}

#[cfg(target_os = "linux")]
enum CliAction {
    Run(CliArgs),
    Exit(ExitCode),
}

#[cfg(target_os = "linux")]
fn parse_cli() -> CliAction {
    let mut args = std::env::args().skip(1);
    let mut cfg = CliArgs {
        keeper: false,
        exit_on_stdin_eof: false,
        control_socket: None,
        bind_host: IpAddr::V4(Ipv4Addr::LOCALHOST),
        worker_threads: 2,
        max_blocking_threads: 8,
        pid_file: None,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--keeper" => cfg.keeper = true,
            "--exit-on-stdin-eof" => cfg.exit_on_stdin_eof = true,
            "--control-socket" => {
                let Some(val) = args.next() else {
                    eprintln!("--control-socket requires a path");
                    return CliAction::Exit(ExitCode::from(2));
                };
                cfg.control_socket = Some(PathBuf::from(val));
            }
            "--bind-host" => {
                let Some(val) = args.next() else {
                    eprintln!("--bind-host requires an IP address");
                    return CliAction::Exit(ExitCode::from(2));
                };
                let Ok(ip) = val.parse() else {
                    eprintln!("invalid --bind-host IP: {val}");
                    return CliAction::Exit(ExitCode::from(2));
                };
                cfg.bind_host = ip;
            }
            "--worker-threads" => {
                let Some(val) = args.next() else {
                    eprintln!("--worker-threads requires a count");
                    return CliAction::Exit(ExitCode::from(2));
                };
                let Ok(n) = val.parse::<usize>() else {
                    eprintln!("invalid --worker-threads: {val}");
                    return CliAction::Exit(ExitCode::from(2));
                };
                cfg.worker_threads = n.clamp(1, 32);
            }
            "--max-blocking-threads" => {
                let Some(val) = args.next() else {
                    eprintln!("--max-blocking-threads requires a count");
                    return CliAction::Exit(ExitCode::from(2));
                };
                let Ok(n) = val.parse::<usize>() else {
                    eprintln!("invalid --max-blocking-threads: {val}");
                    return CliAction::Exit(ExitCode::from(2));
                };
                cfg.max_blocking_threads = n.clamp(1, 64);
            }
            "--pid-file" => {
                let Some(val) = args.next() else {
                    eprintln!("--pid-file requires a path");
                    return CliAction::Exit(ExitCode::from(2));
                };
                cfg.pid_file = Some(PathBuf::from(val));
            }
            "--version" | "-V" => {
                println!("sandproof-branchd {}", env!("CARGO_PKG_VERSION"));
                return CliAction::Exit(ExitCode::SUCCESS);
            }
            "--help" | "-h" => {
                eprintln!(
                    "Usage:\n  sandproof-branchd --keeper [--exit-on-stdin-eof]\n  sandproof-branchd --control-socket <path> [--bind-host <ip>] [--worker-threads <n>] [--max-blocking-threads <n>] [--pid-file <path>]"
                );
                return CliAction::Exit(ExitCode::SUCCESS);
            }
            other => {
                eprintln!("unknown argument: {other}");
                return CliAction::Exit(ExitCode::from(2));
            }
        }
    }
    CliAction::Run(cfg)
}

#[cfg(target_os = "linux")]
fn linux_main() -> ExitCode {
    let cfg = match parse_cli() {
        CliAction::Run(cfg) => cfg,
        CliAction::Exit(code) => return code,
    };

    if cfg.keeper {
        return sandproof_guest_runtime::branch_ns::keeper_main(cfg.exit_on_stdin_eof);
    }

    let Some(control_socket) = cfg.control_socket else {
        eprintln!("--control-socket is required unless --keeper is set");
        return ExitCode::from(2);
    };

    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(cfg.worker_threads)
        .max_blocking_threads(cfg.max_blocking_threads)
        .thread_stack_size(512 * 1024)
        .enable_all()
        .build()
    else {
        eprintln!("failed to initialize tokio runtime");
        return ExitCode::FAILURE;
    };

    runtime.block_on(async move {
        let mut config =
            sandproof_guest_service::branchd::DaemonConfig::with_control_socket(control_socket);
        config.bind_host = cfg.bind_host;
        let server = match sandproof_guest_service::branchd::BranchdServer::start(config) {
            Ok(server) => server,
            Err(err) => {
                eprintln!("failed to start sandproof-branchd: {err}");
                return ExitCode::FAILURE;
            }
        };
        if let Some(pid_path) = cfg.pid_file.as_ref() {
            let _ = std::fs::write(pid_path, format!("{}\n", std::process::id()));
        }
        wait_for_shutdown_signal().await;
        server.shutdown().await;
        if let Some(pid_path) = cfg.pid_file.as_ref() {
            let _ = std::fs::remove_file(pid_path);
        }
        ExitCode::SUCCESS
    })
}

#[cfg(target_os = "linux")]
async fn wait_for_shutdown_signal() {
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = async {
            if let Some(ref mut s) = sigterm {
                s.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
    }
}
