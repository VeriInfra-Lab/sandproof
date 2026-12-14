use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::control::ControlClient;
use super::registry::RegisterBranchRequest;
use super::{BranchdServer, DaemonConfig};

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

    let server = BranchdServer::start(DaemonConfig::with_control_socket(sock.clone())).unwrap();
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

    let server = BranchdServer::start(DaemonConfig::with_control_socket(sock.clone())).unwrap();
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
    let server = BranchdServer::start(DaemonConfig::with_control_socket(sock.clone())).unwrap();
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
    let server = BranchdServer::start(DaemonConfig::with_control_socket(sock.clone())).unwrap();
    let mut client = ControlClient::connect(&sock).await.unwrap();

    let proc_root = std::path::PathBuf::from(format!("/proc/{}/root", std::process::id()));
    let branch = client
        .register_branch(RegisterBranchRequest {
            branch_id: "branch-proc-root".into(),
            port: 0,
            bind_host: None,
            root_path: proc_root.clone(),
            keeper_pid: None,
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
    server.shutdown().await;
}

#[tokio::test]
async fn branchd_sdk_251_connect_json_exec_and_proto_rejection() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let sock = tmp.path().join("branchd-sdk251-exec.sock");
    let root = tmp.path().join("branch_root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("msg.txt"), b"sdk-251-exec").unwrap();

    let server = BranchdServer::start(DaemonConfig::with_control_socket(sock.clone())).unwrap();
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
