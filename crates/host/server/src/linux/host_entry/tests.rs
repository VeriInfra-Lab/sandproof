//! Pure deployment refusals; no privileged activation or real TLS listener.
use super::*;
use crate::linux::test_support::settings;
use serde_json::{Value, json};

fn host_settings() -> Value {
    let mut native = settings();
    // Original immutable catalog, not a test/production alternate parser.
    native["host_resources"] = json!({
        "cgroup_parent": "/sys/fs/cgroup/test-only-host",
        "memory_max_bytes": 134_221_824
    });
    let descriptor = json!({
        "template_id": "base", "revision": "r1", "owner": null,
        "kernel": {"path": "/images/kernel", "sha256": "a".repeat(64), "size_bytes": 64},
        "rootfs": {"path": "/images/rootfs", "sha256": "b".repeat(64), "size_bytes": 1024},
        "resources": {"cpu_count": 1, "memory_mib": 128, "host_memory_bytes": 134_221_824, "disk_bytes": 1024},
        "envd_version": "0.9.0",
        "startup": {"workdir": "/home/user", "argv": [], "env_vars": {}, "user": "user"}
    });
    native["templates"] = json!({
        "templates": [descriptor], "aliases": {"default": "base"},
        "compute_limits": {
            "max_vcpus_global": 2, "max_vcpus_per_tenant": 2,
            "max_memory_bytes_global": 536_870_912, "max_memory_bytes_per_tenant": 536_870_912
        }
    });
    let cache = json!({"namespace":native["namespace"],"root":"/fixture/template-cache","max_entries":2,"max_downloads":1,
        "max_entry_bytes":4096,"artifact_bytes":8192,"temporary_bytes":4096,
        "metadata_bytes":282_624,"inode_budget":19});
    native["bounded_host"]["physical_storage"]["host_template_caches"] = json!([cache.clone()]);
    native["chroot_base"] = json!("/fixture/capture/v");
    native["bounded_host"]["physical_storage"]["pools"][0]["chroot_base"] =
        native["chroot_base"].clone();
    native["bounded_host"]["physical_storage"]["service_data"] = json!([
        {"root":"/fixture/capture/s", "owner_uid":0,"peak_bytes":1_073_741_824,"inode_budget":32,"on_demand_capture":true}
    ]);
    native["bounded_host"]["physical_storage"]["filesystem_overhead_inodes"] = json!(4096);
    let mut value = json!({
        "native": native,
        "inbox": {
            "center": {"deployment": "deployment-a", "center": "center-a"},
            "node": {"deployment_id": "deployment-a", "node_id": "host-a", "node_generation": 1},
            "host_epoch": null,
            "max_sessions": 2, "max_operations_per_session": 8, "max_options_bytes": 1024,
            "max_profile_bytes": 4096, "max_manifest_bytes": 16384
        },
        "protected_bootstrap_path": "/fixture/host-bootstrap.json",
        "source_observation": {"max_work_bytes":4096,"max_configuration_bytes":1024,
            "max_executable_bytes":67_108_864,"max_kernel_bytes":268_435_456,"max_disk_bytes":4096,
            "max_material_bytes":1_073_741_824},
        "capture": {"layout_parent":"/fixture/capture", "layout_binding":vec![1_u8;32],
            "state_copy_bytes":1_000_000,"memory_copy_bytes":536_870_912,"disk_copy_bytes":4096,
            "api_timeout_ms":1000,"worker_timeout_ms":300_000,
            "material_project":{"project_id":63801,"hard_bytes":1_073_741_824,"hard_inodes":32,
                "chattr":{"path":"/protected/chattr","sha256":vec![2_u8;32]},
                "lsattr":{"path":"/protected/lsattr","sha256":vec![3_u8;32]}}},
        "internal": {
            "bind": "127.0.0.1:3044", "max_connections": 10,
            "handshake_timeout_ms": 1000, "request_timeout_ms": 5000,
            "tls": {"identity_chain": ["/private/host.der"], "private_key": "/private/host.key",
                "roots": ["/private/root.der"], "center_leaves": ["/private/center.der"]}
        },
        "template_cache": cache,
        "artifact_source": {"address":"127.0.0.1:3045","server_name":"artifact.local",
            "max_connections":1,"handshake_timeout_ms":1000,"request_timeout_ms":5000,
            "download_timeout_ms":60000,"idle_timeout_ms":10000,
            "tls":{"identity_chain":["/private/host.der"],"private_key":"/private/host.key",
                "roots":["/private/root.der"],"artifact_leaves":["/private/artifact.der"]}}
    });
    // The current inbox is one bounded SQL value. Size this controlled
    // deployment from its actual schema, without increasing the total SQL cap.
    let inbox: sandproof_controller_service::LifecycleInboxConfig =
        serde_json::from_value(value["inbox"].clone()).unwrap();
    let original_value_cap = value["native"]["maintenance"]["capacity"]["max_sql_value_bytes"]
        .as_u64()
        .unwrap();
    value["native"]["maintenance"]["capacity"]["max_sql_value_bytes"] =
        json!(original_value_cap.max(inbox.required_bytes()));
    value
}

fn check(value: Value) -> bool {
    serde_json::from_value::<HostConfig>(value).is_ok_and(|config| config.validate_static().is_ok())
}

#[test]
fn sole_host_schema_has_no_public_authorization_or_implicit_modes() {
    // Unknown and duplicate keys are rejected by typed serde, including inside
    // nested settings; no Value/flatten reparse can discard a duplicate.
    for field in ["credentials", "bind", "domain", "request_admission", "mode"] {
        let mut value = host_settings();
        value[field] = json!("not-accepted");
        assert!(!check(value));
    }
    let encoded = serde_json::to_string(&host_settings()).unwrap();
    let duplicate = encoded.replacen(
        "\"max_connections\":10",
        "\"max_connections\":10,\"max_connections\":11",
        1,
    );
    assert!(serde_json::from_str::<HostConfig>(&duplicate).is_err());
}

#[test]
fn host_budget_retains_management_and_destroy_capacity() {
    assert!(check(host_settings()));
    for (path, value) in [
        ("/internal/max_connections", json!(8)),
        ("/internal/max_connections", json!(8193)),
        ("/inbox/max_sessions", json!(0)),
        ("/inbox/max_operations_per_session", json!(7)),
        ("/inbox/max_operations_per_session", json!(129)),
        ("/inbox/max_operations_per_session", json!(9)),
        ("/native/maintenance/max_operations_per_sandbox", json!(0)),
        ("/native/maintenance/max_operations_per_sandbox", json!(7)),
        (
            "/native/maintenance/max_operations_per_sandbox",
            json!(u64::MAX),
        ),
        ("/inbox/max_profile_bytes", json!(0)),
        ("/inbox/max_manifest_bytes", json!(262_145)),
        ("/internal/request_timeout_ms", json!(0)),
    ] {
        let mut settings = host_settings();
        *settings.pointer_mut(path).unwrap() = value;
        assert!(!check(settings));
    }
}

#[test]
fn original_host_requires_explicit_native_operation_bound() {
    let mut value = host_settings();
    value["native"]["maintenance"]
        .as_object_mut()
        .unwrap()
        .remove("max_operations_per_sandbox");
    assert!(!check(value));
}

#[test]
fn stage1_example_initializes_the_original_retained_graph_and_inbox() {
    // Real HostConfig + original SQLite initialization, without Node/VM,
    // provisioning, sockets, guest calls or a parallel budget validator.
    let source = include_str!("../../../../../../deploy/host.example.json");
    let value: Value = serde_json::from_str(source).unwrap();
    let config: HostConfig = serde_json::from_value(value).unwrap();
    let (contract, _) = config.validate_static().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut journal = ControllerJournal::open_complete(
        directory.path().join("controller.db"),
        &config.native.namespace,
        contract.bounded,
        contract.maintenance,
        0,
    )
    .unwrap();
    journal
        .initialize_lifecycle_inbox(config.inbox, config.source_observation, &mut NeverCrash)
        .unwrap();
}

#[test]
fn current_bootstrap_settings_reject_foreign_missing_and_old_shapes() {
    for (pointer, replacement) in [
        ("/inbox/center/deployment", json!("another-deployment")),
        (
            "/protected_bootstrap_path",
            json!("relative/bootstrap.json"),
        ),
        ("/source_observation/max_work_bytes", json!(1023)),
        ("/source_observation/max_configuration_bytes", json!(0)),
    ] {
        let mut value = host_settings();
        *value.pointer_mut(pointer).unwrap() = replacement;
        assert!(!check(value), "accepted invalid current input {pointer}");
    }
    for field in ["max_sandboxes", "operations_per_sandbox"] {
        let mut value = host_settings();
        value["inbox"][field] = json!(4);
        assert!(!check(value), "accepted retired inbox field {field}");
    }
}

#[test]
fn cache_is_one_reserved_source_not_a_static_availability_fallback() {
    let mut value = host_settings();
    value["native"]["templates"]["aliases"] = json!({"base":"base"});
    let config: HostConfig = serde_json::from_value(value).unwrap();
    // The original activation preflight validates the catalog before touching
    // files. Static host checks cover budgets and protocol settings instead.
    assert_eq!(
        validate_config(&config.native).unwrap_err().to_string(),
        "invalid prebuilt template catalog"
    );
    let mut value = host_settings();
    value["template_registrations"] = json!([{ "revision":"base-r1","template_id":"base" }]);
    assert!(!check(value));
    value = host_settings();
    value["template_cache"]["artifact_bytes"] = json!(16384);
    assert!(!check(value));
    value = host_settings();
    value["artifact_source"]["idle_timeout_ms"] = json!(60001);
    assert!(!check(value));
}

#[test]
fn full_retained_inbox_requires_its_original_single_value_reservation() {
    let mut value = host_settings();
    value["inbox"]["max_sessions"] = json!(5);
    value["inbox"]["max_options_bytes"] = json!(4096);
    value["inbox"]["max_manifest_bytes"] = json!(32768);
    let config: HostConfig = serde_json::from_value(value.clone()).unwrap();
    let required = config.inbox.required_bytes();
    // The former single-host fixture's row cap is not a distributed inbox cap.
    assert!(required > 192 * 1024 && required <= 1024 * 1024);
    let original_total = value["native"]["maintenance"]["capacity"]["max_sql_bytes"].clone();
    for cap in [192 * 1024, required - 1, required, 1024 * 1024] {
        value["native"]["maintenance"]["capacity"]["max_sql_value_bytes"] = json!(cap);
        assert_eq!(check(value.clone()), cap >= required);
        assert_eq!(
            value["native"]["maintenance"]["capacity"]["max_sql_bytes"],
            original_total
        );
    }
}

#[test]
fn documented_host_example_uses_the_original_validator_and_rejects_missing_or_old_inputs() {
    let value: Value =
        serde_json::from_str(include_str!("../../../../../../deploy/host.example.json")).unwrap();
    assert!(check(value.clone()));
    let mut insufficient_inodes = value.clone();
    insufficient_inodes["native"]["bounded_host"]["physical_storage"]["filesystem_overhead_inodes"] =
        json!(4096);
    assert!(!check(insufficient_inodes));
    for field in [
        "native",
        "inbox",
        "protected_bootstrap_path",
        "source_observation",
        "capture",
        "internal",
        "template_cache",
        "artifact_source",
    ] {
        let mut missing = value.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(!check(missing), "missing required {field}");
    }
    for field in [
        "credentials",
        "template_registry",
        "internal_build_vms",
        "build_retry_windows",
    ] {
        let mut retired = value.clone();
        retired["native"][field] = json!(true);
        assert!(!check(retired), "retired native input {field}");
    }
    let mut unreserved = value.clone();
    unreserved["template_cache"]["artifact_bytes"] = json!(1);
    assert!(!check(unreserved));
    let config: HostConfig = serde_json::from_value(value).unwrap();
    config
        .native
        .templates
        .as_ref()
        .unwrap()
        .validate()
        .unwrap();
    let (contract, _) = config.validate_static().unwrap();
    let peak = contract
        .bounded
        .physical_storage
        .unwrap()
        .peak_bytes()
        .unwrap();
    assert!(peak.checked_mul(2).unwrap() < 200 * 1024 * 1024 * 1024);
}

#[test]
fn capture_requires_same_original_layout_and_reserved_material_project() {
    assert!(check(host_settings()));
    for (pointer, replacement) in [
        ("/capture/layout_parent", json!("/foreign/layout")),
        (
            "/native/bounded_host/physical_storage/service_data/0/on_demand_capture",
            json!(false),
        ),
        ("/capture/material_project/project_id", json!(0)),
        (
            "/capture/material_project/hard_bytes",
            json!(1_073_741_825_u64),
        ),
        ("/capture/material_project/hard_inodes", json!(33)),
        (
            "/capture/material_project/chattr/path",
            json!("relative/chattr"),
        ),
        ("/capture/worker_timeout_ms", json!(999)),
    ] {
        let mut value = host_settings();
        *value.pointer_mut(pointer).unwrap() = replacement;
        assert!(
            !check(value),
            "accepted unsupported capture input {pointer}"
        );
    }
}

#[test]
fn checkpoint_validation_requires_an_exact_isolated_native_pin() {
    let mut config = host_settings();
    assert!(check(config.clone()));
    config["checkpoint_save"] = json!({
        "root": "/private/checkpoint-materials",
        "revision": "unapproved-checkpoint-r1",
        "scope": "workspace",
        "template": vec![1; 32],
        "tool": vec![2; 32],
        "native_pin": "startup",
        "local_descriptor_digest": vec![9; 32],
        "max_checkpoints": 8,
        "max_bytes": 1024,
        "stream_timeout_ms": 2000,
    });
    assert!(!check(config.clone()));
    config["checkpoint_save"]["isolated_validation"] = json!({
        "deployment": "deployment-a", "tenant": 1, "descriptor_digest": vec![7; 32],
    });
    assert!(!check(config.clone()));
    config["native"]["hot_fanout"] = json!({
        "template": {"descriptor_digest": vec![9; 32], "checkpoint_id": "startup", "max_branches": 1,
                     "checkpoint_bootstrap": true, "checkpoint_scope": "workspace"},
        "max_batches": 1, "max_branches_per_vm": 1,
    });
    assert!(check(config.clone()));
    config["checkpoint_preparation"] = json!({
        "root": "/private/checkpoint-materials", "stream_timeout_ms": 2000,
    });
    assert!(check(config.clone()));
    for (path, replacement) in [
        (
            "/native/hot_fanout/template/descriptor_digest",
            json!(vec![8; 32]),
        ),
        (
            "/checkpoint_save/isolated_validation/deployment",
            json!("another-deployment"),
        ),
        ("/checkpoint_save/native_pin", json!("replaced-startup")),
        (
            "/checkpoint_preparation/root",
            json!("/private/different-materials"),
        ),
    ] {
        let mut changed = config.clone();
        *changed.pointer_mut(path).unwrap() = replacement;
        assert!(!check(changed));
    }
    let scope = sandproof_protocol::checkpoint::host::WHOLE_ROOT_SCOPE;
    config["checkpoint_save"]["scope"] = json!(scope);
    config["native"]["hot_fanout"]["template"]["checkpoint_scope"] = json!(scope);
    config["checkpoint_save"]["template"] = json!(vec![7; 32]);
    assert!(!check(config.clone()));
    config["checkpoint_preparation"]["material_versions"] = json!([{
        "key": {"template_revision": "unapproved-checkpoint-r1", "template": vec![7; 32],
                "scope": scope, "tool": vec![2; 32]},
        "format": "whole_root_v1", "writer_runtime": vec![6; 32], "base": vec![3; 32],
        "mount_rules": vec![4; 32], "capture_policy": vec![5; 32], "verified_readers": [],
    }]);
    config["checkpoint_preparation"]["readers"] = json!([{
        "revision": "unapproved-checkpoint-r1", "descriptor": vec![7; 32], "runtime": vec![6; 32],
    }]);
    assert!(check(config.clone()));
    config["checkpoint_preparation"]["readers"][0]["runtime"] = json!(vec![8; 32]);
    assert!(!check(config));
}

#[test]
fn switching_save_writer_keeps_the_original_node_marker() {
    let mut original = host_settings();
    let enrolled = |value| {
        json!({
            "descriptor_digest": vec![value; 32], "checkpoint_id": "startup",
            "max_branches": 1, "checkpoint_bootstrap": true, "checkpoint_scope": "workspace",
        })
    };
    let primary = enrolled(9);
    let retained = enrolled(10);
    original["native"]["hot_fanout"] = json!({
        "template": primary, "retained_templates": [retained],
        "max_batches": 1, "max_branches_per_vm": 1,
    });
    original["checkpoint_save"] = json!({
        "root": "/private/checkpoint-materials", "revision": "first-writer", "scope": "workspace",
        "template": vec![7; 32], "tool": vec![2; 32], "native_pin": "startup",
        "local_descriptor_digest": vec![9; 32], "max_checkpoints": 8, "max_bytes": 1024,
        "stream_timeout_ms": 2000,
        "isolated_validation": {
            "deployment": "deployment-a", "tenant": 1, "descriptor_digest": vec![7; 32],
        },
    });
    let marker = |settings| {
        let config: HostConfig = serde_json::from_value(settings).unwrap();
        let (contract, _) = config.validate_static().unwrap();
        let node = node_configuration(&config.native, contract.bounded);
        serde_json::to_vec(&(1_u32, node)).unwrap()
    };

    let mut upgraded = original.clone();
    let saved = &mut upgraded["checkpoint_save"];
    saved["revision"] = json!("retained-writer");
    saved["local_descriptor_digest"] = json!(vec![10; 32]);
    saved["template"] = json!(vec![8; 32]);
    saved["isolated_validation"]["descriptor_digest"] = json!(vec![8; 32]);
    assert_eq!(marker(original.clone()), marker(upgraded.clone()));

    let mut reordered = upgraded.clone();
    reordered["native"]["hot_fanout"]["template"] = retained;
    reordered["native"]["hot_fanout"]["retained_templates"] = json!([primary]);
    assert_ne!(marker(original), marker(reordered));

    upgraded["checkpoint_save"]["local_descriptor_digest"] = json!(vec![11; 32]);
    assert!(!check(upgraded));
}

#[test]
fn cache_retirement_protects_active_dependencies_across_revision_names() {
    let mut settings = host_settings();
    let pin = |digest| {
        json!({
            "descriptor_digest": vec![digest; 32], "checkpoint_id": "startup",
            "max_branches": 1, "checkpoint_bootstrap": true, "checkpoint_scope": "workspace",
        })
    };
    settings["native"]["hot_fanout"] = json!({
        "template": pin(9), "retained_templates": [pin(10)],
        "max_batches": 1, "max_branches_per_vm": 1,
    });
    settings["checkpoint_save"] = json!({
        "root": "/private/checkpoint-materials", "revision": "writer-alias", "scope": "workspace",
        "template": vec![8; 32], "tool": vec![2; 32], "native_pin": "startup",
        "local_descriptor_digest": vec![10; 32], "max_checkpoints": 8, "max_bytes": 1024,
        "stream_timeout_ms": 2000,
        "isolated_validation": {
            "deployment": "deployment-a", "tenant": 1, "descriptor_digest": vec![8; 32],
        },
    });
    settings["checkpoint_preparation"] = json!({
        "root": "/private/checkpoint-materials", "stream_timeout_ms": 2000,
        "readers": [{"revision": "reader-alias", "descriptor": vec![7; 32], "runtime": vec![6; 32]}],
    });
    let mut config: HostConfig = serde_json::from_value(settings).unwrap();
    let (contract, _) = config.validate_static().unwrap();
    let mut node = node_configuration(&config.native, contract.bounded);
    let static_digest = config.native.templates.as_ref().unwrap().templates[0]
        .canonical_digest()
        .unwrap();
    let protected = protected_cache_descriptors(&config, &node).unwrap();
    assert_eq!(protected, [[8; 32], [10; 32], [7; 32], static_digest]);
    assert_eq!(
        node.hot_fanout_template.as_ref().unwrap().descriptor_digest,
        [9; 32]
    );

    let path = config
        .template_cache
        .root
        .join("artifacts/original/rootfs.ext4");
    let original_bootstrap = std::mem::replace(&mut node.rootfs, path.clone());
    assert!(protected_cache_descriptors(&config, &node).is_err());
    node.rootfs = original_bootstrap;
    let original_registration =
        std::mem::replace(&mut config.protected_bootstrap_path, path.clone());
    assert!(protected_cache_descriptors(&config, &node).is_err());
    config.protected_bootstrap_path = original_registration;
    config.native.templates.as_mut().unwrap().templates[0]
        .rootfs
        .path = path;
    assert!(protected_cache_descriptors(&config, &node).is_err());
}

#[allow(
    dead_code,
    reason = "original fixture includes lifecycle/recovery test capabilities"
)]
#[path = "../../../../controller/service/tests/support/lifecycle_application.rs"]
pub(super) mod current;
#[path = "../../../../../shared/internal-rpc/tests/support/tls.rs"]
pub(super) mod tls;

#[path = "tests/registered_create.rs"]
mod registered_create;
