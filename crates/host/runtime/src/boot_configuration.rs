//! Fixed Firecracker 1.16.1 GET projection, checked against the actual `BootPlan`.
//! This is a visible configuration check, not a CPU or resource certificate.
//! `VmmConfig::from` omits custom CPU/logger/metrics state even when configured;
//! their null fields cannot prove absence. The original protected launch path
//! and exclusive API writer condition remain necessary.
pub(crate) use super::super::snapshot_restore::balloon::BalloonConfig;
use super::{BootPlan, Vsock};
use crate::RuntimeError;
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct FullConfiguration {
    balloon: VisibleBalloon,
    drives: Vec<BlockDevice>,
    boot_source: BootSource,
    cpu_config: (),
    logger: (),
    machine_config: Machine,
    metrics: (),
    mmds_config: Option<Mmds>,
    network_interfaces: Vec<Network>,
    vsock: VisibleVsock,
    entropy: VisibleEntropy,
    pmem: Vec<()>,
    memory_hotplug: (),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entropy {
    rate_limiter: (),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum VisibleEntropy {
    Absent(()),
    Enabled(Entropy),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum VisibleBalloon {
    Absent(()),
    Enabled(BalloonConfig),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum VisibleVsock {
    Absent(()),
    Enabled(Vsock),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Machine {
    vcpu_count: u8,
    mem_size_mib: u32,
    smt: bool,
    cpu_template: Option<String>,
    track_dirty_pages: bool,
    huge_pages: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct BootSource {
    kernel_image_path: String,
    initrd_path: (),
    boot_args: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockDevice {
    drive_id: String,
    partuuid: (),
    is_root_device: bool,
    cache_type: String,
    is_read_only: bool,
    path_on_host: String,
    rate_limiter: (),
    io_engine: String,
    socket: (),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    iface_id: String,
    host_dev_name: String,
    guest_mac: String,
    mtu: (),
    rx_rate_limiter: (),
    tx_rate_limiter: (),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mmds {
    version: String,
    network_interfaces: Vec<String>,
    ipv4_address: String,
    imds_compat: bool,
}

impl BootPlan {
    /// Compare visible GET fields against the same launch configuration, not
    /// against another copy of the GET or a caller-supplied manifest profile.
    /// Uses only the cold-launch profile currently sent by configure; this is
    /// not a general validator for arbitrary restored or external VMMs.
    pub(crate) fn check_full_configuration(
        &self,
        bytes: &[u8],
        track_dirty_pages: bool,
    ) -> Result<(), RuntimeError> {
        self.check_full_configuration_with_balloon(bytes, track_dirty_pages, None)
    }

    pub(crate) fn check_full_configuration_with_balloon(
        &self,
        bytes: &[u8],
        track_dirty_pages: bool,
        expected_balloon: Option<&BalloonConfig>,
    ) -> Result<(), RuntimeError> {
        if bytes.is_empty() || bytes.len() > 1_048_576 {
            return Err(RuntimeError::Protocol(
                "source configuration response budget",
            ));
        }
        let actual: FullConfiguration = serde_json::from_slice(bytes)?;
        let expected = FullConfiguration {
            balloon: expected_balloon
                .cloned()
                .map_or(VisibleBalloon::Absent(()), VisibleBalloon::Enabled),
            drives: vec![BlockDevice {
                drive_id: self.root_drive.drive_id.clone(),
                partuuid: (),
                is_root_device: self.root_drive.is_root_device,
                cache_type: "Unsafe".into(),
                is_read_only: self.root_drive.is_read_only,
                path_on_host: self.root_drive.path_on_host.clone(),
                rate_limiter: (),
                io_engine: "Sync".into(),
                socket: (),
            }],
            boot_source: BootSource {
                kernel_image_path: self.boot.kernel_image_path.clone(),
                initrd_path: (),
                boot_args: self.boot.boot_args.clone(),
            },
            cpu_config: (),
            logger: (),
            machine_config: Machine {
                vcpu_count: self.machine.vcpu_count,
                mem_size_mib: self.machine.mem_size_mib,
                smt: false,
                cpu_template: None,
                track_dirty_pages,
                huge_pages: "None".into(),
            },
            metrics: (),
            mmds_config: self.mmds.as_ref().map(|mmds| Mmds {
                version: mmds.version.clone(),
                network_interfaces: mmds.network_interfaces.clone(),
                ipv4_address: "169.254.169.254".into(),
                imds_compat: false,
            }),
            network_interfaces: self
                .network
                .iter()
                .map(|net| Network {
                    iface_id: net.iface_id.clone(),
                    host_dev_name: net.host_dev_name.clone(),
                    guest_mac: net.guest_mac.clone(),
                    mtu: (),
                    rx_rate_limiter: (),
                    tx_rate_limiter: (),
                })
                .collect(),
            vsock: self
                .vsock
                .clone()
                .map_or(VisibleVsock::Absent(()), VisibleVsock::Enabled),
            entropy: if self.entropy.is_some() {
                VisibleEntropy::Enabled(Entropy { rate_limiter: () })
            } else {
                VisibleEntropy::Absent(())
            },
            pmem: Vec::new(),
            memory_hotplug: (),
        };
        if actual != expected {
            return Err(RuntimeError::IdentityMismatch(
                "source configuration differs from original boot plan",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "boot_configuration_tests.rs"]
mod tests;

#[cfg(test)]
mod balloon_tests {
    use super::*;
    use crate::RuntimeConfig;
    use serde_json::{Value, json};

    fn test_config() -> RuntimeConfig {
        RuntimeConfig {
            workcheckpoint_legacy_mmio: false,
            workcheckpoint_kernel: None,
            guest_instance_id: "guest-instance".into(),
            console_policy: None,
            host_slot: None,
            jailer: "/fixed/jailer".into(),
            firecracker: "/fixed/firecracker".into(),
            chroot_base: "/fixed/v".into(),
            kernel: "/original/kernel".into(),
            rootfs: "/original/rootfs".into(),
            vm_uid: 64001,
            vm_gid: 64001,
            vcpu_count: 2,
            memory_mib: 2048,
            host_resources: None,
            private_netns: None,
            access_token_hash: None,
        }
    }

    fn base_wire(balloon: &Value) -> Value {
        json!({
            "balloon": balloon.clone(),
            "boot-source": {
                "kernel_image_path": "/vmlinux",
                "initrd_path": null,
                "boot_args": "console=ttyS0 reboot=k panic=1 pci=off"
            },
            "cpu-config": null,
            "drives": [{
                "drive_id": "rootfs",
                "partuuid": null,
                "is_root_device": true,
                "cache_type": "Unsafe",
                "is_read_only": false,
                "path_on_host": "/rootfs.ext4",
                "rate_limiter": null,
                "io_engine": "Sync",
                "socket": null
            }],
            "entropy": {"rate_limiter": null},
            "logger": null,
            "machine-config": {
                "vcpu_count": 2,
                "mem_size_mib": 2048,
                "smt": false,
                "cpu_template": null,
                "track_dirty_pages": false,
                "huge_pages": "None"
            },
            "memory-hotplug": null,
            "metrics": null,
            "mmds-config": null,
            "network-interfaces": [],
            "pmem": [],
            "vsock": null
        })
    }

    #[test]
    fn visible_balloon_accepts_null_and_enabled_object_and_rejects_mismatch() {
        let plan = BootPlan::for_runtime(&test_config());
        let null_bytes = serde_json::to_vec(&base_wire(&Value::Null)).unwrap();
        assert!(plan.check_full_configuration(&null_bytes, false).is_ok());

        let balloon = BalloonConfig {
            amount_mib: 1536,
            deflate_on_oom: true,
            stats_polling_interval_s: 1,
        };
        assert!(
            plan.check_full_configuration_with_balloon(&null_bytes, false, Some(&balloon))
                .is_err()
        );

        let enabled_bytes = serde_json::to_vec(&base_wire(&json!({
            "amount_mib": 1536,
            "deflate_on_oom": true,
            "stats_polling_interval_s": 1
        })))
        .unwrap();
        assert!(
            plan.check_full_configuration(&enabled_bytes, false)
                .is_err()
        );
        assert!(
            plan.check_full_configuration_with_balloon(&enabled_bytes, false, Some(&balloon))
                .is_ok()
        );

        // Omitted stats_polling_interval_s defaults to 0.
        let default_interval_bytes = serde_json::to_vec(&base_wire(&json!({
            "amount_mib": 1536,
            "deflate_on_oom": true
        })))
        .unwrap();
        let balloon_default = BalloonConfig {
            amount_mib: 1536,
            deflate_on_oom: true,
            stats_polling_interval_s: 0,
        };
        assert!(
            plan.check_full_configuration_with_balloon(
                &default_interval_bytes,
                false,
                Some(&balloon_default)
            )
            .is_ok()
        );

        // Unknown fields and mismatched values must fail closed.
        let extra_field = serde_json::to_vec(&base_wire(&json!({
            "amount_mib": 1536,
            "deflate_on_oom": true,
            "stats_polling_interval_s": 1,
            "extra": 1
        })))
        .unwrap();
        assert!(
            plan.check_full_configuration_with_balloon(&extra_field, false, Some(&balloon))
                .is_err()
        );
    }
}
