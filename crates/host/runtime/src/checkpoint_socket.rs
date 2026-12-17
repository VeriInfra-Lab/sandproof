//! One connection to the observed socket of a specific VMM. A valid device
//! endpoint carries management messages, without granting operation authority.
use super::{RuntimeError, errno_to_io};
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

pub(super) struct CheckpointSocket {
    path: PathBuf,
    uid: u32,
    gid: u32,
    device: u64,
    inode: u64,
}

impl CheckpointSocket {
    pub(super) fn observe(path: PathBuf, uid: u32, gid: u32) -> Result<Self, RuntimeError> {
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.file_type().is_socket() || metadata.uid() != uid || metadata.gid() != gid {
            return Err(RuntimeError::IdentityMismatch(
                "checkpoint socket type or owner",
            ));
        }
        Ok(Self {
            path,
            uid,
            gid,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    pub(super) fn require_current(&self) -> Result<(), RuntimeError> {
        let metadata = fs::symlink_metadata(&self.path)?;
        if !metadata.file_type().is_socket()
            || metadata.uid() != self.uid
            || metadata.gid() != self.gid
            || metadata.dev() != self.device
            || metadata.ino() != self.inode
        {
            return Err(RuntimeError::IdentityMismatch("checkpoint socket replaced"));
        }
        Ok(())
    }

    pub(super) fn connect(&self, pid: u32) -> Result<UnixStream, RuntimeError> {
        use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect};
        let socket = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .map_err(errno_to_io)?;
        let address = SocketAddrUnix::new(&self.path).map_err(errno_to_io)?;
        connect(&socket, &address).map_err(errno_to_io)?;
        let stream = UnixStream::from(socket);
        stream.set_nonblocking(false)?;
        let peer = rustix::net::sockopt::socket_peercred(&stream).map_err(errno_to_io)?;
        if u32::try_from(peer.pid.as_raw_nonzero().get()).ok() != Some(pid)
            || peer.uid.as_raw() != self.uid
            || peer.gid.as_raw() != self.gid
        {
            return Err(RuntimeError::IdentityMismatch(
                "checkpoint socket peer differs from original VMM",
            ));
        }
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn reconnect_observes_the_current_socket_and_rejects_stale_identity() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fanout.vsock");
        let _old_listener = UnixListener::bind(&path).unwrap();
        let metadata = fs::symlink_metadata(&path).unwrap();
        let old = CheckpointSocket::observe(path.clone(), metadata.uid(), metadata.gid()).unwrap();
        let pid = std::process::id();
        assert!(matches!(
            old.connect(0),
            Err(RuntimeError::IdentityMismatch(_))
        ));
        let _old_stream = old.connect(pid).unwrap();
        old.require_current().unwrap();

        fs::rename(&path, directory.path().join("old.vsock")).unwrap();
        let _new_listener = UnixListener::bind(&path).unwrap();
        assert!(matches!(
            old.require_current(),
            Err(RuntimeError::IdentityMismatch(_))
        ));
        let current =
            CheckpointSocket::observe(path.clone(), metadata.uid(), metadata.gid()).unwrap();
        let _current_stream = current.connect(pid).unwrap();
        current.require_current().unwrap();

        fs::remove_file(&path).unwrap();
        assert!(current.require_current().is_err());
    }
}
