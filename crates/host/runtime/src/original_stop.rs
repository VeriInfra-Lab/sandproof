//! Exact source-bound termination; durable permission belongs to the caller.
use super::{
    Observation, ProcessRecord, Runtime, RuntimeError, RuntimeProcessIdentity, STOP_TIMEOUT,
    Signal, VmState, errno_to_io, pidfd_send_signal, validate_id, verified_process,
    wait_pidfd_exit,
};
use std::time::Duration;

// Paused Firecracker v1.16.1 ignores SIGTERM; give cooperative processes a
// short grace window before escalating to SIGKILL instead of burning STOP_TIMEOUT.
const TERM_GRACE: Duration = Duration::from_millis(50);

/// Pure 3-tuple `(pid, start_time_ticks, boot_id)` + host-boot identity guard
/// for `require_source`: rejects any mismatch or host reboot before sending a signal.
pub(crate) fn accepts_stop_source_identity(
    expected_valid: bool,
    record_pid: u32,
    record_start: u64,
    expected_pid: u32,
    expected_start: u64,
    record_boot_matches_expected: bool,
    host_boot_matches_expected: bool,
) -> bool {
    expected_valid
        && record_pid == expected_pid
        && record_start == expected_start
        && record_boot_matches_expected
        && host_boot_matches_expected
}

fn require_source(
    record: &ProcessRecord,
    expected: &RuntimeProcessIdentity,
) -> Result<(), RuntimeError> {
    let expected_valid = expected.validate_fields().is_ok();
    let source = record.source_identity()?;
    let host_boot = super::helper_gate::boot_id()?;
    if !accepts_stop_source_identity(
        expected_valid,
        source.pid,
        source.start_time_ticks,
        expected.pid,
        expected.start_time_ticks,
        source.boot_id == expected.boot_id,
        host_boot == expected.boot_id,
    ) {
        let message = if expected_valid
            && source.pid == expected.pid
            && source.start_time_ticks == expected.start_time_ticks
            && source.boot_id == expected.boot_id
        {
            "stop original host boot changed"
        } else {
            "stop original process binding"
        };
        return Err(RuntimeError::IdentityMismatch(message));
    }
    Ok(())
}

fn stop_verified_pidfd(
    record: &ProcessRecord,
    pidfd: &std::os::fd::OwnedFd,
    mut send_signal: impl FnMut(&std::os::fd::OwnedFd, Signal) -> Result<(), rustix::io::Errno>,
    mut wait_exit: impl FnMut(&std::os::fd::OwnedFd, Duration) -> Result<bool, RuntimeError>,
) -> Result<Observation, RuntimeError> {
    match send_signal(pidfd, Signal::TERM) {
        Ok(()) => {}
        Err(rustix::io::Errno::SRCH) if wait_exit(pidfd, Duration::ZERO)? => {
            return Ok(exited(record));
        }
        Err(error) => return Err(errno_to_io(error).into()),
    }
    if !wait_exit(pidfd, TERM_GRACE)? {
        match send_signal(pidfd, Signal::KILL) {
            Ok(()) => {}
            Err(rustix::io::Errno::SRCH) if wait_exit(pidfd, Duration::ZERO)? => {
                return Ok(exited(record));
            }
            Err(error) => return Err(errno_to_io(error).into()),
        }
        if !wait_exit(pidfd, STOP_TIMEOUT)? {
            return Err(RuntimeError::TimedOut("exact VM process exit"));
        }
    }
    Ok(exited(record))
}

pub(super) fn stop_record(record: &ProcessRecord) -> Result<Observation, RuntimeError> {
    if let Some(pidfd) = verified_process(record)? {
        return stop_verified_pidfd(
            record,
            &pidfd,
            |fd, sig| pidfd_send_signal(fd, sig),
            wait_pidfd_exit,
        );
    }
    Ok(exited(record))
}

fn exited(record: &ProcessRecord) -> Observation {
    Observation {
        resource_id: record.resource_id.clone(),
        pid: record.pid,
        start_time_ticks: record.start_time_ticks,
        state: VmState::Stopped,
    }
}

impl Runtime {
    /// Stop only the source bound to the caller's original persistent work.
    /// Matching fields are physical identity checks, not a durable Stop permit.
    /// The caller must first confirm V5's original bundle registration/Stop work
    /// and exclude late capture/other workers under the original admission gate.
    /// No bundle, jail, claim, network or capacity is deleted/released here.
    /// # Errors
    /// Missing/invalid/conflicting claims, changed host boot and timeouts remain
    /// unresolved. An error may follow a signal; observe only this same source.
    pub fn stop_original_vm(
        &self,
        id: &str,
        expected: &RuntimeProcessIdentity,
    ) -> Result<Observation, RuntimeError> {
        validate_id(id)?;
        let record = self.read_record(id)?;
        require_source(&record, expected)?;
        // Use this checked record throughout. Calling stop(id) here would read
        // a second record that was not compared with the supplied source.
        stop_record(&record)
    }

    /// Read-only execution-exit observation for the identical original source.
    /// Stopped includes an exited unreaped task, as in the existing stop API;
    /// this is not evidence of helper drain, PID-cell release or physical GC.
    /// # Errors
    /// A missing/changed claim, live original process or unavailable observation
    /// is unresolved, never inferred to be absent from a name or API timeout.
    pub fn observe_original_stopped(
        &self,
        id: &str,
        expected: &RuntimeProcessIdentity,
    ) -> Result<Observation, RuntimeError> {
        validate_id(id)?;
        let record = self.read_record(id)?;
        require_source(&record, expected)?;
        if verified_process(&record)?.is_some() {
            return Err(RuntimeError::IdentityMismatch("original VM is still live"));
        }
        Ok(exited(&record))
    }
}

#[cfg(test)]
#[path = "original_stop_tests.rs"]
mod tests;
