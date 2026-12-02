use super::remaining;
use base64::{Engine, engine::general_purpose::STANDARD};
use rustix::fs::{Mode, OFlags, fstat, open, openat};
use sandproof_node::NativeBranchControl;
use sandproof_protocol::lifecycle::ContentDigest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Write,
    path::Path,
    time::{Duration, Instant},
};

fn restore_observation(
    guest: &NativeBranchControl,
    plan: &Value,
    operation: &str,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let timeout = remaining(deadline).ok()?.min(Duration::from_secs(1));
    let request =
        serde_json::to_vec(&json!({"version": 1, "operation": operation, "plan": plan})).ok()?;
    guest.exchange_checkpoint(&request, timeout).ok()
}

pub(super) fn record_restore_detail(
    guest: &NativeBranchControl,
    plan: &Value,
    plan_hash: ContentDigest,
    ordinal: usize,
    deadline: Instant,
    directory: &Path,
) {
    let Some(reply) = restore_observation(
        guest,
        plan,
        "checkpoint_observe_fork_restore_detail",
        deadline,
    ) else {
        return;
    };
    let Some(detail) = verified_restore_detail(&reply, plan) else {
        return;
    };
    let Ok(line) = serde_json::to_string(&detail) else {
        return;
    };
    let plan_hash = plan_hash
        .as_bytes()
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        });
    let _ = writeln!(
        std::io::stderr().lock(),
        "checkpoint_fork_prepare plan={plan_hash} ordinal={ordinal} state=restore_detail detail={line}"
    );
    let retained = open_raw_directory(directory).is_some_and(|directory| {
        if detail.first_tool_error.is_none() && detail.first_criu_error.is_none() {
            return false;
        }
        restore_observation(
            guest,
            plan,
            "checkpoint_observe_fork_restore_detail_raw",
            deadline,
        )
        .and_then(|reply| verified_raw_restore_detail(&reply, plan, &detail))
        .is_some_and(|raw| write_raw_restore_detail(&directory, &plan_hash, ordinal, &raw))
    });
    let _ = writeln!(
        std::io::stderr().lock(),
        "checkpoint_fork_prepare plan={plan_hash} ordinal={ordinal} state=restore_raw status={}",
        if retained { "retained" } else { "unavailable" }
    );
}

fn verified_restore_detail(reply: &[u8], plan: &Value) -> Option<RestoreDetail> {
    let reply: RestoreDetailReply = serde_json::from_slice(reply).ok()?;
    let detail = reply.detail?;
    (reply.version == 1
        && reply.plan == *plan
        && [
            detail.cgroup_errno,
            detail.namespace_errno,
            detail.tool_errno,
        ]
        .into_iter()
        .flatten()
        .all(|errno| (1..=4095).contains(&errno))
        && detail
            .exit_status
            .is_none_or(|status| (-255..=255).contains(&status))
        && detail
            .first_criu_error
            .as_ref()
            .is_none_or(CriuErrorDetail::valid)
        && detail
            .first_tool_error
            .as_ref()
            .is_none_or(ToolErrorDetail::valid))
    .then_some(detail)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreDetailReply {
    version: u16,
    plan: Value,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    detail: Option<RestoreDetail>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RestoreDetail {
    cgroup: CgroupDetail,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    cgroup_errno: Option<u16>,
    namespace: NamespaceDetail,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    namespace_errno: Option<u16>,
    tool: RestoreToolDetail,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    tool_errno: Option<u16>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    first_criu_error: Option<CriuErrorDetail>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    first_tool_error: Option<ToolErrorDetail>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    exit_status: Option<i16>,
    stderr_limited: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CgroupDetail {
    Unknown,
    Joined,
    WriteError,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum NamespaceDetail {
    Unknown,
    Entered,
    ExecError,
    EnterError,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RestoreToolDetail {
    Unknown,
    Invoked,
    ExecError,
    LoaderError,
    CriuStarted,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CriuErrorDetail {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    source: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    line: Option<u32>,
    code: CriuErrorCode,
    summary: String,
    line_sha256: String,
}

impl CriuErrorDetail {
    fn valid(&self) -> bool {
        if !self.source.as_deref().is_none_or(|source| {
            matches!(
                source,
                "cgroup.c"
                    | "config.c"
                    | "cpu.c"
                    | "cr-dump.c"
                    | "cr-restore.c"
                    | "crtools.c"
                    | "files.c"
                    | "files-reg.c"
                    | "filesystems.c"
                    | "image.c"
                    | "kerndat.c"
                    | "log.c"
                    | "mem.c"
                    | "mount.c"
                    | "mount-v2.c"
                    | "namespaces.c"
                    | "net.c"
                    | "parasite-syscall.c"
                    | "pidfd.c"
                    | "proc_parse.c"
                    | "pstree.c"
                    | "sk-unix.c"
                    | "tty.c"
                    | "util.c"
                    | "cgroup.h"
                    | "criu-log.h"
                    | "image.h"
                    | "mount.h"
                    | "namespaces.h"
                    | "pidfd.h"
                    | "pstree.h"
                    | "util.h"
            )
        }) {
            return false;
        }
        let Some(line) = self.line.filter(|line| (1..=999_999).contains(line)) else {
            return false;
        };
        let location = format!(
            "CRIU {}:{line}: ",
            self.source.as_deref().unwrap_or("<source>")
        );
        valid_safe_summary(
            &self.summary,
            &self.line_sha256,
            &location,
            self.source.as_deref() == Some("files-reg.c") && line == 2294,
        )
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ToolErrorDetail {
    component: RestoreToolComponent,
    summary: String,
    line_sha256: String,
}

impl ToolErrorDetail {
    fn valid(&self) -> bool {
        let location = match self.component {
            RestoreToolComponent::Nsenter => "nsenter: ",
            RestoreToolComponent::Loader => "loader: ",
        };
        valid_safe_summary(&self.summary, &self.line_sha256, location, false)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RestoreToolComponent {
    Nsenter,
    Loader,
}

fn valid_safe_summary(summary: &str, line_sha256: &str, location: &str, file_mode: bool) -> bool {
    if summary.len() > 160
        || line_sha256.len() != 64
        || !line_sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return false;
    }
    let Some(summary) = summary.strip_prefix(location) else {
        return false;
    };
    if file_mode
        && let Some(modes) = summary
            .strip_prefix("File <path> has bad mode 0")
            .and_then(|modes| modes.strip_suffix(')'))
        && let Some((actual, expected)) = modes.split_once(" (expect 0")
    {
        return [actual, expected].into_iter().all(|mode| {
            (1..=7).contains(&mode.len())
                && mode.bytes().all(|digit| (b'0'..=b'7').contains(&digit))
        });
    }
    let predicate = match summary.split_once(" (") {
        Some((predicate, errno))
            if matches!(
                errno,
                "ENOENT=2)"
                    | "EPERM=1)"
                    | "EACCES=13)"
                    | "EINVAL=22)"
                    | "ENOSPC=28)"
                    | "ENOMEM=12)"
                    | "EIO=5)"
            ) =>
        {
            predicate
        }
        Some(_) => return false,
        None => summary,
    };
    matches!(
        predicate,
        "cannot open <path>"
            | "cannot load shared library <path>"
            | "cannot enter <namespace>"
            | "fork failed"
            | "cannot allocate memory"
            | "mount operation failed for <path>"
            | "restore operation failed for <input>"
            | "cannot execute <path>"
            | "error at original tool boundary"
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreRawReply {
    version: u16,
    plan: Value,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    raw: Option<RestoreRawDetail>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RestoreRawDetail {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    first_tool_error: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    first_criu_error: Option<String>,
}

fn verified_raw_restore_detail(
    reply: &[u8],
    plan: &Value,
    detail: &RestoreDetail,
) -> Option<RestoreRawDetail> {
    let reply: RestoreRawReply = serde_json::from_slice(reply).ok()?;
    let raw = reply.raw?;
    let matches = |encoded: Option<&str>, expected: Option<&str>| match (encoded, expected) {
        (None, None) => true,
        (Some(encoded), Some(expected)) if encoded.len() <= 684 => {
            STANDARD.decode(encoded).is_ok_and(|line| {
                !line.is_empty()
                    && line.len() <= 512
                    && format!("{:x}", Sha256::digest(line)) == expected
            })
        }
        _ => false,
    };
    (reply.version == 1
        && reply.plan == *plan
        && matches(
            raw.first_tool_error.as_deref(),
            detail
                .first_tool_error
                .as_ref()
                .map(|error| error.line_sha256.as_str()),
        )
        && matches(
            raw.first_criu_error.as_deref(),
            detail
                .first_criu_error
                .as_ref()
                .map(|error| error.line_sha256.as_str()),
        ))
    .then_some(raw)
}

fn open_raw_directory(path: &Path) -> Option<File> {
    let directory = open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .ok()?;
    let meta = fstat(&directory).ok()?;
    (meta.st_uid == 0 && meta.st_gid == 0 && meta.st_mode & 0o777 == 0o700)
        .then(|| directory.into())
}

fn write_raw_restore_detail(
    directory: &File,
    plan_hash: &str,
    ordinal: usize,
    raw: &RestoreRawDetail,
) -> bool {
    let Ok(output) = openat(
        directory,
        format!("{plan_hash}-{ordinal}.json").as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    ) else {
        return false;
    };
    let mut output = File::from(output);
    serde_json::to_writer(&mut output, raw).is_ok()
        && output.write_all(b"\n").is_ok()
        && output.sync_all().is_ok()
        && directory.sync_all().is_ok()
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CriuErrorCode {
    Permission,
    Missing,
    Invalid,
    Unsupported,
    Resource,
    Io,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_restore_detail_is_exact_bounded_and_secret_free() {
        let plan = json!({"kind": "prepare", "operation_id": "original"});
        let mut reply = json!({"version": 1, "plan": plan, "detail": {
            "cgroup": "joined", "cgroup_errno": null,
            "namespace": "entered", "namespace_errno": null,
            "tool": "criu_started", "tool_errno": null,
            "first_criu_error": {"source": "cr-restore.c", "line": 27, "code": "permission",
                "summary": "CRIU cr-restore.c:27: cannot open <path> (EACCES=13)", "line_sha256": format!("{:x}", Sha256::digest(b"original private line"))},
            "first_tool_error": null, "exit_status": 1, "stderr_limited": false
        }});
        let read =
            |reply: &Value| verified_restore_detail(&serde_json::to_vec(reply).unwrap(), &plan);
        let detail = read(&reply).unwrap();
        assert_eq!(serde_json::to_value(detail).unwrap(), reply["detail"]);

        for (path, value) in [
            ("/detail/cgroup_errno", json!(4096)),
            ("/detail/namespace", json!("other")),
            ("/detail/tool", json!("untrusted")),
            ("/detail/first_criu_error/source", json!("/private/data")),
            ("/detail/first_criu_error/line", json!(0)),
            ("/detail/first_criu_error/code", json!("untrusted")),
            ("/detail/first_criu_error/summary", json!("secret payload")),
            ("/detail/exit_status", json!(-256)),
            ("/plan/operation_id", json!("different")),
            ("/version", json!(2)),
        ] {
            let mut altered = reply.clone();
            *altered.pointer_mut(path).unwrap() = value;
            assert!(read(&altered).is_none(), "{path}");
        }
        let mut header = reply.clone();
        header["detail"]["first_criu_error"]["source"] = json!("namespaces.h");
        header["detail"]["first_criu_error"]["code"] = json!("missing");
        header["detail"]["first_criu_error"]["summary"] =
            json!("CRIU namespaces.h:27: cannot open <path> (ENOENT=2)");
        assert!(read(&header).is_some());
        header["detail"]["first_criu_error"]["source"] = json!("unregistered.h");
        header["detail"]["first_criu_error"]["summary"] =
            json!("CRIU unregistered.h:27: cannot open <path> (ENOENT=2)");
        assert!(read(&header).is_none());

        let mut modes = reply.clone();
        modes["detail"]["first_criu_error"] = json!({
            "source": "files-reg.c", "line": 2294, "code": "invalid",
            "summary": "CRIU files-reg.c:2294: File <path> has bad mode 040700 (expect 040755)",
            "line_sha256": reply["detail"]["first_criu_error"]["line_sha256"]
        });
        assert!(read(&modes).is_some());
        modes["detail"]["first_criu_error"]["summary"] =
            json!("CRIU files-reg.c:2294: File /private has bad mode 040700 (expect 040755)");
        assert!(read(&modes).is_none());

        let mut raw = json!({"version": 1, "plan": plan, "raw": {
            "first_tool_error": null, "first_criu_error": STANDARD.encode(b"original private line")
        }});
        let detail = read(&reply).unwrap();
        let decode = |input: &Value| {
            verified_raw_restore_detail(&serde_json::to_vec(input).unwrap(), &plan, &detail)
        };
        assert!(decode(&raw).is_some());
        raw["raw"]["first_criu_error"] = json!(STANDARD.encode(b"other line"));
        assert!(decode(&raw).is_none());
        raw["raw"]["first_criu_error"] = json!(STANDARD.encode([0; 513]));
        assert!(decode(&raw).is_none());

        reply["detail"]["first_criu_error"]["message"] = json!("private error");
        assert!(read(&reply).is_none());
        reply["detail"] = Value::Null;
        assert!(read(&reply).is_none());
    }
}
