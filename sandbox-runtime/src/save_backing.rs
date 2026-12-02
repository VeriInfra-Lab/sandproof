//! Identity of the single private writable disk used by a whole-root Save.
use super::jail::{self, DirectoryIdentity};
use super::{
    ProcessRecord, Runtime, RuntimeError, RuntimeProcessIdentity, path_present, read_trusted_record,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::File, io, os::unix::fs::MetadataExt, path::PathBuf};

pub(super) const REGISTERED: &str = "save-backing.json";
pub(super) const REMOVED: &str = "save-backing-removed.json";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveBacking {
    source: RuntimeProcessIdentity,
    root: DirectoryIdentity,
    disk: DirectoryIdentity,
}

impl SaveBacking {
    fn removed(&self, file: &File) -> Result<bool, RuntimeError> {
        Ok(self.disk.matches(file)? && file.metadata()?.nlink() == 0 && !self.source.is_alive()?)
    }

    fn digest(&self) -> Result<[u8; 32], RuntimeError> {
        Ok(Sha256::digest(serde_json::to_vec(self)?).into())
    }
}

impl Runtime {
    fn save_backing_record(&self, id: &str, name: &str) -> PathBuf {
        self.config.chroot_base.join(".claims").join(id).join(name)
    }

    fn read_save_backing(
        &self,
        id: &str,
        owner: u32,
        source: RuntimeProcessIdentity,
    ) -> Result<(SaveBacking, File), RuntimeError> {
        super::check_trusted_path(&self.config.chroot_base)?;
        let runtime = File::from(
            rustix::fs::open(
                &self.config.chroot_base,
                rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::DIRECTORY
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let (root, uid) =
            jail::capture_root_for_retirement(&runtime, self.firecracker_name(), id, owner)?
                .ok_or(RuntimeError::MissingRecord)?;
        let disk = File::from(
            rustix::fs::openat(
                &root,
                "rootfs.ext4",
                rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::NONBLOCK
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .map_err(io::Error::from)?,
        );
        let metadata = disk.metadata()?;
        if uid != self.config.vm_uid
            || !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != uid
            || metadata.gid() != self.config.vm_gid
            || metadata.len() == 0
            || metadata.mode() & 0o7777 != 0o600
            || root.metadata()?.dev() != metadata.dev()
        {
            return Err(RuntimeError::IdentityMismatch("private Save backing"));
        }
        crate::snapshot_store::matches_entry(&root, std::ffi::OsStr::new("rootfs.ext4"), &disk)?;
        Ok((
            SaveBacking {
                source,
                root: DirectoryIdentity::capture(&root)?,
                disk: DirectoryIdentity::capture(&disk)?,
            },
            disk,
        ))
    }

    /// Register the running original's private writable disk under the
    /// already-held exclusive slot gate, before sending a whole-root Save.
    ///
    /// # Errors
    /// Refuses a stale process, unbounded slot or changed private backing.
    pub fn register_save_backing(
        &self,
        id: &str,
    ) -> Result<(RuntimeProcessIdentity, [u8; 32]), RuntimeError> {
        if self.config.host_slot.is_none() {
            return Err(RuntimeError::IdentityMismatch("missing Save backing slot"));
        }
        let source = self.source_process_identity(id)?;
        let (original, _) = self.read_save_backing(id, 0, source.clone())?;
        let path = self.save_backing_record(id, REGISTERED);
        if path_present(&path)? {
            let saved: SaveBacking = read_trusted_record(&path)?;
            if saved != original {
                return Err(RuntimeError::IdentityMismatch(
                    "registered Save backing changed",
                ));
            }
            File::open(path.parent().ok_or(RuntimeError::InvalidId)?)?.sync_all()?;
        } else {
            self.write_new_record(&path, &original)?;
        }
        Ok((source, original.digest()?))
    }

    // Called only by the existing stopped-VM cleanup. A missing/incomplete
    // witness does not grant a release and does not block ordinary teardown.
    pub(super) fn open_tracked_save_backing(
        &self,
        id: &str,
        owner: u32,
    ) -> Option<(SaveBacking, File)> {
        let original: SaveBacking =
            read_trusted_record(&self.save_backing_record(id, REGISTERED)).ok()?;
        let source = self.read_record(id).ok()?.source_identity().ok()?;
        let (current, disk) = self.read_save_backing(id, owner, source).ok()?;
        (current == original).then_some((original, disk))
    }

    pub(super) fn record_save_backing_removed(
        &self,
        id: &str,
        (original, file): (SaveBacking, File),
    ) -> Result<(), RuntimeError> {
        // Join the anchored, fsynced jail deletion to the very same opened
        // private disk. File-name absence by itself cannot mint this record.
        if !original.removed(&file)? {
            return Ok(());
        }
        drop(file);
        let path = self.save_backing_record(id, REMOVED);
        if path_present(&path)? {
            let saved: SaveBacking = read_trusted_record(&path)?;
            if saved != original {
                return Err(RuntimeError::IdentityMismatch(
                    "Save backing removal changed",
                ));
            }
            return Ok(());
        }
        self.write_new_record(&path, &original)
    }

    pub(super) fn retired_save_backing(
        &self,
        id: &str,
        process: &ProcessRecord,
    ) -> Result<Option<[u8; 32]>, RuntimeError> {
        let removed_path = self.save_backing_record(id, REMOVED);
        if !path_present(&removed_path)? {
            return Ok(None);
        }
        let original: SaveBacking = read_trusted_record(&self.save_backing_record(id, REGISTERED))?;
        let removed: SaveBacking = read_trusted_record(&removed_path)?;
        if original != removed || original.source != process.source_identity()? {
            return Err(RuntimeError::IdentityMismatch(
                "retired Save backing differs",
            ));
        }
        Ok(Some(original.digest()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn save_backing_release_needs_original_unlinked_fd_and_exited_process() {
        let directory = tempfile::tempdir().unwrap();
        let root = File::open(directory.path()).unwrap();
        let path = directory.path().join("rootfs.ext4");
        let disk = File::create(&path).unwrap();
        let alias = directory.path().join("other-link");
        fs::hard_link(&path, &alias).unwrap();

        let _serial = super::super::PROCESS_TEST_LOCK.lock().unwrap();
        let mut child = Command::new("/bin/true").spawn().unwrap();
        let original = SaveBacking {
            source: RuntimeProcessIdentity::capture(child.id()).unwrap(),
            root: DirectoryIdentity::capture(&root).unwrap(),
            disk: DirectoryIdentity::capture(&disk).unwrap(),
        };
        child.wait().unwrap();
        fs::remove_file(&path).unwrap();
        assert!(!original.removed(&disk).unwrap());
        let replacement = File::create(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(!original.removed(&replacement).unwrap());
        fs::remove_file(&alias).unwrap();
        assert!(original.removed(&disk).unwrap());

        let live = SaveBacking {
            source: RuntimeProcessIdentity::capture(std::process::id()).unwrap(),
            ..original
        };
        assert!(!live.removed(&disk).unwrap());
    }
}
