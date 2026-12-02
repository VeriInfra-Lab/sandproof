//! Isolated acceptance fixture. Every witness derives from a private guest reply.
use sandproof_controller_service::{
    JournalError, application::branching::historical::HistoricalPrepareCall,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub(super) const POINT: &str = "fork.after-first-start.before-next-start";
const DIRECTORY: &str = "historical-fork-fault";
const LIMIT: u64 = 65_536;

pub(super) struct PartialStart {
    directory: PathBuf,
    during: Value,
    activation: Vec<Value>,
    plans: Vec<Value>,
}

impl PartialStart {
    pub(super) fn select(
        root: &Path,
        call: &HistoricalPrepareCall,
        plans: Vec<Value>,
    ) -> io::Result<Option<Self>> {
        if call.branches.targets.len() != 4
            || call.material.captured.session == call.branches.parent.session
            || call.material.scope.as_str() != "training-whole-root-v1"
            || call.material.template_revision.as_str()
                != "wholecheckpoint-stable-memcg-b-only-v7-fork-fault-v1"
        {
            return Ok(None);
        }
        let directory = root.parent().ok_or_else(invalid)?.join(DIRECTORY);
        let metadata = match directory.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !metadata.is_dir()
            || metadata.uid() != 0
            || metadata.mode() & 0o777 != 0o700
            || directory.canonicalize()? != directory
        {
            return Err(invalid());
        }
        let armed = read(&directory, "armed.json")?;
        let key = json!(&call.branches.operation);
        if armed != json!({"key": key, "point": POINT}) {
            return Ok(None);
        }
        let during = json!({
            "key": key, "checkpoint": call.material.checkpoint,
            "branches": call.branches.targets.iter().map(|target| &target.sandbox).collect::<Vec<_>>(),
        });
        let activation = plans
            .iter()
            .zip(&call.selected)
            .zip(&call.branches.targets)
            .enumerate()
            .map(|(ordinal, ((plan, prepared), target))| {
                json!({
                    "batch_id": call.branches.batch.batch, "ordinal": ordinal, "count": 4,
                    "plan": plan, "prepared": prepared, "port": target.port,
                })
            })
            .collect();
        Ok(Some(Self {
            directory,
            during,
            activation,
            plans,
        }))
    }

    pub(super) fn exchange(
        &self,
        request: &[u8],
        transport: impl FnOnce(&[u8]) -> Result<Vec<u8>, JournalError>,
    ) -> Result<Vec<u8>, JournalError> {
        let command: Value = serde_json::from_slice(request)?;
        let operation = command["operation"].as_str();
        if operation == Some("checkpoint_fork_route") {
            return self
                .route(command, transport)
                .map_err(|_| JournalError::UnresolvedAction);
        }
        let raw = transport(request)?;
        if operation == Some("checkpoint_discard") {
            self.discard(&command, &raw)
                .map_err(|_| JournalError::UnresolvedAction)?;
        }
        Ok(raw)
    }

    fn route(
        &self,
        mut command: Value,
        transport: impl FnOnce(&[u8]) -> Result<Vec<u8>, JournalError>,
    ) -> io::Result<Vec<u8>> {
        let ordinal = self
            .activation
            .iter()
            .position(|original| original == &command["original"])
            .ok_or_else(invalid)?;
        if ordinal > 1 || !command["access_token"].is_string() {
            return Err(invalid());
        }
        if ordinal == 1 {
            wait_hidden(&self.directory, &self.during)?;
            command["acceptance_partial_start"] = json!(true);
        }
        let bytes = serde_json::to_vec(&command)?;
        let raw = transport(&bytes).map_err(|_| invalid())?;
        let reply: Value = serde_json::from_slice(&raw)?;
        if reply["version"] != 1 || reply["original"] != command["original"] {
            return Err(invalid());
        }
        if ordinal == 0 && reply["status"] == "routed" {
            let listener = &reply["listener"];
            for key in ["pid", "start_ticks", "pid_namespace"] {
                if !listener[key].as_u64().is_some_and(|value| value > 0) {
                    return Err(invalid());
                }
            }
            write(
                &self.directory,
                "first-listener.json",
                &json!({
                    "listener": {"pid": listener["pid"], "start_ticks": listener["start_ticks"],
                                 "pid_namespace": listener["pid_namespace"]},
                    "original": reply["original"], "reply_sha256": digest(&raw),
                }),
            )?;
            write(&self.directory, "during.json", &self.during)?;
        } else if ordinal == 1 && reply["status"] == "failed" {
            let canceled = rustix::io::Errno::CANCELED.raw_os_error();
            if reply["fault"]
                != json!({"stage":"listener-activation", "class":"OSError", "errno":canceled})
            {
                return Err(invalid());
            }
            let first = read(&self.directory, "first-listener.json")?;
            if first["original"] != self.activation[0] {
                return Err(invalid());
            }
            let producer = json!({
                "during": self.during, "first": first, "failed_ordinal": ordinal,
                "failed_original": reply["original"], "native_errno": canceled,
                "failed_reply_sha256": digest(&raw),
            });
            write(&self.directory, "producer.json", &producer)?;
            write(
                &self.directory,
                "hit.json",
                &json!({
                    "key": self.during["key"], "point": POINT, "hits": 1,
                    "durable_before": false, "durable_after": false, "errno": null,
                    "raw_sha256": digest(&serde_json::to_vec(&producer)?),
                }),
            )?;
        }
        Ok(raw)
    }

    fn discard(&self, command: &Value, raw: &[u8]) -> io::Result<()> {
        let Some(ordinal) = self.plans.iter().position(|plan| plan == &command["plan"]) else {
            return Err(invalid());
        };
        let reply: Value = serde_json::from_slice(raw)?;
        if reply != json!({"version": 1, "plan": command["plan"], "status": "discarded"}) {
            return Ok(());
        }
        match read(&self.directory, "hit.json") {
            Ok(hit) if hit["key"] == self.during["key"] && hit["point"] == POINT => {}
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        let filename = format!("discard-{ordinal}.json");
        write(
            &self.directory,
            &filename,
            &json!({
                "plan": command["plan"], "reply_sha256": digest(&serde_json::to_vec(&reply)?),
            }),
        )?;
        for (index, plan) in self.plans.iter().enumerate() {
            match read(&self.directory, &format!("discard-{index}.json")) {
                Ok(receipt) if receipt["plan"] == *plan => {}
                Ok(_) => return Err(invalid()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        write(
            &self.directory,
            "cleanup.json",
            &json!({
                "key": self.during["key"], "checkpoint": self.during["checkpoint"],
                "branches": self.during["branches"], "started": 1, "cleaned": 1,
            }),
        )
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "historical partial-start witness differs",
    )
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read(directory: &Path, name: &str) -> io::Result<Value> {
    let file = rustix::fs::open(
        directory.join(name),
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map(File::from)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != 0
        || metadata.mode() & 0o777 != 0o600
        || metadata.len() > LIMIT
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn write(directory: &Path, name: &str, value: &Value) -> io::Result<()> {
    let path = directory.join(name);
    if path.try_exists()? {
        return if read(directory, name)? == *value {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    let stage = directory.join(format!(".host-{name}"));
    let bytes = serde_json::to_vec(value)?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&stage)?;
    let result = file
        .write_all(&bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::hard_link(&stage, path));
    fs::remove_file(&stage)?;
    result?;
    File::open(directory)?.sync_all()
}

fn wait_hidden(directory: &Path, during: &Value) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match read(directory, "observed-hidden.json") {
            Ok(observed) if observed == *during => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(_) => return Err(invalid()),
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_original_never_reaches_guest_transport() {
        let fault = PartialStart {
            directory: PathBuf::from("/unused"),
            during: Value::Null,
            activation: vec![json!({"ordinal": 0}), json!({"ordinal": 1})],
            plans: vec![json!({"ordinal": 0}), json!({"ordinal": 1})],
        };
        let input = json!({
            "operation": "checkpoint_fork_route",
            "original": {"ordinal": 1, "foreign": true},
            "access_token": "never-published",
        });
        assert!(matches!(
            fault.exchange(&serde_json::to_vec(&input).unwrap(), |_| panic!(
                "foreign transport"
            )),
            Err(JournalError::UnresolvedAction)
        ));
    }
}
