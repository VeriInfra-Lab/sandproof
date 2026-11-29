//! The Redis role may keep its persistence files on the host's ext4 root disk.
use super::service_data;
use crate::DiskSpace;
use sandproof_controller_service::physical_storage::{
    PhysicalServiceData, PhysicalStorageProfile, RedisAofStorage,
};
use std::{
    error::Error,
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Duration, Instant},
};

pub(super) fn declaration(
    profile: &PhysicalStorageProfile,
) -> Option<(&PhysicalServiceData, &RedisAofStorage)> {
    profile
        .service_data
        .iter()
        .find_map(|service| service.redis_aof.as_ref().map(|aof| (service, aof)))
}

fn root_disk_is_ext4() -> Result<bool, Box<dyn Error>> {
    let host = fs::metadata("/")?.dev();
    let device = format!("{}:{}", rustix::fs::major(host), rustix::fs::minor(host));
    Ok(fs::read_to_string("/proc/self/mountinfo")?
        .lines()
        .any(|line| {
            let Some((mount, filesystem)) = line.split_once(" - ") else {
                return false;
            };
            let mut fields = mount.split_ascii_whitespace();
            fields.nth(2) == Some(device.as_str())
                && fields.nth(1) == Some("/")
                && filesystem.split_ascii_whitespace().next() == Some("ext4")
        }))
}

fn check_directory(
    service: &PhysicalServiceData,
    aof: &RedisAofStorage,
    primary: u64,
    trusted: bool,
) -> Result<(), Box<dyn Error>> {
    if trusted {
        // Only the operator may replace the named root. Redis owns its contents.
        sandbox_runtime::check_trusted_path(aof.root.parent().ok_or("missing Redis AOF parent")?)?;
        sandbox_runtime::check_trusted_path_for_owner(&aof.root, service.owner_uid)?;
    }
    if !root_disk_is_ext4()? {
        return Err("Redis AOF requires the host ext4 root filesystem".into());
    }
    check_leaf(aof, service.owner_uid, primary, fs::metadata("/")?.dev())
}

fn check_leaf(
    aof: &RedisAofStorage,
    owner: u32,
    primary: u64,
    root_device: u64,
) -> Result<(), Box<dyn Error>> {
    let meta = fs::symlink_metadata(&aof.root)?;
    if !meta.is_dir()
        || meta.uid() != owner
        || meta.mode() & 0o7777 != 0o700
        || (meta.dev(), meta.ino()) != (aof.device, aof.inode)
        || aof.device == primary
        || aof.device != root_device
    {
        return Err(
            "Redis AOF requires its original private directory on the separate host disk".into(),
        );
    }
    Ok(())
}

pub(super) fn validate_identity(
    profile: &PhysicalStorageProfile,
    primary: u64,
    trusted: bool,
) -> Result<(), Box<dyn Error>> {
    if let Some((service, aof)) = declaration(profile) {
        check_directory(service, aof, primary, trusted)?;
    }
    Ok(())
}

pub(super) fn validate_inventory(
    profile: &PhysicalStorageProfile,
    primary: u64,
    trusted: bool,
) -> Result<(), Box<dyn Error>> {
    if let Some((service, aof)) = declaration(profile) {
        check_directory(service, aof, primary, trusted)?;
        let files = PhysicalServiceData {
            root: aof.root.clone(),
            owner_uid: service.owner_uid,
            peak_bytes: aof.peak_bytes,
            inode_budget: aof.inode_budget,
            on_demand_capture: false,
            redis_aof: None,
        };
        service_data::inventory(
            &files,
            aof.device,
            trusted,
            Instant::now() + Duration::from_secs(10),
        )?;
        check_directory(service, aof, primary, trusted)?;
    }
    Ok(())
}

fn check_capacity(aof: &RedisAofStorage, space: DiskSpace) -> Result<(), Box<dyn Error>> {
    let required = aof
        .inode_budget
        .checked_mul(space.fragment_bytes)
        .and_then(|overhead| aof.peak_bytes.checked_add(overhead))
        .filter(|value| i64::try_from(*value).is_ok())
        .ok_or("Redis AOF activation byte overflow")?;
    let required_inodes = aof
        .inode_budget
        .checked_mul(2)
        .ok_or("Redis AOF activation inode overflow")?;
    if space.device != aof.device
        || space.fragment_bytes == 0
        || space.available_bytes < required
        || space.available_inodes < required_inodes
    {
        return Err("Redis AOF disk lacks its independent byte or inode provision".into());
    }
    Ok(())
}

pub(super) fn check_activation(
    profile: &PhysicalStorageProfile,
    primary: u64,
    trusted: bool,
    observe: &impl Fn(&Path) -> Result<DiskSpace, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    if let Some((service, aof)) = declaration(profile) {
        check_capacity(aof, observe(&aof.root)?)?;
        check_directory(service, aof, primary, trusted)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[test]
    fn redis_aof_capacity_checks_both_limits_on_its_own_device() {
        let aof = RedisAofStorage {
            root: "/deployment/redis-aof".into(),
            device: 19,
            inode: 43,
            peak_bytes: 8192,
            inode_budget: 3,
        };
        let space = DiskSpace {
            device: 19,
            available_bytes: 8192 + 3 * 4096,
            usable_bytes: 1 << 30,
            available_inodes: 6,
            fragment_bytes: 4096,
        };
        check_capacity(&aof, space).unwrap();
        for short in [
            DiskSpace {
                available_bytes: space.available_bytes - 1,
                ..space
            },
            DiskSpace {
                available_inodes: 5,
                ..space
            },
            DiskSpace {
                device: 20,
                ..space
            },
            DiskSpace {
                fragment_bytes: u64::MAX,
                ..space
            },
        ] {
            assert!(check_capacity(&aof, short).is_err());
        }
    }

    #[test]
    fn redis_aof_directory_rejects_replacement_wrong_owner_and_wrong_device() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("redis-aof");
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let original = fs::symlink_metadata(&path).unwrap();
        let aof = RedisAofStorage {
            root: path.clone(),
            device: original.dev(),
            inode: original.ino(),
            peak_bytes: 8192,
            inode_budget: 3,
        };
        let owner = original.uid();
        let primary = original.dev() ^ 1;
        check_leaf(&aof, owner, primary, original.dev()).unwrap();
        assert!(check_leaf(&aof, owner ^ 1, primary, original.dev()).is_err());
        assert!(check_leaf(&aof, owner, original.dev(), original.dev()).is_err());
        assert!(check_leaf(&aof, owner, primary, primary).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(check_leaf(&aof, owner, primary, original.dev()).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let saved = parent.path().join("saved");
        fs::rename(&path, &saved).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        assert!(check_leaf(&aof, owner, primary, original.dev()).is_err());
        fs::remove_dir(&path).unwrap();
        std::os::unix::fs::symlink(&saved, path).unwrap();
        assert!(check_leaf(&aof, owner, primary, original.dev()).is_err());
    }
}
