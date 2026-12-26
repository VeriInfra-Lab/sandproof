//! Branch-scoped workspace promote diff export and apply HTTP handlers.

use std::io::Read as _;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use sandproof_guest_runtime::branch_ns::{BranchPathError, ContainedRoot, RawLeafStat};
use sandproof_protocol::lifecycle::{
    ContentDigest, MAX_PROMOTE_DIFF_BYTES, MAX_PROMOTE_DIFF_ENTRIES, PROMOTE_BODY_BYTES,
    PROMOTE_DIFF_FORMAT_VERSION, PromoteDiffManifest, PromoteDiffOp, PromotePathFlags,
    inspect_promote_diff_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::promote_apply::{
    ApplyDiffRequest, PromoteApplyError, admit_stat_entry,
    apply_verified_manifest_to_contained_root,
};

use super::http_plane::{error_response, json_response, read_bounded_body};
use super::registry::BranchHandle;

const MAX_EXPORT_REQ_BODY: usize = 1024 * 1024;
const MAX_SCAN_DEPTH: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportDiffRequest {
    #[serde(default)]
    paths: Option<Vec<String>>,
    #[serde(default)]
    delete_paths: Option<Vec<String>>,
    #[serde(default)]
    max_bytes: Option<u64>,
    #[serde(default)]
    max_entries: Option<u64>,
}

#[derive(Serialize)]
struct ExportDiffResponse {
    manifest: PromoteDiffManifest,
    diff_digest: ContentDigest,
    diff_bytes: u64,
}

fn stat_export_path(
    root: &ContainedRoot,
    raw_path: &str,
    flags: PromotePathFlags,
) -> Result<RawLeafStat, PromoteApplyError> {
    match root.stat_relative_nofollow(raw_path) {
        Ok(st) => {
            if !st.exists {
                return Err(PromoteApplyError::Branch(BranchPathError::NotFound));
            }
            Ok(st)
        }
        Err(BranchPathError::Traversal | BranchPathError::InvalidPath)
            if flags.is_absolute || flags.has_parent_dir || flags.is_malformed =>
        {
            Ok(RawLeafStat::default())
        }
        Err(err) => Err(PromoteApplyError::from_branch(err)),
    }
}

fn stat_delete_export_path(
    root: &ContainedRoot,
    raw_path: &str,
    flags: PromotePathFlags,
) -> Result<RawLeafStat, PromoteApplyError> {
    match root.stat_relative_nofollow(raw_path) {
        Ok(st) => Ok(st),
        Err(BranchPathError::Traversal | BranchPathError::InvalidPath)
            if flags.is_absolute || flags.has_parent_dir || flags.is_malformed =>
        {
            Ok(RawLeafStat::default())
        }
        Err(err) => Err(PromoteApplyError::from_branch(err)),
    }
}

fn read_export_file_checked(
    root: &ContainedRoot,
    rel_path: &str,
    flags: PromotePathFlags,
    cumulative_bytes: u64,
    max_bytes: u64,
    entry_count: u64,
    max_entries: u64,
) -> Result<(Vec<u8>, u32, u64, u64), PromoteApplyError> {
    let (file, open_stat) = root
        .open_relative_file_nofollow_read(rel_path)
        .map_err(PromoteApplyError::from_branch)?;
    let remaining = max_bytes.saturating_sub(cumulative_bytes);
    let mut buf = Vec::new();
    let mut limited = file.take(remaining.saturating_add(1));
    limited
        .read_to_end(&mut buf)
        .map_err(|e| PromoteApplyError::Branch(BranchPathError::Io(e.kind())))?;
    let entry_bytes = u64::try_from(buf.len()).map_err(|_| PromoteApplyError::QuotaExceeded)?;
    let (next_bytes, next_entries) = admit_stat_entry(
        flags,
        open_stat,
        entry_bytes,
        cumulative_bytes,
        max_bytes,
        entry_count,
        max_entries,
    )?;
    Ok((buf, open_stat.mode & 0o777, next_bytes, next_entries))
}

fn export_single_stat_entry(
    root: &ContainedRoot,
    rel_path: &str,
    stat: RawLeafStat,
    cumulative_bytes: &mut u64,
    entry_count: &mut u64,
    max_bytes: u64,
    max_entries: u64,
) -> Result<PromoteDiffOp, PromoteApplyError> {
    let flags = inspect_promote_diff_path(rel_path);
    if stat.is_symlink || stat.is_hardlink || stat.is_special_device {
        let _ = admit_stat_entry(
            flags,
            stat,
            0,
            *cumulative_bytes,
            max_bytes,
            *entry_count,
            max_entries,
        )?;
        return Err(PromoteApplyError::InvalidPath);
    }
    if stat.is_dir {
        (*cumulative_bytes, *entry_count) = admit_stat_entry(
            flags,
            stat,
            0,
            *cumulative_bytes,
            max_bytes,
            *entry_count,
            max_entries,
        )?;
        return Ok(PromoteDiffOp::CreateDir {
            path: rel_path.to_owned(),
            mode: stat.mode & 0o777,
        });
    }
    let _ = admit_stat_entry(
        flags,
        stat,
        stat.size,
        *cumulative_bytes,
        max_bytes,
        *entry_count,
        max_entries,
    )?;
    let (bytes, mode, next_bytes, next_entries) = read_export_file_checked(
        root,
        rel_path,
        flags,
        *cumulative_bytes,
        max_bytes,
        *entry_count,
        max_entries,
    )?;
    *cumulative_bytes = next_bytes;
    *entry_count = next_entries;
    let sha256: [u8; 32] = Sha256::digest(&bytes).into();
    Ok(PromoteDiffOp::UpsertFile {
        path: rel_path.to_owned(),
        mode,
        sha256,
        bytes,
    })
}

fn export_requested_paths(
    root: &ContainedRoot,
    paths: Vec<String>,
    ops: &mut Vec<PromoteDiffOp>,
    cumulative_bytes: &mut u64,
    entry_count: &mut u64,
    max_bytes: u64,
    max_entries: u64,
) -> Result<(), PromoteApplyError> {
    for raw_path in paths {
        let flags = inspect_promote_diff_path(&raw_path);
        let stat = stat_export_path(root, &raw_path, flags)?;
        let op = export_single_stat_entry(
            root,
            &raw_path,
            stat,
            cumulative_bytes,
            entry_count,
            max_bytes,
            max_entries,
        )?;
        ops.push(op);
    }
    Ok(())
}

fn export_all_root_paths(
    root: &ContainedRoot,
    ops: &mut Vec<PromoteDiffOp>,
    cumulative_bytes: &mut u64,
    entry_count: &mut u64,
    max_bytes: u64,
    max_entries: u64,
) -> Result<(), PromoteApplyError> {
    let max_list = usize::try_from(max_entries)
        .unwrap_or(usize::MAX)
        .saturating_add(1);
    let entries = root
        .scan_root_subtree_nofollow(MAX_SCAN_DEPTH, max_list)
        .map_err(PromoteApplyError::from_branch)?;
    for (rel_path, stat) in entries {
        let op = export_single_stat_entry(
            root,
            &rel_path,
            stat,
            cumulative_bytes,
            entry_count,
            max_bytes,
            max_entries,
        )?;
        ops.push(op);
    }
    Ok(())
}

fn export_delete_paths(
    root: &ContainedRoot,
    delete_paths: Vec<String>,
    ops: &mut Vec<PromoteDiffOp>,
    cumulative_bytes: &mut u64,
    entry_count: &mut u64,
    max_bytes: u64,
    max_entries: u64,
) -> Result<(), PromoteApplyError> {
    for raw_path in delete_paths {
        let flags = inspect_promote_diff_path(&raw_path);
        let stat = stat_delete_export_path(root, &raw_path, flags)?;
        (*cumulative_bytes, *entry_count) = admit_stat_entry(
            flags,
            stat,
            0,
            *cumulative_bytes,
            max_bytes,
            *entry_count,
            max_entries,
        )?;
        ops.push(PromoteDiffOp::DeletePath { path: raw_path });
    }
    Ok(())
}

fn op_sort_key(op: &PromoteDiffOp) -> (u8, &str) {
    match op {
        PromoteDiffOp::CreateDir { path, .. } => (0, path.as_str()),
        PromoteDiffOp::UpsertFile { path, .. } => (1, path.as_str()),
        PromoteDiffOp::DeletePath { path } => (2, path.as_str()),
    }
}

fn export_diff_blocking(
    root: &ContainedRoot,
    req: ExportDiffRequest,
) -> Result<ExportDiffResponse, PromoteApplyError> {
    let max_bytes = req
        .max_bytes
        .unwrap_or(MAX_PROMOTE_DIFF_BYTES)
        .min(MAX_PROMOTE_DIFF_BYTES);
    let max_entries = req
        .max_entries
        .unwrap_or(MAX_PROMOTE_DIFF_ENTRIES)
        .min(MAX_PROMOTE_DIFF_ENTRIES);

    let mut ops = Vec::new();
    let mut cumulative_bytes: u64 = 0;
    let mut entry_count: u64 = 0;

    if let Some(paths) = req.paths {
        export_requested_paths(
            root,
            paths,
            &mut ops,
            &mut cumulative_bytes,
            &mut entry_count,
            max_bytes,
            max_entries,
        )?;
    } else {
        export_all_root_paths(
            root,
            &mut ops,
            &mut cumulative_bytes,
            &mut entry_count,
            max_bytes,
            max_entries,
        )?;
    }

    if let Some(delete_paths) = req.delete_paths {
        export_delete_paths(
            root,
            delete_paths,
            &mut ops,
            &mut cumulative_bytes,
            &mut entry_count,
            max_bytes,
            max_entries,
        )?;
    }

    ops.sort_by(|a, b| op_sort_key(a).cmp(&op_sort_key(b)));
    let manifest = PromoteDiffManifest {
        format_version: PROMOTE_DIFF_FORMAT_VERSION,
        ops,
    };
    let diff_digest = ContentDigest::from_sha256(Sha256::digest(manifest.canonical_bytes()).into());
    let diff_bytes = manifest
        .payload_bytes()
        .ok_or(PromoteApplyError::QuotaExceeded)?;
    Ok(ExportDiffResponse {
        manifest,
        diff_digest,
        diff_bytes,
    })
}

/// Handle `POST /promote/export-diff` scoped strictly to an authenticated active branch.
pub async fn handle_export_diff(branch: &Arc<BranchHandle>, request: Request<Body>) -> Response {
    if !branch.is_active() {
        return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
    }
    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        MAX_EXPORT_REQ_BODY,
        StatusCode::PAYLOAD_TOO_LARGE,
        "export-diff body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let req: ExportDiffRequest = if bytes.is_empty() {
        ExportDiffRequest {
            paths: None,
            delete_paths: None,
            max_bytes: None,
            max_entries: None,
        }
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(parsed) => parsed,
            Err(_) => {
                return error_response(StatusCode::BAD_REQUEST, "invalid export-diff JSON", false);
            }
        }
    };

    let branch_handle = Arc::clone(branch);
    let res = tokio::task::spawn_blocking(move || {
        if !branch_handle.is_active() {
            return Err(PromoteApplyError::Inactive);
        }
        export_diff_blocking(&branch_handle.root, req)
    })
    .await;
    if !branch.is_active() {
        return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
    }
    match res {
        Ok(Ok(resp)) => json_response(StatusCode::OK, &resp),
        Ok(Err(err)) => err.into_response(),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "export-diff worker panicked",
            false,
        ),
    }
}

/// Handle `POST /promote/apply-diff` scoped strictly to an authenticated active branch.
pub async fn handle_apply_diff(branch: &Arc<BranchHandle>, request: Request<Body>) -> Response {
    if !branch.is_active() {
        return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
    }
    let bytes = match read_bounded_body(
        branch,
        request.into_body(),
        PROMOTE_BODY_BYTES,
        StatusCode::PAYLOAD_TOO_LARGE,
        "apply-diff body too large",
    )
    .await
    {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let Ok(req) = serde_json::from_slice::<ApplyDiffRequest>(&bytes) else {
        return error_response(StatusCode::BAD_REQUEST, "invalid apply-diff JSON", false);
    };

    let branch_handle = Arc::clone(branch);
    let res = tokio::task::spawn_blocking(move || {
        apply_verified_manifest_to_contained_root(&branch_handle.root, &req, || {
            branch_handle.is_active()
        })
    })
    .await;

    if !branch.is_active() {
        return error_response(StatusCode::UNAUTHORIZED, "branch inactive", true);
    }
    match res {
        Ok(Ok(resp)) => json_response(StatusCode::OK, &resp),
        Ok(Err(err)) => err.into_response(),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "apply-diff worker panicked",
            false,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::*;
    use crate::branchd::control::ControlClient;
    use crate::branchd::registry::RegisterBranchRequest;
    use crate::branchd::{BranchdServer, DaemonConfig};

    fn current_uid() -> u32 {
        std::fs::metadata("/proc/self").unwrap().uid()
    }

    fn test_daemon_config(sock: std::path::PathBuf) -> DaemonConfig {
        let mut cfg = DaemonConfig::with_control_socket(sock);
        cfg.expected_control_peer_uid = current_uid();
        cfg.require_keeper_pid = false;
        cfg
    }

    async fn http_post_json(
        port: u16,
        path: &str,
        token: Option<&str>,
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut req = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
        if let Some(tok) = token {
            req.push_str("X-Access-Token: ");
            req.push_str(tok);
            req.push_str("\r\n");
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        if !body.is_empty() {
            stream.write_all(body).await.unwrap();
        }
        stream.flush().await.unwrap();

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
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
        (status, raw[split + 4..].to_vec())
    }

    async fn register_branch(
        client: &mut ControlClient,
        branch_id: &str,
        root: std::path::PathBuf,
        token: &str,
    ) -> u16 {
        client
            .register_branch(RegisterBranchRequest {
                branch_id: branch_id.to_owned(),
                port: 0,
                bind_host: None,
                root_path: root,
                keeper_pid: None,
                cgroup_path: None,
                auth_token: token.to_owned(),
                default_user: None,
                default_workdir: None,
                env_vars: None,
            })
            .await
            .unwrap()
            .port
    }

    fn signed_apply_payload(ops: Vec<PromoteDiffOp>) -> Vec<u8> {
        let manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops,
        };
        let digest = ContentDigest::from_sha256(Sha256::digest(manifest.canonical_bytes()).into());
        let diff_bytes = manifest.payload_bytes().unwrap();
        serde_json::to_vec(&serde_json::json!({
            "diff_digest": digest,
            "diff_bytes": diff_bytes,
            "manifest": manifest,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn unauthorized_and_released_branch_return_401() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("branchd-auth.sock");
        let root = tmp.path().join("branch_a");
        std::fs::create_dir_all(&root).unwrap();

        let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
        let mut client = ControlClient::connect_vsock_compat(&sock, 780)
            .await
            .unwrap();
        let port = register_branch(&mut client, "branch-a", root, "tok-a").await;

        assert_eq!(
            http_post_json(port, "/promote/export-diff", None, b"{}")
                .await
                .0,
            401
        );
        assert_eq!(
            http_post_json(port, "/promote/apply-diff", Some("wrong"), b"{}")
                .await
                .0,
            401
        );

        let handle = server.registry().get_handle_for_test("branch-a").unwrap();
        handle.revoke_and_kill_all();

        assert_eq!(
            http_post_json(port, "/promote/export-diff", Some("tok-a"), b"{}")
                .await
                .0,
            401
        );
        assert_eq!(
            http_post_json(port, "/promote/apply-diff", Some("tok-a"), b"{}")
                .await
                .0,
            401
        );

        server.shutdown().await;
    }

    #[tokio::test]
    async fn inactive_unregistered_branch_handlers_return_401_close() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("branchd-unreg-promote.sock");
        let root = tmp.path().join("branch_unreg");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("data.txt"), b"hello").unwrap();

        let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
        let mut client = ControlClient::connect_vsock_compat(&sock, 785)
            .await
            .unwrap();
        let _port = register_branch(&mut client, "branch-unreg", root, "tok-unreg").await;
        let handle = server
            .registry()
            .get_handle_for_test("branch-unreg")
            .unwrap();

        assert!(client.unregister_branch("branch-unreg").await.unwrap());
        assert!(!handle.is_active());

        let export_req = Request::builder()
            .method("POST")
            .uri("/promote/export-diff")
            .header("x-access-token", "tok-unreg")
            .body(Body::from("{}"))
            .unwrap();
        let export_resp = handle_export_diff(&handle, export_req).await;
        assert_eq!(export_resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            export_resp
                .headers()
                .get("connection")
                .and_then(|v| v.to_str().ok()),
            Some("close")
        );

        let apply_payload = signed_apply_payload(vec![PromoteDiffOp::CreateDir {
            path: "blocked".to_owned(),
            mode: 0o755,
        }]);
        let apply_req = Request::builder()
            .method("POST")
            .uri("/promote/apply-diff")
            .header("x-access-token", "tok-unreg")
            .body(Body::from(apply_payload))
            .unwrap();
        let apply_resp = handle_apply_diff(&handle, apply_req).await;
        assert_eq!(apply_resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            apply_resp
                .headers()
                .get("connection")
                .and_then(|v| v.to_str().ok()),
            Some("close")
        );

        server.shutdown().await;
    }

    #[tokio::test]
    async fn export_and_apply_roundtrip_with_create_upsert_delete_and_mode_preservation() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("branchd-roundtrip.sock");
        let root_src = tmp.path().join("src");
        let root_dst = tmp.path().join("dst");
        std::fs::create_dir_all(root_src.join("app/sub")).unwrap();
        std::fs::set_permissions(
            root_src.join("app/sub"),
            std::fs::Permissions::from_mode(0o750),
        )
        .unwrap();
        std::fs::write(root_src.join("app/sub/hello.txt"), b"hello promote").unwrap();
        std::fs::set_permissions(
            root_src.join("app/sub/hello.txt"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();

        std::fs::create_dir_all(root_dst.join("obsolete")).unwrap();
        std::fs::write(root_dst.join("obsolete/old.txt"), b"stale").unwrap();

        let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
        let mut client = ControlClient::connect_vsock_compat(&sock, 781)
            .await
            .unwrap();
        let port_src = register_branch(&mut client, "src", root_src, "tok-src").await;
        let port_dst = register_branch(&mut client, "dst", root_dst.clone(), "tok-dst").await;

        let export_req = serde_json::json!({
            "paths": ["app", "app/sub", "app/sub/hello.txt"],
            "delete_paths": ["obsolete"]
        });
        let (status, export_body) = http_post_json(
            port_src,
            "/promote/export-diff",
            Some("tok-src"),
            serde_json::to_vec(&export_req).unwrap().as_slice(),
        )
        .await;
        assert_eq!(status, 200);

        let exported: serde_json::Value = serde_json::from_slice(&export_body).unwrap();
        assert_eq!(exported["diff_bytes"], 13);
        let ops = exported["manifest"]["ops"].as_array().unwrap();
        assert_eq!(ops.len(), 4);
        assert_eq!(ops[0]["op"], "create_dir");
        assert_eq!(ops[1]["op"], "create_dir");
        assert_eq!(ops[2]["op"], "upsert_file");
        assert_eq!(ops[3]["op"], "delete_path");

        let (apply_status, apply_body) = http_post_json(
            port_dst,
            "/promote/apply-diff",
            Some("tok-dst"),
            &export_body,
        )
        .await;
        assert_eq!(apply_status, 200);
        let applied: serde_json::Value = serde_json::from_slice(&apply_body).unwrap();
        assert_eq!(applied["applied_ops"], 4);
        assert_eq!(applied["applied_bytes"], 13);
        assert_eq!(applied["diff_digest"], exported["diff_digest"]);

        assert!(!root_dst.join("obsolete").exists());
        assert_eq!(
            std::fs::metadata(root_dst.join("app/sub"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        assert_eq!(
            std::fs::read(root_dst.join("app/sub/hello.txt")).unwrap(),
            b"hello promote"
        );
        assert_eq!(
            std::fs::metadata(root_dst.join("app/sub/hello.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );

        server.shutdown().await;
    }

    #[tokio::test]
    async fn rejects_symlink_hardlink_and_parent_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("branchd-sec.sock");
        let root = tmp.path().join("branch");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        std::fs::write(outside.join("secret.txt"), b"secret").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("sym.txt")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir_link")).unwrap();
        std::fs::hard_link(outside.join("secret.txt"), root.join("hard.txt")).unwrap();

        let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
        let mut client = ControlClient::connect_vsock_compat(&sock, 782)
            .await
            .unwrap();
        let port = register_branch(&mut client, "sec", root, "tok-sec").await;

        for query in [
            br#"{"paths":["sym.txt"]}"#.as_slice(),
            br#"{"paths":["dir_link/secret.txt"]}"#.as_slice(),
            br#"{"paths":["hard.txt"]}"#.as_slice(),
        ] {
            assert_eq!(
                http_post_json(port, "/promote/export-diff", Some("tok-sec"), query)
                    .await
                    .0,
                403
            );
        }

        // Applying UpsertFile onto a hardlink or symlink parent rejects (403) WITHOUT truncating outside file.
        for path in ["hard.txt", "dir_link/secret.txt"] {
            let payload = signed_apply_payload(vec![PromoteDiffOp::UpsertFile {
                path: path.to_owned(),
                mode: 0o644,
                sha256: Sha256::digest(b"overwrite").into(),
                bytes: b"overwrite".to_vec(),
            }]);
            assert_eq!(
                http_post_json(port, "/promote/apply-diff", Some("tok-sec"), &payload)
                    .await
                    .0,
                403
            );
            assert_eq!(
                std::fs::read(outside.join("secret.txt")).unwrap(),
                b"secret"
            );
        }

        server.shutdown().await;
    }

    #[tokio::test]
    async fn rejects_traversal_abs_path_and_digest_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("branchd-trav.sock");
        let root = tmp.path().join("branch");
        std::fs::create_dir_all(&root).unwrap();

        let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
        let mut client = ControlClient::connect_vsock_compat(&sock, 784)
            .await
            .unwrap();
        let port = register_branch(&mut client, "trav", root, "tok-trav").await;

        assert_eq!(
            http_post_json(
                port,
                "/promote/export-diff",
                Some("tok-trav"),
                br#"{"paths":["../outside/secret.txt"]}"#,
            )
            .await
            .0,
            403
        );

        let abs_req = signed_apply_payload(vec![PromoteDiffOp::DeletePath {
            path: "/etc/passwd".to_owned(),
        }]);
        assert_eq!(
            http_post_json(port, "/promote/apply-diff", Some("tok-trav"), &abs_req)
                .await
                .0,
            403
        );

        let good_manifest = PromoteDiffManifest {
            format_version: PROMOTE_DIFF_FORMAT_VERSION,
            ops: vec![PromoteDiffOp::CreateDir {
                path: "ok".to_owned(),
                mode: 0o755,
            }],
        };
        let bad_digest_req = serde_json::json!({
            "diff_digest": ContentDigest::from_sha256([0x55; 32]),
            "diff_bytes": 0,
            "manifest": good_manifest,
        });
        assert_eq!(
            http_post_json(
                port,
                "/promote/apply-diff",
                Some("tok-trav"),
                serde_json::to_vec(&bad_digest_req).unwrap().as_slice(),
            )
            .await
            .0,
            400
        );

        server.shutdown().await;
    }

    #[tokio::test]
    async fn rejects_fifo_special_file_quota_setuid_and_entry_digest_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("branchd-edge.sock");
        let root = tmp.path().join("branch");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("big.bin"), b"123456").unwrap();

        let fifo_status = std::process::Command::new("mkfifo")
            .arg(root.join("pipe.fifo"))
            .status()
            .unwrap();
        assert!(fifo_status.success());

        let server = BranchdServer::start(test_daemon_config(sock.clone())).unwrap();
        let mut client = ControlClient::connect_vsock_compat(&sock, 783)
            .await
            .unwrap();
        let port = register_branch(&mut client, "edge", root, "tok-edge").await;

        // FIFO special file rejected on export (400) and apply (400)
        assert_eq!(
            http_post_json(
                port,
                "/promote/export-diff",
                Some("tok-edge"),
                br#"{"paths":["pipe.fifo"]}"#,
            )
            .await
            .0,
            400
        );
        let fifo_apply = signed_apply_payload(vec![PromoteDiffOp::DeletePath {
            path: "pipe.fifo".to_owned(),
        }]);
        assert_eq!(
            http_post_json(port, "/promote/apply-diff", Some("tok-edge"), &fifo_apply)
                .await
                .0,
            400
        );

        // Quota overflow on export (max_bytes and max_entries)
        assert_eq!(
            http_post_json(
                port,
                "/promote/export-diff",
                Some("tok-edge"),
                br#"{"paths":["big.bin"],"max_bytes":5}"#,
            )
            .await
            .0,
            413
        );
        assert_eq!(
            http_post_json(
                port,
                "/promote/export-diff",
                Some("tok-edge"),
                br#"{"paths":["big.bin"],"max_entries":0}"#,
            )
            .await
            .0,
            413
        );

        // Setuid mode rejected (400)
        let setuid_payload = signed_apply_payload(vec![PromoteDiffOp::UpsertFile {
            path: "suid".to_owned(),
            mode: 0o4755,
            sha256: Sha256::digest(b"x").into(),
            bytes: b"x".to_vec(),
        }]);
        assert_eq!(
            http_post_json(
                port,
                "/promote/apply-diff",
                Some("tok-edge"),
                &setuid_payload
            )
            .await
            .0,
            400
        );

        // Per-file SHA-256 mismatch rejected (400)
        let bad_entry_payload = signed_apply_payload(vec![PromoteDiffOp::UpsertFile {
            path: "bad.txt".to_owned(),
            mode: 0o644,
            sha256: [0x11; 32],
            bytes: b"tampered".to_vec(),
        }]);
        assert_eq!(
            http_post_json(
                port,
                "/promote/apply-diff",
                Some("tok-edge"),
                &bad_entry_payload
            )
            .await
            .0,
            400
        );

        server.shutdown().await;
    }
}
