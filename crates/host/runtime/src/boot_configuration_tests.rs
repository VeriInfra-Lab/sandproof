//! Independent wire fixtures for the fixed dependency's visible GET shape.
//! No VM, CPU compatibility or source provenance is synthesized by these tests.
use super::*;
use crate::RuntimeConfig;
use serde_json::{Value, json};

fn config(networked: bool) -> RuntimeConfig {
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
        memory_mib: 768,
        host_resources: None,
        private_netns: networked.then(|| "/run/netns/original".into()),
        access_token_hash: networked.then(|| "a".repeat(128)),
    }
}

fn wire(networked: bool) -> Value {
    json!({
        "balloon":null,
        "boot-source":{"kernel_image_path":"/vmlinux","initrd_path":null,
            "boot_args":"console=ttyS0 reboot=k panic=1 pci=off"},
        "cpu-config":null,
        "drives":[{"drive_id":"rootfs","partuuid":null,"is_root_device":true,
            "cache_type":"Unsafe","is_read_only":false,"path_on_host":"/rootfs.ext4",
            "rate_limiter":null,"io_engine":"Sync","socket":null}],
        "entropy":{"rate_limiter":null},"logger":null,
        "machine-config":{"vcpu_count":2,"mem_size_mib":768,"smt":false,
            "track_dirty_pages":false,"huge_pages":"None"},
        "memory-hotplug":null,"metrics":null,
        "mmds-config":if networked {json!({"version":"V2","network_interfaces":["eth0"],
            "ipv4_address":"169.254.169.254","imds_compat":false})} else {Value::Null},
        "network-interfaces":if networked {json!([{"iface_id":"eth0","host_dev_name":"tap0",
            "guest_mac":"06:00:ac:10:00:02","mtu":null,"rx_rate_limiter":null,
            "tx_rate_limiter":null}])} else {json!([])},
        "pmem":[],"vsock":null
    })
}

fn check(config: &RuntimeConfig, value: &Value) -> Result<(), RuntimeError> {
    BootPlan::for_runtime(config)
        .check_full_configuration(&serde_json::to_vec(value).unwrap(), false)
}

#[test]
fn legacy_mmio_launch_readback_and_digest_require_the_same_boot_profile() {
    let ordinary = config(true);
    let mut legacy = ordinary.clone();
    legacy.workcheckpoint_legacy_mmio = true;
    let plan = BootPlan::for_hot_fanout(&legacy);
    assert_eq!(plan, BootPlan::for_runtime(&legacy));
    assert_ne!(
        plan.digest().unwrap(),
        BootPlan::for_hot_fanout(&ordinary).digest().unwrap()
    );
    let mut launch_args = None;
    plan.configure(|path, body| {
        if path == "/boot-source" {
            launch_args = Some(body["boot_args"].clone());
        }
        Ok(())
    })
    .unwrap();
    let mut report = wire(true);
    report["vsock"] = json!({"guest_cid": 3, "uds_path": "/fanout.vsock"});
    let old_hot = report.clone();
    report["boot-source"]["boot_args"] = json!("console=ttyS0 reboot=k panic=1 pci=off acpi=off");
    assert_eq!(
        launch_args,
        Some(report["boot-source"]["boot_args"].clone())
    );
    assert!(check(&legacy, &report).is_ok());
    assert!(check(&legacy, &old_hot).is_err());
    assert!(check(&ordinary, &report).is_err());
    let mut memcg = legacy.clone();
    memcg.workcheckpoint_kernel = Some(crate::WorkcheckpointKernel::MemcgStableV1);
    let memcg_plan = BootPlan::for_hot_fanout(&memcg);
    assert_eq!(memcg_plan, BootPlan::for_runtime(&memcg));
    assert_ne!(memcg_plan.digest().unwrap(), plan.digest().unwrap());
    assert!(check(&memcg, &report).is_ok());
    assert!(check(&memcg, &old_hot).is_err());
    let mut memcg_launch_args = None;
    memcg_plan
        .configure(|path, body| {
            if path == "/boot-source" {
                memcg_launch_args = Some(body["boot_args"].clone());
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(memcg_launch_args, launch_args);
    assert_eq!(
        serde_json::from_value::<RuntimeConfig>(serde_json::to_value(&memcg).unwrap()).unwrap(),
        memcg
    );
    memcg.workcheckpoint_legacy_mmio = false;
    assert!(crate::Runtime::validate_physical_values(&memcg).is_err());
    assert!(
        BootPlan::for_hot_fanout(&ordinary)
            .check_full_configuration(&serde_json::to_vec(&old_hot).unwrap(), false)
            .is_ok()
    );
    let saved_ordinary = serde_json::to_value(&ordinary).unwrap();
    assert!(saved_ordinary.get("workcheckpoint_legacy_mmio").is_none());
    assert!(saved_ordinary.get("workcheckpoint_kernel").is_none());
    let saved_legacy = serde_json::to_value(&legacy).unwrap();
    assert!(saved_legacy.get("workcheckpoint_kernel").is_none());
    assert_eq!(
        serde_json::from_value::<RuntimeConfig>(saved_ordinary).unwrap(),
        ordinary
    );
}

#[test]
fn legacy_snapshot_requires_the_protected_plan_and_exact_restored_readback() {
    use crate::linux::snapshot_restore::require_snapshot_boot_plan;
    let ordinary = config(true);
    let mut protected = ordinary.clone();
    protected.workcheckpoint_legacy_mmio = true;
    let plan = BootPlan::for_runtime(&protected);
    let digest = plan.digest().unwrap();
    assert!(require_snapshot_boot_plan(&protected, Some(digest)).is_ok());
    assert!(require_snapshot_boot_plan(&protected, None).is_err());
    let old = BootPlan::for_hot_fanout(&ordinary).digest().unwrap();
    assert!(require_snapshot_boot_plan(&protected, Some(old)).is_err());
    assert!(require_snapshot_boot_plan(&ordinary, Some(digest)).is_err());
    assert!(require_snapshot_boot_plan(&ordinary, None).is_ok());
    let mut changed = protected.clone();
    changed.memory_mib += 1;
    assert!(require_snapshot_boot_plan(&changed, Some(digest)).is_err());

    let mut restored = wire(true);
    restored["boot-source"]["boot_args"] = json!("console=ttyS0 reboot=k panic=1 pci=off acpi=off");
    restored["vsock"] = json!({"guest_cid": 3, "uds_path": "/fanout.vsock"});
    restored["machine-config"]["track_dirty_pages"] = json!(true);
    let observe =
        |wire: &Value| plan.check_full_configuration(&serde_json::to_vec(wire).unwrap(), true);
    assert!(observe(&restored).is_ok());
    let mut wrong_port = restored.clone();
    wrong_port["vsock"]["guest_cid"] = json!(4);
    assert!(observe(&wrong_port).is_err());
    restored["boot-source"]["boot_args"] = wire(true)["boot-source"]["boot_args"].clone();
    assert!(observe(&restored).is_err());
}

#[test]
fn visible_fixed_get_matches_the_actual_boot_plan_with_and_without_network() {
    for networked in [false, true] {
        let config = config(networked);
        assert!(check(&config, &wire(networked)).is_ok());
        assert!(check(&config, &wire(!networked)).is_err());
        let mut changed = config.clone();
        changed.vcpu_count = 4;
        assert!(check(&changed, &wire(networked)).is_err());
        changed = config.clone();
        changed.memory_mib += 1;
        assert!(check(&changed, &wire(networked)).is_err());
    }
}

#[test]
fn changed_machine_boot_drive_network_and_mmds_fields_are_refused() {
    let config = config(true);
    for (pointer, value) in [
        ("/machine-config/vcpu_count", json!(4)),
        ("/machine-config/mem_size_mib", json!(769)),
        ("/machine-config/smt", json!(true)),
        ("/machine-config/track_dirty_pages", json!(true)),
        ("/machine-config/huge_pages", json!("2M")),
        ("/boot-source/kernel_image_path", json!("/other-kernel")),
        ("/boot-source/initrd_path", json!("/initrd")),
        ("/boot-source/boot_args", json!("console=ttyS0")),
        ("/drives/0/drive_id", json!("other")),
        ("/drives/0/partuuid", json!("other")),
        ("/drives/0/is_root_device", json!(false)),
        ("/drives/0/cache_type", json!("Writeback")),
        ("/drives/0/is_read_only", json!(true)),
        ("/drives/0/path_on_host", json!("/other-disk")),
        ("/drives/0/rate_limiter", json!({})),
        ("/drives/0/io_engine", json!("Async")),
        ("/drives/0/socket", json!("/socket")),
        ("/network-interfaces/0/iface_id", json!("eth1")),
        ("/network-interfaces/0/host_dev_name", json!("tap1")),
        (
            "/network-interfaces/0/guest_mac",
            json!("06:00:ac:10:00:03"),
        ),
        ("/network-interfaces/0/mtu", json!(1500)),
        ("/network-interfaces/0/rx_rate_limiter", json!({})),
        ("/network-interfaces/0/tx_rate_limiter", json!({})),
        ("/mmds-config/version", json!("V1")),
        ("/mmds-config/network_interfaces", json!(["eth1"])),
        ("/mmds-config/ipv4_address", json!("169.254.169.253")),
        ("/mmds-config/imds_compat", json!(true)),
    ] {
        let mut changed = wire(true);
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(check(&config, &changed).is_err(), "accepted {pointer}");
    }
    let mut changed = wire(true);
    changed["machine-config"]["cpu_template"] = json!("T2");
    assert!(check(&config, &changed).is_err());
}

#[test]
fn restored_profile_only_accepts_tracking_when_its_intent_requested_it() {
    let config = config(true);
    let plan = BootPlan::for_runtime(&config);
    let mut restored = wire(true);
    restored["machine-config"]["track_dirty_pages"] = json!(true);
    let restored_bytes = serde_json::to_vec(&restored).unwrap();
    assert!(plan.check_full_configuration(&restored_bytes, true).is_ok());
    assert!(
        plan.check_full_configuration(&restored_bytes, false)
            .is_err()
    );
    assert!(
        plan.check_full_configuration(&serde_json::to_vec(&wire(true)).unwrap(), true)
            .is_err()
    );
}

#[test]
fn unsupported_extra_devices_unknown_fields_and_duplicate_keys_are_refused() {
    let config = config(true);
    for field in [
        "balloon",
        "cpu-config",
        "logger",
        "metrics",
        "vsock",
        "entropy",
        "memory-hotplug",
    ] {
        let mut changed = wire(true);
        changed[field] = json!({});
        assert!(check(&config, &changed).is_err(), "accepted {field}");
    }
    for field in ["drives", "network-interfaces"] {
        let mut changed = wire(true);
        let extra = changed[field][0].clone();
        changed[field].as_array_mut().unwrap().push(extra);
        assert!(check(&config, &changed).is_err(), "accepted extra {field}");
        changed[field] = json!([]);
        assert!(
            check(&config, &changed).is_err(),
            "accepted missing {field}"
        );
    }
    for pointer in [
        "",
        "/boot-source",
        "/machine-config",
        "/drives/0",
        "/network-interfaces/0",
        "/mmds-config",
    ] {
        let mut changed = wire(true);
        changed
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("extra".into(), json!(null));
        assert!(
            check(&config, &changed).is_err(),
            "accepted extra field at {pointer}"
        );
    }
    let mut changed = wire(true);
    changed["entropy"] = Value::Null;
    assert!(check(&config, &changed).is_err(), "accepted null entropy");
    changed["entropy"] = json!({"rate_limiter": null, "extra": 1});
    assert!(
        check(&config, &changed).is_err(),
        "accepted extra entropy field"
    );
    let mut changed = wire(true);
    changed["pmem"] = json!([null]);
    assert!(check(&config, &changed).is_err());
    let original = serde_json::to_string(&wire(true)).unwrap();
    for (old, duplicate) in [
        ("\"vcpu_count\":2", "\"vcpu_count\":2,\"vcpu_count\":4"),
        ("\"balloon\":null", "\"balloon\":null,\"balloon\":null"),
    ] {
        let changed = original.replacen(old, duplicate, 1);
        assert_ne!(changed, original);
        assert!(
            BootPlan::for_runtime(&config)
                .check_full_configuration(changed.as_bytes(), false)
                .is_err()
        );
    }
}

#[test]
fn malformed_truncated_and_missing_required_reply_fields_are_refused() {
    let plan = BootPlan::for_runtime(&config(true));
    for bytes in [b"".as_slice(), b"{", b"null", b"[]"] {
        assert!(plan.check_full_configuration(bytes, false).is_err());
    }
    assert!(
        plan.check_full_configuration(&vec![b' '; 1_048_577], false)
            .is_err()
    );
    for field in [
        "boot-source",
        "machine-config",
        "drives",
        "network-interfaces",
        "balloon",
        "memory-hotplug",
    ] {
        let mut changed = wire(true);
        changed.as_object_mut().unwrap().remove(field);
        assert!(
            check(&config(true), &changed).is_err(),
            "accepted missing {field}"
        );
    }
}

#[test]
fn hot_fanout_visible_get_requires_the_exact_reserved_cid_and_socket_path() {
    let config = config(true);
    let hot = BootPlan::for_hot_fanout(&config);
    let check_hot =
        |report: &Value| hot.check_full_configuration(&serde_json::to_vec(report).unwrap(), false);
    let mut report = wire(true);
    assert!(check_hot(&report).is_err());
    report["vsock"] = json!({"guest_cid": 3, "uds_path": "/fanout.vsock"});
    assert!(check_hot(&report).is_ok());
    assert!(check(&config, &report).is_err());
    report["machine-config"]["track_dirty_pages"] = json!(true);
    assert!(check_hot(&report).is_err());
    assert!(
        hot.check_full_configuration(&serde_json::to_vec(&report).unwrap(), true)
            .is_ok()
    );
    let mut without_device = report.clone();
    without_device["vsock"] = Value::Null;
    assert!(
        hot.check_full_configuration(&serde_json::to_vec(&without_device).unwrap(), true)
            .is_err()
    );
    report["machine-config"]["track_dirty_pages"] = json!(false);
    for candidate in [
        json!({"guest_cid": 4, "uds_path": "/fanout.vsock"}),
        json!({"guest_cid": 3, "uds_path": "/not-fanout.vsock"}),
        json!({"guest_cid": 3, "uds_path": "/fanout.vsock", "vsock_id": null}),
    ] {
        report["vsock"] = candidate;
        assert!(check_hot(&report).is_err());
    }
    report.as_object_mut().unwrap().remove("vsock");
    assert!(check_hot(&report).is_err());
    assert!(check(&config, &report).is_err());
}
