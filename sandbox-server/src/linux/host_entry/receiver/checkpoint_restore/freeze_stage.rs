//! Opt-in host evidence for the original freeze-once control path.

use sandproof_controller_service::{
    CheckpointReadMaterial, JournalError,
    application::{ApplicationError, RestoreDrainCheck},
};
use sandproof_host_service::checkpoint_material::restore::{
    RegisteredRestorePlan, RestoreFreezeMode, RestoreGuestTransport,
};
use sandproof_node::NativeBranchControl;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::Write,
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

const MAX_LINES: usize = 64;
static SINK: OnceLock<Option<Sink>> = OnceLock::new();

struct Sink {
    written: Mutex<HashSet<String>>,
    queue: mpsc::SyncSender<String>,
}

impl Sink {
    fn start() -> Option<Self> {
        let (queue, receiver) = mpsc::sync_channel::<String>(MAX_LINES);
        std::thread::Builder::new()
            .name("restore-freeze-evidence".to_owned())
            .spawn(move || {
                for line in receiver {
                    let _ = writeln!(std::io::stderr().lock(), "{line}");
                }
            })
            .ok()?;
        Some(Self {
            written: Mutex::new(HashSet::new()),
            queue,
        })
    }

    fn write(&self, line: String) {
        if let Ok(mut written) = self.written.try_lock()
            && written.len() < MAX_LINES
            && written.insert(line.clone())
        {
            let _ = self.queue.try_send(line);
        }
    }
}

pub(in crate::linux::host_entry) fn start() {
    SINK.get_or_init(Sink::start);
}

fn emit(line: String) {
    if let Some(Some(sink)) = SINK.get() {
        sink.write(line);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    version: u16,
    diagnostic: Option<Diagnostic>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Diagnostic {
    operation_sha256: String,
    stage: String,
    result: String,
}

#[derive(Debug, PartialEq, Eq)]
enum ReadbackError {
    TooLarge,
    Invalid,
    Missing,
    Mismatch,
}

impl ReadbackError {
    fn label(&self) -> &'static str {
        match self {
            Self::TooLarge => "too-large",
            Self::Invalid => "invalid",
            Self::Missing => "missing",
            Self::Mismatch => "mismatch",
        }
    }
}

fn readback(raw: &[u8], operation: &str, confirmed: bool) -> Result<Diagnostic, ReadbackError> {
    if raw.len() > 512 {
        return Err(ReadbackError::TooLarge);
    }
    let reply: Reply = serde_json::from_slice(raw).map_err(|_| ReadbackError::Invalid)?;
    let diagnostic = reply.diagnostic.ok_or(ReadbackError::Missing)?;
    let expected = if confirmed {
        "confirmed"
    } else {
        "unconfirmed"
    };
    if reply.version != 1
        || diagnostic.operation_sha256 != operation
        || diagnostic.result != expected
        || !matches!(
            diagnostic.stage.as_str(),
            "fence-prerequisite"
                | "fence-sdk-registration"
                | "fence-sdk-owner"
                | "fence-sdk-drain"
                | "fence-sdk-write"
                | "fence-sdk-freeze"
                | "fence-sdk-recheck"
                | "worker-intent-write"
                | "worker-fence-check"
                | "worker-confirmation"
        )
        || (confirmed && diagnostic.stage != "worker-confirmation")
    {
        return Err(ReadbackError::Mismatch);
    }
    Ok(diagnostic)
}

fn evidence_line(operation: &str, guest_operation: &str, detail: &Diagnostic) -> String {
    format!(
        "restore_freeze_evidence operation_sha256={operation} guest_operation_sha256={guest_operation} stage={} result={}",
        detail.stage, detail.result
    )
}

fn enabled(mode: RestoreFreezeMode, setting: bool) -> bool {
    mode == RestoreFreezeMode::Diagnostic && setting
}

#[derive(Clone)]
pub(super) struct Trace {
    operation: String,
}

impl Trace {
    pub(super) fn for_plan(plan: &RegisteredRestorePlan) -> Option<Self> {
        if !enabled(plan.freeze_mode(), crate::restore_freeze_evidence_enabled()) {
            return None;
        }
        let key = serde_json::to_vec(&plan.preparation().reader.operation).ok()?;
        Some(Self {
            operation: format!("{:x}", Sha256::digest(key)),
        })
    }

    pub(super) fn boundary(&self, stage: &str, result: &str) {
        emit(format!(
            "restore_freeze_boundary operation_sha256={} stage={stage} result={result}",
            self.operation
        ));
    }

    pub(super) fn drain(&self, check: RestoreDrainCheck, result: Result<bool, ApplicationError>) {
        let stage = match check {
            RestoreDrainCheck::ResponsePins => "response-pins",
            RestoreDrainCheck::HostRoutes => "host-drain",
        };
        let result = match result {
            Ok(true) => "clear",
            Ok(false) => "blocked",
            Err(_) => "error",
        };
        self.boundary(stage, result);
    }

    pub(super) fn record(
        &self,
        plan: &RegisteredRestorePlan,
        guest: &NativeBranchControl,
        confirmed: bool,
    ) {
        let Ok((request, guest_operation)) = plan.guest().freeze_stage_request() else {
            self.boundary("guest-diagnostic", "request-error");
            return;
        };
        let Ok(raw) = guest.exchange_checkpoint(&request, Duration::from_millis(250)) else {
            self.boundary("guest-diagnostic", "transport-error");
            return;
        };
        match readback(&raw, &guest_operation, confirmed) {
            Ok(detail) => {
                emit(evidence_line(&self.operation, &guest_operation, &detail));
                self.boundary("guest-diagnostic", "read");
            }
            Err(error) => self.boundary("guest-diagnostic", error.label()),
        }
    }
}

pub(super) fn observed_result<T, E>(result: &Result<Option<T>, E>) -> &'static str {
    match result {
        Ok(Some(_)) => "confirmed",
        Ok(None) => "unknown",
        Err(_) => "error",
    }
}

pub(super) fn control_result<T>(result: &Result<Option<T>, ApplicationError>) -> &'static str {
    match result {
        Err(ApplicationError::Busy) => "busy",
        Err(ApplicationError::Conflict) => "conflict",
        Err(ApplicationError::OutcomeUnknown) => "outcome-unknown",
        _ => observed_result(result),
    }
}

pub(super) struct FreezeTransport<'a> {
    pub(super) guest: &'a NativeBranchControl,
    pub(super) trace: Option<&'a Trace>,
}

impl RestoreGuestTransport for FreezeTransport<'_> {
    fn import(
        &mut self,
        request: &[u8],
        material: &mut CheckpointReadMaterial,
    ) -> Result<Vec<u8>, JournalError> {
        let mut guest = self.guest;
        guest.import(request, material)
    }

    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, JournalError> {
        let outcome = self.guest.exchange_branch_guest_with_send(request, || {
            if let Some(trace) = self.trace {
                trace.boundary("freeze-send", "written");
            }
        });
        if let Some(trace) = self.trace {
            let result = if outcome.is_ok() { "returned" } else { "error" };
            trace.boundary("freeze-wire-return", result);
        }
        outcome.map_err(|_| JournalError::UnresolvedAction)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ApplicationError, ReadbackError, RestoreFreezeMode, Sink, control_result, enabled,
        evidence_line, observed_result, readback,
    };
    use serde_json::json;

    #[test]
    fn freeze_evidence_requires_opt_in_and_its_own_media_revision() {
        assert!(!enabled(RestoreFreezeMode::Diagnostic, false));
        assert!(enabled(RestoreFreezeMode::Diagnostic, true));
        assert!(!enabled(RestoreFreezeMode::Resumable, true));
        assert!(!enabled(RestoreFreezeMode::Legacy, true));
    }

    #[test]
    fn freeze_evidence_accepts_only_the_original_bounded_diagnostic() {
        let operation = "a".repeat(64);
        let mut reply = json!({
            "version": 1,
            "diagnostic": {"operation_sha256": operation, "stage": "fence-sdk-drain",
                           "result": "unconfirmed"},
        });
        let read = |reply: &serde_json::Value, expected: &str, confirmed| {
            readback(&serde_json::to_vec(reply).unwrap(), expected, confirmed)
        };
        let unconfirmed = read(&reply, &operation, false).unwrap();
        assert_eq!(
            evidence_line(
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                &operation,
                &unconfirmed
            ),
            format!(
                "restore_freeze_evidence operation_sha256=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad guest_operation_sha256={operation} stage=fence-sdk-drain result=unconfirmed"
            )
        );
        assert!(read(&reply, &"b".repeat(64), false).is_err());
        assert!(read(&reply, &operation, true).is_err());
        reply["diagnostic"]["result"] = json!("confirmed");
        assert!(read(&reply, &operation, true).is_err());
        reply["diagnostic"]["stage"] = json!("worker-confirmation");
        assert!(read(&reply, &operation, true).is_ok());
        reply["diagnostic"]["extra"] = json!("private data");
        assert!(read(&reply, &operation, true).is_err());
        assert_eq!(
            readback(&[b' '; 513], &operation, false).unwrap_err(),
            ReadbackError::TooLarge
        );
        assert_eq!(
            readback(br#"{"version":1}"#, &operation, false).unwrap_err(),
            ReadbackError::Missing
        );
        assert_eq!(
            readback(b"{}", &operation, false).unwrap_err(),
            ReadbackError::Invalid
        );
    }

    #[test]
    fn original_empty_success_and_error_have_distinct_boundary_results() {
        assert_eq!(observed_result(&Ok::<_, ()>(Some(()))), "confirmed");
        assert_eq!(observed_result(&Ok::<Option<()>, ()>(None)), "unknown");
        assert_eq!(
            observed_result(&Err::<Option<()>, _>("private data")),
            "error"
        );
        assert_eq!(
            control_result(&Err::<Option<()>, _>(ApplicationError::Busy)),
            "busy"
        );
        assert_eq!(
            control_result(&Err::<Option<()>, _>(ApplicationError::Conflict)),
            "conflict"
        );
        assert_eq!(
            control_result(&Err::<Option<()>, _>(ApplicationError::OutcomeUnknown)),
            "outcome-unknown"
        );
    }

    #[test]
    fn diagnostic_queue_deduplicates_and_is_bounded_without_waiting() {
        let (queue, receiver) = std::sync::mpsc::sync_channel(1);
        let sink = Sink {
            written: std::sync::Mutex::default(),
            queue,
        };
        sink.write("first".to_owned());
        sink.write("first".to_owned());
        sink.write("blocked-output".to_owned());
        assert_eq!(receiver.try_recv().unwrap(), "first");
        assert!(receiver.try_recv().is_err());
        for index in 0..super::MAX_LINES {
            sink.write(index.to_string());
            let _ = receiver.try_recv();
        }
        assert_eq!(sink.written.lock().unwrap().len(), super::MAX_LINES);
    }
}
