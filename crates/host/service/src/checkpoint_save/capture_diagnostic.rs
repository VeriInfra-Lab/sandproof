//! Protected, non-authoritative Save observations.

use super::{
    ApplicationError, CheckpointGuestPort, Digest, SaveDispatch, Sha256, Value, Write, json,
};

use std::sync::atomic::{AtomicUsize, Ordering};

const DIAGNOSTIC_REVISIONS: [&str; 3] = [
    "wholecheckpoint-stable-memcg-capture-diag-v4",
    "wholecheckpoint-stable-memcg-capture-diag-v5",
    "wholecheckpoint-stable-memcg-capture-diag-v6",
];

pub(super) struct Diagnostic<'a> {
    dispatch: &'a SaveDispatch,
    observe: bool,
    plan_sha256: Option<String>,
}

impl<'a> Diagnostic<'a> {
    pub(super) fn new(dispatch: &'a SaveDispatch, observe: bool) -> Self {
        Self {
            dispatch,
            observe,
            plan_sha256: None,
        }
    }

    pub(super) fn record_plan(&mut self, plan: &Value) {
        self.plan_sha256 = Some(format!("{:x}", Sha256::digest(plan.to_string())));
        self.note(
            "capture-plan",
            "ok",
            Some(&json!({
                "runtime_id": plan["runtime_id"],
                "runtime_generation": plan["generation"],
                "target_generation": plan["target"]["generation"],
                "max_material_bytes": plan["max_material_bytes"],
            })),
        );
    }

    pub(super) fn result<T>(&self, stage: &str, result: &Result<T, ApplicationError>) {
        match result {
            Ok(_) => self.note(stage, "ok", None),
            Err(error) => self.note(stage, "error", Some(&json!(format!("{error:?}")))),
        }
    }

    pub(super) fn note(&self, stage: &str, status: &str, detail: Option<&Value>) {
        static EMITTED: AtomicUsize = AtomicUsize::new(0);
        if self.dispatch.intent.scope.as_str() != super::WHOLE_ROOT_SCOPE
            || !DIAGNOSTIC_REVISIONS.contains(&self.dispatch.intent.template_revision.as_str())
            || EMITTED
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < 1024).then_some(n + 1)
                })
                .is_err()
        {
            return;
        }
        let event = json!({
            "operation": self.dispatch.intent.operation,
            "checkpoint": self.dispatch.intent.checkpoint,
            "observe": self.observe,
            "plan_sha256": self.plan_sha256,
            "stage": stage,
            "status": status,
            "detail": detail,
        });
        let _ = writeln!(
            std::io::stderr().lock(),
            "checkpoint_save_diagnostic {event}"
        );
    }

    pub(super) fn observe_guest(
        &self,
        guest: &impl CheckpointGuestPort,
        plan: &Value,
        reply: Option<&[u8]>,
    ) {
        let envelope = match reply {
            None => "transport-unknown",
            Some(reply) => match serde_json::from_slice::<Value>(reply) {
                Ok(reply) if reply["version"] == 1 && reply["plan"] == *plan => {
                    match reply["status"].as_str() {
                        Some("unknown") => "unknown",
                        Some("unavailable") => "unavailable",
                        Some("captured") => "receipt-rejected",
                        _ => "rejected",
                    }
                }
                _ => "rejected",
            },
        };
        self.note("guest-envelope", envelope, None);
        if !self.observe
            || !DIAGNOSTIC_REVISIONS.contains(&self.dispatch.intent.template_revision.as_str())
        {
            return;
        }
        let request = json!({
            "operation": "checkpoint_capture_diagnostic",
            "version": 1,
            "plan": plan,
        });
        let Ok(reply) = guest.capture_diagnostic(request.to_string().as_bytes()) else {
            self.note("guest-diagnostic", "unavailable", None);
            return;
        };
        match project(&reply, plan) {
            Some(detail) => self.note("guest-diagnostic", "observed", Some(&detail)),
            None => self.note("guest-diagnostic", "rejected", None),
        }
    }
}

fn project(reply: &[u8], plan: &Value) -> Option<Value> {
    if reply.len() > 4096 {
        return None;
    }
    let reply: Value = serde_json::from_slice::<Value>(reply).ok()?;
    if reply["version"] != 1 || reply["plan"] != *plan {
        return None;
    }
    let (journal_phase, receipt_written) = match reply.as_object()?.len() {
        3 => (Value::Null, Value::Null),
        5 => {
            let phase = reply.get("journal_phase")?;
            let written = reply.get("receipt_written")?;
            if !(phase.is_null()
                || matches!(
                    phase.as_str(),
                    Some("started" | "retiring_capture" | "retired_capture")
                ))
                || !(written.is_null() || written.is_boolean())
            {
                return None;
            }
            (phase.clone(), written.clone())
        }
        _ => return None,
    };
    let failure = reply.get("failure")?;
    let failure = if failure.is_null() {
        Value::Null
    } else {
        project_failure(failure)?
    };
    Some(json!({
        "journal_phase": journal_phase,
        "receipt_written": receipt_written,
        "failure": failure,
    }))
}

fn project_failure(failure: &Value) -> Option<Value> {
    let stage = failure["stage"].as_str()?;
    if !matches!(
        stage,
        "scratch"
            | "scratch-unmount"
            | "write-capture-receipt"
            | "fence-sdk"
            | "source-identity"
            | "capture-scratch-paths"
            | "stop"
            | "check-source-files"
            | "criu-dump"
            | "sync-process-images"
            | "delta-switch"
            | "seal-stable-root"
            | "seal-stable-workspace"
            | "resume-source-signal"
            | "seal-delta-material"
            | "resume-source"
            | "prove-source-continuity"
            | "write-source-observation"
            | "release-sdk-fence"
            | "confirm-source-continuity"
            | "seal-process-material"
            | "sync-process-material"
            | "sync-root-material"
            | "capture-reservation"
            | "capture-available"
            | "capture-execution"
            | "write-capture-start"
            | "read-capture-receipt"
            | "capture-capability"
            | "capture-scratch-occupied"
            | "capture-source-preflight"
            | "capture-material-capacity"
            | "capture-tools-probe"
            | "capture-tools-probe-pending"
            | "fence-sdk-registration"
            | "fence-sdk-owner"
            | "fence-sdk-drain"
            | "fence-sdk-write"
            | "fence-sdk-freeze"
            | "fence-sdk-recheck"
            | "fence-sdk-source"
    ) {
        return None;
    }
    let class = failure["error"].as_str()?;
    if !matches!(
        class,
        "OSError"
            | "TimeoutError"
            | "PermissionError"
            | "FileNotFoundError"
            | "ProcessLookupError"
            | "CheckpointToolExit"
            | "ToolExitUnknown"
            | "ValueError"
            | "RuntimeError"
            | "error"
    ) {
        return None;
    }
    let tool = failure["tool"].as_str().filter(|tool| {
        matches!(
            *tool,
            "criu"
                | "process-mke2fs"
                | "root-copy"
                | "root-copy-mount"
                | "root-copy-prepare"
                | "root-copy-cp"
                | "root-copy-unmount"
                | "root-mke2fs"
                | "root-e2fsck"
        )
    });
    let bounded =
        |field: &str, low, high| failure[field].as_i64().filter(|n| (low..=high).contains(n));
    Some(json!({
        "stage": stage, "error": class,
        "errno": bounded("errno", 1, 4095),
        "exit_status": bounded("exit_status", -255, 255),
        "tool": tool, "tool_exit_unconfirmed": failure["tool_exit_unconfirmed"].as_bool()?,
        "criu": project_criu(&failure["criu"]),
    }))
}

fn project_criu(error: &Value) -> Option<Value> {
    let code = error["code"].as_str().filter(|code| {
        matches!(
            *code,
            "permission" | "missing" | "invalid" | "unsupported" | "resource" | "io" | "other"
        )
    })?;
    let source = error["source"].as_str().filter(|source| {
        matches!(
            *source,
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
    });
    let digest = error["line_sha256"].as_str().filter(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })?;
    let line = error["line"]
        .as_u64()
        .filter(|n| (1..=999_999).contains(n))?;
    Some(json!({"source": source, "code": code, "line": line, "line_sha256": digest}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_plan_and_fixed_guest_diagnostic_only() {
        let plan = json!({"operation_id":"checkpoint"});
        let mut reply = json!({"version":1, "plan":plan, "failure":{
            "stage":"seal-stable-root", "error":"CheckpointToolExit", "errno":null,
            "exit_status":72, "tool":"root-copy-cp", "tool_exit_unconfirmed":false,
            "unexpected":"protected payload",
        }});
        let safe = project(reply.to_string().as_bytes(), &plan).unwrap();
        assert_eq!(safe["failure"]["tool"], "root-copy-cp");
        assert_eq!(safe["failure"]["exit_status"], 72);
        assert!(!safe.to_string().contains("protected payload"));
        assert!(project(reply.to_string().as_bytes(), &json!({})).is_none());
        reply["failure"] = Value::Null;
        let safe = project(reply.to_string().as_bytes(), &plan).unwrap();
        assert!(safe["failure"].is_null());
        assert!(safe["receipt_written"].is_null());
        reply["journal_phase"] = json!("started");
        reply["receipt_written"] = json!(true);
        let safe = project(reply.to_string().as_bytes(), &plan).unwrap();
        assert_eq!(safe["journal_phase"], "started");
        assert_eq!(safe["receipt_written"], true);
        reply["failure"] = json!({"stage":"fence-sdk-drain", "error":"OSError", "errno":16,
                                  "exit_status":null, "tool":null, "tool_exit_unconfirmed":false});
        let safe = project(reply.to_string().as_bytes(), &plan).unwrap();
        assert_eq!(safe["failure"]["stage"], "fence-sdk-drain");
        reply["journal_phase"] = json!("private value");
        assert!(project(reply.to_string().as_bytes(), &plan).is_none());
    }
}
