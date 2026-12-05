//! Offline retirement of one cache-manager-owned replica.
use super::{
    CacheLease, Digest, DirBuilderExt, File, MetadataExt, Sha256, fs, key_identity, load_manifest,
};
use sandproof_controller_service::{
    CheckpointDependencyRelease, CheckpointDependencyReleaseState as Phase, ControllerJournal,
    physical_storage::PhysicalTemplateCache,
};
use sandproof_internal::cache::CacheAvailability;
use sandproof_protocol::lifecycle::ContentDigest;
use std::{
    error::Error,
    io::{self, Read},
    path::Path,
};

const PENDING: &str = "retirement-pending";
const COMPLETE: &str = "retirement-complete";

fn directory(path: &Path) -> Result<bool, Box<dyn Error>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && meta.uid() == 0 && meta.mode().trailing_zeros() >= 6 => {
            sandbox_runtime::check_trusted_path(path)?;
            Ok(true)
        }
        Ok(_) => Err("unexpected cache retirement directory identity".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn require_no_pending(root: &Path) -> Result<(), Box<dyn Error>> {
    let pending = root.join(PENDING);
    if directory(&pending)? && fs::read_dir(pending)?.next().is_some() {
        return Err("a local cache retirement is still pending".into());
    }
    Ok(())
}

pub(super) fn is_completed(root: &Path, key: &str) -> Result<bool, Box<dyn Error>> {
    directory(&root.join(COMPLETE).join(key))
}

fn ensure_child(root: &Path, name: &str) -> Result<(), Box<dyn Error>> {
    let path = root.join(name);
    if !directory(&path)? {
        fs::DirBuilder::new().mode(0o700).create(path)?;
        File::open(root)?.sync_all()?;
    }
    Ok(())
}

fn move_entry(from: &Path, to: &Path, key: &str) -> Result<(), Box<dyn Error>> {
    let from = File::open(from)?;
    let to = File::open(to)?;
    rustix::fs::renameat_with(&from, key, &to, key, rustix::fs::RenameFlags::NOREPLACE)?;
    from.sync_all()?;
    to.sync_all()?;
    Ok(())
}

fn verify_asset(
    path: &Path,
    expected: &sandproof_controller_service::templates::TemplateArtifact,
) -> Result<bool, Box<dyn Error>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file()
        || metadata.uid() != 0
        || metadata.nlink() != 1
        || metadata.len() != expected.size_bytes
        || metadata.mode() & 0o222 != 0
    {
        return Err("changed cache dependency file metadata".into());
    }
    sandbox_runtime::check_trusted_path(path)?;
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino()) {
        return Err("changed cache dependency inode".into());
    }
    let mut hash = Sha256::new();
    let mut input = file.take(expected.size_bytes.saturating_add(1));
    let mut buffer = [0; 8192];
    let mut bytes = 0;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        bytes += count as u64;
    }
    if bytes != expected.size_bytes || format!("{:x}", hash.finalize()) != expected.sha256 {
        return Err("changed cache dependency bytes".into());
    }
    Ok(true)
}

/// The caller holds the original `HostLease`, an idle host inventory, and the
/// original center's authenticated, durable cache cutoff for `item`.
pub(in crate::linux::host_entry) fn release(
    config: &PhysicalTemplateCache,
    journal: &mut ControllerJournal,
    material_root: &Path,
    item: &CacheAvailability,
    protected_digests: &[[u8; 32]],
    before_claim: impl FnOnce(&mut ControllerJournal) -> Result<(), Box<dyn Error>>,
) -> Result<CheckpointDependencyRelease, Box<dyn Error>> {
    release_with(
        config,
        journal,
        material_root,
        item,
        protected_digests,
        before_claim,
        || {},
    )
}

pub(super) fn release_with(
    config: &PhysicalTemplateCache,
    journal: &mut ControllerJournal,
    material_root: &Path,
    item: &CacheAvailability,
    protected_digests: &[[u8; 32]],
    before_claim: impl FnOnce(&mut ControllerJournal) -> Result<(), Box<dyn Error>>,
    after_first_unlink: impl FnOnce(),
) -> Result<CheckpointDependencyRelease, Box<dyn Error>> {
    let lease = CacheLease::open(&config.root)?;
    let key = key_identity(&item.revision, &item.digest);
    let artifacts = config.root.join("artifacts");
    let ready = artifacts.join(&key);
    let inbox = config.root.join("inbox").join(&key);
    let pending_parent = config.root.join(PENDING);
    let complete_parent = config.root.join(COMPLETE);
    let pending = pending_parent.join(&key);
    let complete = complete_parent.join(&key);
    if directory(&inbox)? {
        return Err("original cache download still holds responsibility".into());
    }
    let candidates = [&ready, &pending, &complete];
    let mut present = candidates
        .into_iter()
        .filter_map(|path| match directory(path) {
            Ok(true) => Some(Ok(path)),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        });
    let path = present
        .next()
        .ok_or("original cache directory is absent")??;
    if present.next().is_some() {
        return Err("ambiguous original cache retirement directory".into());
    }
    let (manifest, _) = load_manifest(path, config, &item.node)?;
    if manifest.request.revision != item.revision || manifest.request.digest != item.digest {
        return Err("cache manifest does not match the center cutoff".into());
    }
    if protected_digests.contains(&item.digest)
        || protected_digests.contains(
            &manifest
                .local
                .canonical_digest()
                .map_err(|_| "invalid original local cache descriptor")?,
        )
    {
        return Err("a protected host descriptor still uses this cache".into());
    }
    let fingerprint =
        sandproof_internal::read_protected(&path.join("manifest.json"), 0, super::MANIFEST_BYTES)?;
    let binding = CheckpointDependencyRelease {
        dependency: ContentDigest::from_sha256(item.digest),
        object: ContentDigest::from_sha256(Sha256::digest(key.as_bytes()).into()),
        manifest: ContentDigest::from_sha256(Sha256::digest(fingerprint).into()),
        device: manifest.device,
        inode: manifest.inode.try_into()?,
    };
    let kernel = verify_asset(&path.join("kernel"), &manifest.local.kernel)?;
    let base = verify_asset(&path.join("rootfs.ext4"), &manifest.local.rootfs)?;
    if path == &complete {
        if kernel
            || base
            || journal.checkpoint_dependency_release_state(material_root, &binding)?
                != Some(Phase::Completed)
        {
            return Err("unconfirmed completed cache retirement".into());
        }
        File::open(&pending_parent)?.sync_all()?;
        File::open(&complete_parent)?.sync_all()?;
        return Ok(binding);
    }
    if path == &ready {
        if !kernel || !base {
            return Err("original ready cache is incomplete".into());
        }
        lease.validate()?;
        before_claim(journal)?;
        journal
            .claim_checkpoint_material_dependency_retirement(material_root, &binding.dependency)?;
        if journal.begin_checkpoint_dependency_release(material_root, &binding)? != Phase::Pending {
            return Err("an already completed copy reappeared".into());
        }
        ensure_child(&config.root, PENDING)?;
        lease.validate()?;
        move_entry(&artifacts, &pending_parent, &key)?;
    } else if journal
        .checkpoint_dependency_release_state(material_root, &binding)?
        .is_none()
    {
        return Err("cache quarantine has no original journal binding".into());
    }
    lease.validate()?;
    File::open(&artifacts)?.sync_all()?;
    File::open(&pending_parent)?.sync_all()?;
    unlink_pending_assets(&pending, kernel, base, after_first_unlink)?;
    File::open(&artifacts)?.sync_all()?;
    File::open(&pending_parent)?.sync_all()?;
    journal.complete_checkpoint_dependency_release(material_root, &binding)?;
    ensure_child(&config.root, COMPLETE)?;
    move_entry(&pending_parent, &complete_parent, &key)?;
    lease.validate()?;
    Ok(binding)
}

fn unlink_pending_assets(
    pending: &Path,
    kernel: bool,
    base: bool,
    after_first_unlink: impl FnOnce(),
) -> Result<(), Box<dyn Error>> {
    if kernel {
        fs::remove_file(pending.join("kernel"))?;
        after_first_unlink();
    }
    if base {
        fs::remove_file(pending.join("rootfs.ext4"))?;
    }
    File::open(pending)?.sync_all()?;
    Ok(())
}
