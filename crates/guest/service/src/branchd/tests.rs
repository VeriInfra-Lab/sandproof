use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};

use super::control::ControlClient;
use super::registry::RegisterBranchRequest;
use super::{BranchdServer, DaemonConfig};

fn current_uid() -> u32 {
    std::fs::metadata("/proc/self").unwrap().uid()
}

fn test_daemon_config(sock: std::path::PathBuf) -> DaemonConfig {
    let mut cfg = DaemonConfig::with_control_socket(sock);
    cfg.expected_control_peer_uid = current_uid();
    cfg.require_keeper_pid = false;
    cfg
}

async fn http_exchange(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    stream.flush().await.unwrap();

    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("valid HTTP response");
    let head = std::str::from_utf8(&raw[..split]).unwrap();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let raw_body = &raw[split + 4..];
    let is_chunked = head.lines().any(|line| {
        line.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    });
    let body = if is_chunked {
        decode_chunked(raw_body)
    } else {
        raw_body.to_vec()
    };
    (status, body)
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let pos = data.windows(2).position(|w| w == b"\r\n").unwrap();
        let size_str = std::str::from_utf8(&data[..pos])
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .trim();
        let size = usize::from_str_radix(size_str, 16).unwrap();
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    out
}

fn connect_frame(json: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(5 + json.len());
    frame.push(0);
    frame.extend_from_slice(&u32::try_from(json.len()).unwrap().to_be_bytes());
    frame.extend_from_slice(json);
    frame
}

fn decode_connect_frames(mut bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    while bytes.len() >= 5 {
        let flags = bytes[0];
        let len = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]) as usize;
        bytes = &bytes[5..];
        assert!(bytes.len() >= len, "truncated connect frame");
        out.push((flags, bytes[..len].to_vec()));
        bytes = &bytes[len..];
    }
    assert!(bytes.is_empty(), "trailing bytes in connect stream");
    out
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn branchd_files_isolation_and_multipart() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-files.sock");
    let root_a = tmp.path().join("branch_a");
    let root_b = tmp.path().join("branch_b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    std::fs::write(root_b.join("secret.txt"), b"branch-b-only").unwrap();
    std::os::unix::fs::symlink("../../branch_b/secret.txt", root_a.join("escape_link")).unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect_vsock_compat(&sock, 770)
        .await
        .unwrap();
    let health = client.health().await.unwrap();
    assert!(health.ok);
    assert_eq!(health.active_branches, Some(0));

    let branch_a =
        register_test_branch(&mut client, "branch-a", root_a.clone(), "token-alpha-123").await;
    let branch_b = register_test_branch(&mut client, "branch-b", root_b, "token-beta-456").await;
    assert_ne!(branch_a.port, branch_b.port);
    assert_eq!(client.list_branches().await.unwrap().len(), 2);

    assert_eq!(
        http_exchange(branch_a.port, "GET", "/health", &[], b"")
            .await
            .0,
        204
    );
    assert_eq!(
        http_exchange(
            branch_a.port,
            "GET",
            "/files?path=/hello.txt",
            &[("X-Access-Token", "wrong")],
            b""
        )
        .await
        .0,
        401
    );
    assert_eq!(
        http_exchange(
            branch_a.port,
            "GET",
            "/files?path=/hello.txt",
            &[("X-Access-Token", "token-beta-456")],
            b""
        )
        .await
        .0,
        401
    );

    let (status, body) = http_exchange(
        branch_a.port,
        "POST",
        "/files?path=/app/hello.txt",
        &[("X-Access-Token", "token-alpha-123")],
        b"hello-branch-a",
    )
    .await;
    assert_eq!(status, 200);
    let uploaded: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(uploaded[0]["path"], "/app/hello.txt");

    let (status, body) = http_exchange(
        branch_a.port,
        "GET",
        "/files?path=/app/hello.txt",
        &[("X-Access-Token", "token-alpha-123")],
        b"",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, b"hello-branch-a");

    let multipart_body = concat!(
        "--BOUNDARY123\r\n",
        "Content-Disposition: form-data; name=\"file\"; filename=\"/multi/data.txt\"\r\n",
        "Content-Type: application/octet-stream\r\n\r\n",
        "multipart-payload\r\n",
        "--BOUNDARY123--\r\n"
    );
    let (status, _) = http_exchange(
        branch_a.port,
        "POST",
        "/files",
        &[
            ("X-Access-Token", "token-alpha-123"),
            ("Content-Type", "multipart/form-data; boundary=BOUNDARY123"),
        ],
        multipart_body.as_bytes(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        std::fs::read(root_a.join("multi/data.txt")).unwrap(),
        b"multipart-payload"
    );

    assert_eq!(
        http_exchange(
            branch_a.port,
            "GET",
            "/files?path=../branch_b/secret.txt",
            &[("X-Access-Token", "token-alpha-123")],
            b""
        )
        .await
        .0,
        403
    );
    assert_eq!(
        http_exchange(
            branch_a.port,
            "GET",
            "/files?path=/escape_link",
            &[("X-Access-Token", "token-alpha-123")],
            b""
        )
        .await
        .0,
        403
    );
    assert_eq!(
        http_exchange(
            branch_b.port,
            "GET",
            "/files?path=/app/hello.txt",
            &[("X-Access-Token", "token-beta-456")],
            b""
        )
        .await
        .0,
        404
    );

    let (status, body) = http_exchange(
        branch_a.port,
        "POST",
        "/filesystem.Filesystem/ListDir",
        &[
            ("X-Access-Token", "token-alpha-123"),
            ("Content-Type", "application/json"),
        ],
        br#"{"path":"/app","depth":1}"#,
    )
    .await;
    assert_eq!(status, 200);
    let listed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(listed["entries"][0]["path"], "/app/hello.txt");
    server.shutdown().await;
}

#[tokio::test]
async fn branchd_connectrpc_exec_and_revocation() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-exec.sock");
    let root_a = tmp.path().join("branch_a");
    let root_b = tmp.path().join("branch_b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    std::fs::write(root_a.join("msg.txt"), b"hello-branch-a").unwrap();
    std::fs::write(root_b.join("secret.txt"), b"branch-b-only").unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let branch_a = register_test_branch(&mut client, "branch-a", root_a, "token-alpha-123").await;
    let branch_b = register_test_branch(&mut client, "branch-b", root_b, "token-beta-456").await;

    let start_json = br#"{"process":{"cmd":"/bin/sh","args":["-c","cat msg.txt"]},"stdin":false}"#;
    let (status, body) = http_exchange(
        branch_a.port,
        "POST",
        "/process.Process/Start",
        &[
            ("X-Access-Token", "token-alpha-123"),
            ("Content-Type", "application/connect+json"),
            ("Connect-Protocol-Version", "1"),
        ],
        &connect_frame(start_json),
    )
    .await;
    assert_eq!(status, 200);
    let frames = decode_connect_frames(&body);
    assert!(frames.len() >= 3);
    let start_ev: serde_json::Value = serde_json::from_slice(&frames[0].1).unwrap();
    assert!(start_ev["event"]["start"]["pid"].as_u64().unwrap() > 0);
    let mut stdout_collected = Vec::new();
    for (flags, payload) in &frames {
        if *flags == 0 {
            let val: serde_json::Value = serde_json::from_slice(payload).unwrap();
            if let Some(b64) = val["event"]["data"]["stdout"].as_str() {
                use base64::Engine;
                stdout_collected.extend_from_slice(
                    &base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .unwrap(),
                );
            }
        }
    }
    assert_eq!(stdout_collected, b"hello-branch-a");
    assert_eq!(frames.last().unwrap().0, 2);

    // JSON /exec endpoint also runs strictly in Branch A's root
    let (status, body) = http_exchange(
        branch_a.port,
        "POST",
        "/exec",
        &[
            ("X-Access-Token", "token-alpha-123"),
            ("Content-Type", "application/json"),
        ],
        br#"{"cmd":"/bin/cat","args":["msg.txt"]}"#,
    )
    .await;
    assert_eq!(status, 200);
    let exec_res: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(exec_res["exitCode"], 0);
    assert_eq!(exec_res["stdout"], "hello-branch-a");

    // Revoke Branch A -> port closes immediately while Branch B stays up
    assert!(client.unregister_branch("branch-a").await.unwrap());
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        TcpStream::connect(("127.0.0.1", branch_a.port))
            .await
            .is_err()
    );

    let (status, body) = http_exchange(
        branch_b.port,
        "GET",
        "/files?path=/secret.txt",
        &[("X-Access-Token", "token-beta-456")],
        b"",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, b"branch-b-only");
    server.shutdown().await;
}

async fn register_test_branch(
    client: &mut ControlClient,
    id: &str,
    root: std::path::PathBuf,
    token: &str,
) -> super::BranchSummary {
    client
        .register_branch(RegisterBranchRequest {
            branch_id: id.into(),
            port: 0,
            bind_host: None,
            root_path: root,
            keeper_pid: None,
            cgroup_path: None,
            auth_token: token.into(),
            default_user: None,
            default_workdir: None,
            env_vars: None,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn branchd_registers_and_serves_64_branches_concurrently() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-64.sock");
    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();

    let mut branches = Vec::with_capacity(64);
    let start = Instant::now();
    for i in 0..64 {
        let root = tmp.path().join(format!("b-{i}"));
        std::fs::create_dir_all(&root).unwrap();
        let token = format!("tok-{i}-secret");
        let summary = client
            .register_branch(RegisterBranchRequest {
                branch_id: format!("b-{i}"),
                port: 0,
                bind_host: None,
                root_path: root,
                keeper_pid: None,
                cgroup_path: None,
                auth_token: token.clone(),
                default_user: None,
                default_workdir: None,
                env_vars: None,
            })
            .await
            .unwrap();
        branches.push((summary.port, token, i));
    }
    let reg_elapsed = start.elapsed();
    assert!(
        reg_elapsed < Duration::from_millis(500),
        "64-branch registration took {reg_elapsed:?}"
    );

    // Run concurrent writes + reads across all 64 branches
    let mut futs = Vec::with_capacity(64);
    for (port, token, idx) in &branches {
        let port = *port;
        let token = token.clone();
        let idx = *idx;
        futs.push(tokio::spawn(async move {
            let payload = format!("payload-for-branch-{idx}");
            let (st, _) = http_exchange(
                port,
                "POST",
                "/files?path=/id.txt",
                &[("X-Access-Token", &token)],
                payload.as_bytes(),
            )
            .await;
            assert_eq!(st, 200);
            let (st, body) = http_exchange(
                port,
                "GET",
                "/files?path=/id.txt",
                &[("X-Access-Token", &token)],
                b"",
            )
            .await;
            assert_eq!(st, 200);
            assert_eq!(body, payload.as_bytes());
        }));
    }
    for f in futs {
        f.await.unwrap();
    }

    assert_eq!(client.list_branches().await.unwrap().len(), 64);
    server.shutdown().await;
}

#[tokio::test]
async fn branchd_sdk_251_files_and_proc_root() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let sock = tmp.path().join("branchd-sdk251-files.sock");
    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();

    // B5: /proc/<self>/root and /proc/1/root must be rejected fail-closed.
    let self_proc_root = std::path::PathBuf::from(format!("/proc/{}/root", std::process::id()));
    assert!(
        client
            .register_branch(RegisterBranchRequest {
                branch_id: "branch-self-proc-root".into(),
                port: 0,
                bind_host: None,
                root_path: self_proc_root,
                keeper_pid: None,
                cgroup_path: None,
                auth_token: "sdk-251-token".into(),
                default_user: Some("root".into()),
                default_workdir: None,
                env_vars: None,
            })
            .await
            .is_err()
    );
    assert!(
        client
            .register_branch(RegisterBranchRequest {
                branch_id: "branch-init-proc-root".into(),
                port: 0,
                bind_host: None,
                root_path: std::path::PathBuf::from("/proc/1/root"),
                keeper_pid: Some(1),
                cgroup_path: None,
                auth_token: "sdk-251-token".into(),
                default_user: Some("root".into()),
                default_workdir: None,
                env_vars: None,
            })
            .await
            .is_err()
    );

    let mut keeper = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let keeper_pid = keeper.id();
    let proc_root = std::path::PathBuf::from(format!("/proc/{keeper_pid}/root"));
    let branch = client
        .register_branch(RegisterBranchRequest {
            branch_id: "branch-proc-root".into(),
            port: 0,
            bind_host: None,
            root_path: proc_root.clone(),
            keeper_pid: Some(keeper_pid),
            cgroup_path: None,
            auth_token: "sdk-251-token".into(),
            default_user: Some("root".into()),
            default_workdir: None,
            env_vars: None,
        })
        .await
        .unwrap();
    assert_eq!(branch.root_path, proc_root);

    let (status, _) = http_exchange(branch.port, "GET", "/health", &[], b"").await;
    assert_eq!(status, 204);

    let target_file = tmp.path().join("sdk-marker.txt");
    let target_str = target_file.to_str().unwrap();
    let multipart_body = concat!(
        "--SDKBOUND\r\n",
        "Content-Disposition: form-data; name=\"file\"; filename=\"ignored\"\r\n",
        "Content-Type: application/octet-stream\r\n\r\n",
        "sdk-251-content\r\n",
        "--SDKBOUND--\r\n"
    );
    let (status, upload_resp) = http_exchange(
        branch.port,
        "POST",
        &format!("/files?path={target_str}&username=root"),
        &[
            ("X-Access-Token", "sdk-251-token"),
            ("Authorization", "Basic cm9vdDo="),
            ("Content-Type", "multipart/form-data; boundary=SDKBOUND"),
        ],
        multipart_body.as_bytes(),
    )
    .await;
    assert_eq!(status, 200);
    let uploaded: serde_json::Value = serde_json::from_slice(&upload_resp).unwrap();
    assert_eq!(uploaded[0]["path"], target_str);
    assert_eq!(uploaded[0]["type"], "file");

    let (status, body) = http_exchange(
        branch.port,
        "GET",
        &format!("/files?path={target_str}&username=root"),
        &[("X-Access-Token", "sdk-251-token")],
        b"",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, b"sdk-251-content");

    let stat_req = serde_json::to_vec(&serde_json::json!({"path": target_str})).unwrap();
    let (status, stat_body) = http_exchange(
        branch.port,
        "POST",
        "/filesystem.Filesystem/Stat",
        &[
            ("X-Access-Token", "sdk-251-token"),
            ("Content-Type", "application/json"),
            ("Connect-Protocol-Version", "1"),
        ],
        &stat_req,
    )
    .await;
    assert_eq!(status, 200);
    let stat_val: serde_json::Value = serde_json::from_slice(&stat_body).unwrap();
    assert_eq!(stat_val["entry"]["path"], target_str);
    let _ = keeper.kill();
    let _ = keeper.wait();
    server.shutdown().await;
}

#[tokio::test]
async fn branchd_sdk_251_connect_json_exec_and_proto_rejection() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let sock = tmp.path().join("branchd-sdk251-exec.sock");
    let root = tmp.path().join("branch_root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("msg.txt"), b"sdk-251-exec").unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let branch = register_test_branch(&mut client, "branch-exec", root, "sdk-251-token").await;

    let start_json = br#"{"process":{"cmd":"/bin/sh","args":["-c","cat msg.txt"]},"stdin":false}"#;
    let (status, body) = http_exchange(
        branch.port,
        "POST",
        "/process.Process/Start",
        &[
            ("X-Access-Token", "sdk-251-token"),
            ("Authorization", "Basic cm9vdDo="),
            ("Content-Type", "application/connect+json"),
            ("Connect-Protocol-Version", "1"),
            ("Keepalive-Ping-Interval", "50"),
        ],
        &connect_frame(start_json),
    )
    .await;
    assert_eq!(status, 200);
    let frames = decode_connect_frames(&body);
    let mut stdout_collected = Vec::new();
    for (flags, payload) in &frames {
        if *flags == 0 {
            let val: serde_json::Value = serde_json::from_slice(payload).unwrap();
            if let Some(b64) = val["event"]["data"]["stdout"].as_str() {
                use base64::Engine;
                stdout_collected.extend_from_slice(
                    &base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .unwrap(),
                );
            }
        }
    }
    assert_eq!(stdout_collected, b"sdk-251-exec");

    let (status, _) = http_exchange(
        branch.port,
        "POST",
        "/process.Process/Start",
        &[
            ("X-Access-Token", "sdk-251-token"),
            ("Content-Type", "application/connect+proto"),
        ],
        &connect_frame(b"\x0a\x00"),
    )
    .await;
    assert_eq!(status, 415);

    server.shutdown().await;
}

fn prod_register_request(
    branch_id: &str,
    bind_host: Option<std::net::IpAddr>,
    root_path: std::path::PathBuf,
    keeper_pid: Option<u32>,
) -> RegisterBranchRequest {
    RegisterBranchRequest {
        branch_id: branch_id.into(),
        port: 0,
        bind_host,
        root_path,
        keeper_pid,
        cgroup_path: None,
        auth_token: "prod-token-123".into(),
        default_user: None,
        default_workdir: None,
        env_vars: None,
    }
}

#[tokio::test]
async fn c5_control_socket_0600_peer_cred_concurrency_and_prod_policy() {
    let tmp = tempfile::tempdir().unwrap();
    let nested_dir = tmp.path().join("restricted_dir");
    let sock = nested_dir.join("branchd-perm.sock");
    let mut cfg = DaemonConfig::with_control_socket(sock.clone());
    cfg.expected_control_peer_uid = current_uid();

    let server = BranchdServer::start(cfg).unwrap();
    let dir_mode = std::fs::metadata(&nested_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "control socket parent dir must be 0700");
    let sock_mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(sock_mode, 0o600, "control socket must be 0600");

    // Production policy (require_keeper_pid = true) forbids keeper_pid: None, non-loopback bind,
    // "."/".." branch_ids, and keeper_pid > i32::MAX.
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let branch_root = tmp.path().join("b_prod");
    std::fs::create_dir_all(&branch_root).unwrap();
    let no_keeper_err = client
        .register_branch(prod_register_request(
            "prod-no-keeper",
            None,
            branch_root.clone(),
            None,
        ))
        .await
        .unwrap_err();
    assert!(
        no_keeper_err.to_string().contains("keeper_pid"),
        "unexpected error: {no_keeper_err}"
    );

    let mut keeper = std::process::Command::new("sleep")
        .arg("10")
        .spawn()
        .unwrap();
    let non_loopback_err = client
        .register_branch(prod_register_request(
            "prod-nonloopback",
            Some(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)),
            branch_root.clone(),
            Some(keeper.id()),
        ))
        .await
        .unwrap_err();
    assert!(
        non_loopback_err.to_string().contains("loopback"),
        "unexpected error: {non_loopback_err}"
    );

    for bad_id in [".", ".."] {
        let err = client
            .register_branch(prod_register_request(
                bad_id,
                None,
                branch_root.clone(),
                Some(keeper.id()),
            ))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("branch_id"));
    }

    let overflow_pid_err = client
        .register_branch(prod_register_request(
            "prod-overflow-pid",
            None,
            branch_root,
            Some(u32::MAX),
        ))
        .await
        .unwrap_err();
    assert!(overflow_pid_err.to_string().contains("keeper_pid"));

    // Concurrency cap: hold 16 connections open (including `client`), 17th is dropped
    let mut held = Vec::new();
    for _ in 0..15 {
        held.push(UnixStream::connect(&sock).await.unwrap());
    }
    let mut extra = ControlClient::connect(&sock).await.unwrap();
    assert!(
        extra.health().await.is_err(),
        "17th concurrent control connection must be dropped"
    );
    drop(held);
    let _ = keeper.kill();
    let _ = keeper.wait();
    server.shutdown().await;

    // Non-matching peer UID is rejected
    let mismatch_sock = tmp.path().join("mismatch.sock");
    let mut mismatch_cfg = DaemonConfig::with_control_socket(mismatch_sock.clone());
    mismatch_cfg.expected_control_peer_uid = current_uid().saturating_add(1);
    let mismatch_server = BranchdServer::start(mismatch_cfg).unwrap();
    let mut rejected_client = ControlClient::connect(&mismatch_sock).await.unwrap();
    assert!(
        rejected_client.health().await.is_err(),
        "peer with non-matching UID must be rejected"
    );
    mismatch_server.shutdown().await;

    // Non-loopback DaemonConfig bind_host is rejected at startup
    let mut bad_bind = DaemonConfig::with_control_socket(tmp.path().join("bad-bind.sock"));
    bad_bind.bind_host = std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
    assert!(
        BranchdServer::start(bad_bind).is_err(),
        "non-loopback bind_host must be rejected"
    );
}

#[tokio::test]
async fn c4_branchd_keeper_exit_fails_closed_on_exec() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-keeper.sock");
    let root = tmp.path().join("branch_keeper");
    std::fs::create_dir_all(&root).unwrap();

    let mut cfg = DaemonConfig::with_control_socket(sock.clone());
    cfg.expected_control_peer_uid = current_uid();
    let server = BranchdServer::start(cfg).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();

    let mut keeper = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let keeper_pid = keeper.id();
    let branch = client
        .register_branch(RegisterBranchRequest {
            branch_id: "branch-keeper".into(),
            port: 0,
            bind_host: None,
            root_path: root,
            keeper_pid: Some(keeper_pid),
            cgroup_path: None,
            auth_token: "tok-keeper".into(),
            default_user: None,
            default_workdir: None,
            env_vars: None,
        })
        .await
        .unwrap();

    // Kill and reap keeper process; subsequent /exec must fail closed (400 invalid path, not spawn nsenter)
    let _ = keeper.kill();
    let _ = keeper.wait();

    let (status, body) = http_exchange(
        branch.port,
        "POST",
        "/exec",
        &[
            ("X-Access-Token", "tok-keeper"),
            ("Content-Type", "application/json"),
        ],
        br#"{"cmd":"/bin/true"}"#,
    )
    .await;
    assert_eq!(
        status,
        400,
        "dead keeper must fail closed with 400 InvalidRoot, body={}",
        String::from_utf8_lossy(&body)
    );
    server.shutdown().await;
}

#[tokio::test]
async fn h13_missing_passwd_and_unknown_user_fail_closed_not_root() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-passwd.sock");
    let root_no_keeper = tmp.path().join("branch_no_passwd");
    let root_with_keeper = tmp.path().join("branch_keeper_no_passwd");
    std::fs::create_dir_all(&root_no_keeper).unwrap();
    std::fs::create_dir_all(&root_with_keeper).unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let branch =
        register_test_branch(&mut client, "branch-nopasswd", root_no_keeper, "tok-123").await;

    // 1. Authorization: Basic dW5rbm93bjo= ("unknown:") with keeper_pid = None must fail closed
    let (status, _) = http_exchange(
        branch.port,
        "POST",
        "/exec",
        &[
            ("X-Access-Token", "tok-123"),
            ("Authorization", "Basic dW5rbm93bjo="),
            ("Content-Type", "application/json"),
        ],
        br#"{"cmd":"/usr/bin/id","args":["-u"]}"#,
    )
    .await;
    assert_eq!(status, 403);

    // 2. default_user = "alice" via /init with keeper_pid = None must also fail closed
    let (init_status, _) = http_exchange(
        branch.port,
        "POST",
        "/init",
        &[("Content-Type", "application/json")],
        br#"{"accessToken":"tok-123","defaultUser":"alice"}"#,
    )
    .await;
    assert_eq!(init_status, 204);
    let (status, _) = http_exchange(
        branch.port,
        "POST",
        "/exec",
        &[
            ("X-Access-Token", "tok-123"),
            ("Content-Type", "application/json"),
        ],
        br#"{"cmd":"/bin/true"}"#,
    )
    .await;
    assert_eq!(status, 403);

    // 3. With a live keeper_pid, missing /etc/passwd or unknown user must fail closed (400), never UID 0
    let mut keeper = std::process::Command::new("sleep")
        .arg("10")
        .spawn()
        .unwrap();
    let keeper_branch = client
        .register_branch(RegisterBranchRequest {
            branch_id: "branch-keeper-passwd".into(),
            port: 0,
            bind_host: None,
            root_path: root_with_keeper.clone(),
            keeper_pid: Some(keeper.id()),
            cgroup_path: None,
            auth_token: "tok-k-123".into(),
            default_user: Some("alice".into()),
            default_workdir: None,
            env_vars: None,
        })
        .await
        .unwrap();
    let (status, _) = http_exchange(
        keeper_branch.port,
        "POST",
        "/exec",
        &[
            ("X-Access-Token", "tok-k-123"),
            ("Content-Type", "application/json"),
        ],
        br#"{"cmd":"/bin/true"}"#,
    )
    .await;
    assert_eq!(status, 400);

    // Populate /etc/passwd without alice -> still fails closed (400)
    std::fs::create_dir_all(root_with_keeper.join("etc")).unwrap();
    std::fs::write(
        root_with_keeper.join("etc/passwd"),
        b"root:x:0:0:root:/root:/bin/sh\nbob:x:1000:1000:bob:/home/bob:/bin/sh\n",
    )
    .unwrap();
    let (status, _) = http_exchange(
        keeper_branch.port,
        "POST",
        "/exec",
        &[
            ("X-Access-Token", "tok-k-123"),
            ("Content-Type", "application/json"),
        ],
        br#"{"cmd":"/bin/true"}"#,
    )
    .await;
    assert_eq!(status, 400);

    let _ = keeper.kill();
    let _ = keeper.wait();
    server.shutdown().await;
}

#[tokio::test]
async fn h13_unary_exec_output_cap_timeout_and_tracking() {
    use sandproof_guest_runtime::protocol::{ProcessConfig, StartRequest};

    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-unary.sock");
    let root = tmp.path().join("branch_unary");
    std::fs::create_dir_all(&root).unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let branch = register_test_branch(&mut client, "branch-unary", root, "tok-unary").await;

    let handle = server
        .registry()
        .get_handle_for_test("branch-unary")
        .unwrap();

    let flood_req = StartRequest {
        process: Some(ProcessConfig {
            cmd: "/bin/sh".into(),
            args: vec!["-c".into(), "head -c 65536 /dev/zero | tr '\\0' 'A'".into()],
            envs: std::collections::BTreeMap::new(),
            cwd: None,
        }),
        pty: None,
        tag: None,
        stdin: Some(false),
    };
    let flood_resp = super::http_plane::run_unary_exec_with_limits_for_test(
        &handle,
        &flood_req,
        None,
        4096,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        flood_resp.status(),
        axum::http::StatusCode::PAYLOAD_TOO_LARGE
    );
    assert!(handle.commands.lock().unwrap().is_empty());

    let slow_req = StartRequest {
        process: Some(ProcessConfig {
            cmd: "sleep".into(),
            args: vec!["30".into()],
            envs: std::collections::BTreeMap::new(),
            cwd: None,
        }),
        pty: None,
        tag: None,
        stdin: Some(false),
    };
    let timeout_resp = super::http_plane::run_unary_exec_with_limits_for_test(
        &handle,
        &slow_req,
        None,
        64 * 1024,
        Duration::from_millis(120),
    )
    .await;
    assert_eq!(
        timeout_resp.status(),
        axum::http::StatusCode::GATEWAY_TIMEOUT
    );
    assert!(handle.commands.lock().unwrap().is_empty());

    // Unary /exec must be tracked in branch.commands while running and killed on unregister
    let port = branch.port;
    let unary_task = tokio::spawn(async move {
        http_exchange(
            port,
            "POST",
            "/exec",
            &[
                ("X-Access-Token", "tok-unary"),
                ("Content-Type", "application/json"),
            ],
            br#"{"cmd":"sleep","args":["20"]}"#,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (list_st, list_body) = http_exchange(
        branch.port,
        "POST",
        "/process.Process/List",
        &[
            ("X-Access-Token", "tok-unary"),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(list_st, 200);
    let list_val: serde_json::Value = serde_json::from_slice(&list_body).unwrap();
    assert_eq!(
        list_val["processes"].as_array().map(Vec::len),
        Some(1),
        "unary /exec must be tracked in Process/List: {list_val}"
    );

    assert!(client.unregister_branch("branch-unary").await.unwrap());
    let (exec_status, _) = tokio::time::timeout(Duration::from_secs(2), unary_task)
        .await
        .expect("unary /exec hung after unregister")
        .unwrap();
    assert_eq!(exec_status, 401);
    server.shutdown().await;
}

#[tokio::test]
async fn h13_unregister_aborts_stream_and_kills_process_group() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-abort.sock");
    let root_a = tmp.path().join("branch_abort");
    let root_b = tmp.path().join("branch_other");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let branch_a =
        register_test_branch(&mut client, "branch-abort", root_a.clone(), "tok-abort").await;
    let branch_b = register_test_branch(&mut client, "branch-other", root_b, "tok-other").await;

    // Spawn a shell that records its background grandchild PID and waits on it
    let pid_file = root_a.join("grandchild.pid");
    let script = "sleep 30 & echo $! > grandchild.pid; wait";
    let start_json = serde_json::to_vec(&serde_json::json!({
        "process": { "cmd": "/bin/sh", "args": ["-c", script] },
        "stdin": false
    }))
    .unwrap();

    let port = branch_a.port;
    let stream_task = tokio::spawn(async move {
        http_exchange(
            port,
            "POST",
            "/process.Process/Start",
            &[
                ("X-Access-Token", "tok-abort"),
                ("Content-Type", "application/connect+json"),
                ("Connect-Protocol-Version", "1"),
            ],
            &connect_frame(&start_json),
        )
        .await
    });

    // Wait until grandchild.pid is written
    for _ in 0..40 {
        if pid_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let grandchild_pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    // Branch B cannot signal Branch A's tracked PID (cross-branch signal isolation)
    let (list_st, list_body) = http_exchange(
        branch_a.port,
        "POST",
        "/process.Process/List",
        &[
            ("X-Access-Token", "tok-abort"),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(list_st, 200);
    let list_val: serde_json::Value = serde_json::from_slice(&list_body).unwrap();
    let tracked_pid = list_val["processes"][0]["pid"].as_u64().unwrap();
    let (cross_sig_st, _) = http_exchange(
        branch_b.port,
        "POST",
        "/process.Process/SendSignal",
        &[
            ("X-Access-Token", "tok-other"),
            ("Content-Type", "application/json"),
        ],
        serde_json::to_vec(&serde_json::json!({
            "process": { "pid": tracked_pid },
            "signal": "SIGNAL_SIGKILL"
        }))
        .unwrap()
        .as_slice(),
    )
    .await;
    assert_eq!(cross_sig_st, 404);

    assert!(client.unregister_branch("branch-abort").await.unwrap());
    let res = tokio::time::timeout(Duration::from_secs(2), stream_task).await;
    assert!(
        res.is_ok(),
        "streaming connection hung after unregister_branch instead of aborting"
    );

    // Verify grandchild process in the process group was also killed (not orphaned!)
    tokio::time::sleep(Duration::from_millis(50)).await;
    let proc_stat = std::fs::read_to_string(format!("/proc/{grandchild_pid}/stat"));
    let still_alive = proc_stat.is_ok_and(|s| !s.contains(") Z ") && !s.contains(") X "));
    assert!(
        !still_alive,
        "grandchild pid {grandchild_pid} survived process-group SIGKILL"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn m9_inactive_branch_init_and_signal_propagate_close_true() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-m9.sock");
    let root = tmp.path().join("branch_m9");
    std::fs::create_dir_all(&root).unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let _ = register_test_branch(&mut client, "branch-m9", root, "tok-m9").await;
    let handle = server.registry().get_handle_for_test("branch-m9").unwrap();

    handle.revoke_and_kill_all();

    let init_req = axum::http::Request::builder()
        .method("POST")
        .uri("/init")
        .body(axum::body::Body::from(r#"{"accessToken":"tok-m9"}"#))
        .unwrap();
    let init_resp = super::http_plane::handle(std::sync::Arc::clone(&handle), init_req).await;
    assert_eq!(init_resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    assert_eq!(
        init_resp
            .headers()
            .get("connection")
            .and_then(|v| v.to_str().ok()),
        Some("close")
    );

    let sig_req = axum::http::Request::builder()
        .method("POST")
        .uri("/process.Process/SendSignal")
        .header("x-access-token", "tok-m9")
        .body(axum::body::Body::from(
            r#"{"process":{"pid":999999},"signal":"SIGNAL_SIGTERM"}"#,
        ))
        .unwrap();
    let sig_resp = super::http_plane::handle_process_signal_for_test(&handle, sig_req).await;
    assert_eq!(sig_resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    assert_eq!(
        sig_resp
            .headers()
            .get("connection")
            .and_then(|v| v.to_str().ok()),
        Some("close")
    );

    server.shutdown().await;
}

#[test]
fn b5_registry_rejects_mismatched_or_missing_keeper_pid_for_proc_root() {
    use super::registry::validate_proc_root_binding;
    use std::path::Path;

    assert!(validate_proc_root_binding(Path::new("/proc/4242/root"), None).is_err());
    assert!(validate_proc_root_binding(Path::new("/proc/4242/root"), Some(9999)).is_err());
    assert!(validate_proc_root_binding(Path::new("/proc/4242/root/"), Some(9999)).is_err());
    assert!(validate_proc_root_binding(Path::new("/proc/4242/root"), Some(4242)).is_ok());
    assert!(validate_proc_root_binding(Path::new("/proc/4242/root/"), Some(4242)).is_ok());
    assert!(validate_proc_root_binding(Path::new("/var/lib/branch"), None).is_ok());
}

#[tokio::test]
async fn b5_inactive_branch_rejected_by_all_file_and_process_handlers() {
    use axum::http::StatusCode;
    use sandproof_guest_runtime::protocol::{ProcessConfig, StartRequest};

    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-b5-inactive.sock");
    let root = tmp.path().join("branch_b5");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("secret.txt"), b"top-secret").unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let _ = register_test_branch(&mut client, "branch-b5", root, "tok-b5").await;
    let handle = server.registry().get_handle_for_test("branch-b5").unwrap();
    handle.revoke_and_kill_all();

    let dl_req = axum::http::Request::builder()
        .method("GET")
        .uri("/files?path=/secret.txt")
        .header("x-access-token", "tok-b5")
        .body(axum::body::Body::empty())
        .unwrap();
    let dl_resp = super::http_plane::handle_file_download_for_test(&handle, dl_req).await;
    assert_eq!(dl_resp.status(), StatusCode::UNAUTHORIZED);

    let ul_req = axum::http::Request::builder()
        .method("POST")
        .uri("/files?path=/pwn.txt")
        .header("x-access-token", "tok-b5")
        .body(axum::body::Body::from("pwn"))
        .unwrap();
    let ul_resp = super::http_plane::handle_file_upload_for_test(&handle, ul_req).await;
    assert_eq!(ul_resp.status(), StatusCode::UNAUTHORIZED);

    let fs_req = axum::http::Request::builder()
        .method("POST")
        .uri("/filesystem.Filesystem/Stat")
        .header("x-access-token", "tok-b5")
        .body(axum::body::Body::from(r#"{"path":"/secret.txt"}"#))
        .unwrap();
    let fs_resp = super::http_plane::handle_filesystem_rpc_for_test(
        &handle,
        "/filesystem.Filesystem/Stat",
        fs_req,
    )
    .await;
    assert_eq!(fs_resp.status(), StatusCode::UNAUTHORIZED);

    let list_req = axum::http::Request::builder()
        .method("POST")
        .uri("/process.Process/List")
        .header("x-access-token", "tok-b5")
        .body(axum::body::Body::from("{}"))
        .unwrap();
    let list_resp = super::http_plane::handle_process_list_for_test(&handle, list_req).await;
    assert_eq!(list_resp.status(), StatusCode::UNAUTHORIZED);

    let start_req = StartRequest {
        process: Some(ProcessConfig {
            cmd: "/bin/true".into(),
            args: vec![],
            envs: std::collections::BTreeMap::new(),
            cwd: None,
        }),
        pty: None,
        tag: None,
        stdin: Some(false),
    };
    let exec_resp = super::http_plane::run_unary_exec_with_limits_for_test(
        &handle,
        &start_req,
        None,
        4096,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(exec_resp.status(), StatusCode::UNAUTHORIZED);

    server.shutdown().await;
}

#[tokio::test]
async fn h2_inactive_process_start_and_json_exec_return_401_close() {
    use axum::http::StatusCode;

    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("branchd-h2-proc-inactive.sock");
    let root = tmp.path().join("branch_h2_proc");
    std::fs::create_dir_all(&root).unwrap();

    let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();
    let _ = register_test_branch(&mut client, "branch-h2-proc", root, "tok-h2-proc").await;
    let handle = server
        .registry()
        .get_handle_for_test("branch-h2-proc")
        .unwrap();
    handle.revoke_and_kill_all();

    let start_http_req = axum::http::Request::builder()
        .method("POST")
        .uri("/process.Process/Start")
        .header("x-access-token", "tok-h2-proc")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(r#"{"process":{"cmd":"/bin/true"}}"#))
        .unwrap();
    let start_resp =
        super::http_plane::handle_process_start_for_test(&handle, start_http_req, None).await;
    assert_eq!(start_resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        start_resp
            .headers()
            .get("connection")
            .and_then(|v| v.to_str().ok()),
        Some("close")
    );

    let json_exec_req = axum::http::Request::builder()
        .method("POST")
        .uri("/exec")
        .header("x-access-token", "tok-h2-proc")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(r#"{"cmd":"/bin/true"}"#))
        .unwrap();
    let json_exec_resp =
        super::http_plane::handle_json_exec_for_test(&handle, json_exec_req, None).await;
    assert_eq!(json_exec_resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        json_exec_resp
            .headers()
            .get("connection")
            .and_then(|v| v.to_str().ok()),
        Some("close")
    );

    server.shutdown().await;
}
