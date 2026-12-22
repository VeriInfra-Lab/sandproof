//! Read-only center assembly. No Redis/KVM/real gateway acceptance is claimed.
use super::*;
use crate::test_tls as tls;
use sandproof_controller_service::templates::{ResourceShape, TemplateArtifact, TemplateBinding};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
};

#[test]
fn assembly_errors_expose_only_their_fixed_diagnostic_category() {
    let categories = [
        (
            AssemblyError::ProtectedInput,
            "protected center input rejected",
        ),
        (
            AssemblyError::InvalidConfiguration,
            "invalid center deployment configuration",
        ),
        (
            AssemblyError::InvalidTls,
            "invalid registered center TLS material",
        ),
        (
            AssemblyError::IncompleteTemplateRegistration,
            "incomplete trusted template registration",
        ),
        (
            AssemblyError::InvalidPublicBoundary,
            "invalid public center boundary",
        ),
    ];
    for (error, expected) in categories {
        assert_eq!(error.as_str(), expected);
        assert_eq!(error.to_string(), expected);
    }
}

struct Fixture {
    root: tempfile::TempDir,
    owner: u32,
    config: Value,
}
fn write_private(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
fn private_directory(path: &Path) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let owner = fs::metadata(root.path()).unwrap().uid();
        let path = |name: &str| root.path().join(name);
        let tls = tls::certificates_with_dual_roles();
        write_private(&path("center.der"), tls.center.certificate.der());
        write_private(&path("center-key.der"), &tls.center.key.serialize_der());
        write_private(&path("ca.der"), tls.ca.der());
        write_private(&path("host.der"), tls.host.certificate.der());
        write_private(
            &path("token.key"),
            b"center-token-config-fixture-only-secret-00001",
        );
        private_directory(&path("writer"));
        private_directory(&path("registry"));
        private_directory(&path("registry/inbox"));
        private_directory(&path("registry/artifacts"));
        let binding = TemplateBinding {
            guest: None,
            template_id: "base".into(),
            revision: "r1".into(),
            owner: None,
            kernel: TemplateArtifact {
                path: "/trusted-host/kernel".into(),
                sha256: "1".repeat(64),
                size_bytes: 4096,
            },
            rootfs: TemplateArtifact {
                path: "/trusted-host/rootfs".into(),
                sha256: "2".repeat(64),
                size_bytes: 1024 * 1024 * 1024,
            },
            resources: ResourceShape {
                cpu_count: 1,
                memory_mib: 128,
                host_memory_bytes: 129 * 1024 * 1024,
                disk_bytes: 1024 * 1024 * 1024,
            },
            envd_version: "0.9.0".into(),
            startup: None,
        };
        let resources = json!({"instances":4,"cpu":4,"memory_bytes":516*1024*1024u64,"disk_bytes":4*1024*1024*1024u64});
        let config = json!({
            "deployment_id":"assembly-fixture","center_id":"center","bind":"127.0.0.1:3000","domain":"sandbox.test",
            "credentials":[{"tenant":1,"secret":"center-config-user-fixture-only-key-0001"}],
            "data_token_key":path("token.key"),"max_timeout_secs":300,"max_lifetime_secs":3600,
            "startup_timeout_secs":300,"reply_timeout_ms":1000,"poll_interval_ms":10,"expiry_scan_ms":1000,
            "node_observation":{"health_window_ms":5000,"max_clock_skew_ms":100},
            "public_ipv4_enabled":false,"request_admission":{"max_pending_requests":8,"control_reserve":2},
            "data_transfer":{"file_upload_bytes":1_048_576,"file_download_bytes":1_048_576,"command_input_bytes":65_536,
                "rpc_request_bytes":65_536,"rpc_response_bytes":65_536,"max_transfers":8,"max_transfers_per_vm":4,
                "control_reserve":1,"request_idle_seconds":5,"file_idle_seconds":5,"write_idle_seconds":5},
            "redis":{"address":"127.0.0.1:6379","username":"center-fixture","password":"redis-config-fixture-only-key",
                "max_block_bytes":8_388_608,"memory_bytes":67_108_864,"operation_timeout_ms":1000,"writer_root":path("writer")},
            "tls":{"certificate_chain_der":[path("center.der")],"private_key_der":path("center-key.der"),
                "trusted_roots_der":[path("ca.der")],"max_connections":12,"handshake_timeout_ms":500,"request_timeout_ms":1000},
            "bounds":{"max_nodes":2,"max_templates_per_node":4,"max_sandboxes":4,"operations_per_sandbox":4,"max_options_bytes":4096,"result_retention_ms":300_000,"platform":resources},
            "tenants":[{"tenant":"1","limit":resources}],
            "nodes":[{"registration":{"identity":{"deployment_id":"assembly-fixture","node_id":"host-a","node_generation":1},
                "role":"runtime","limit":resources,"mode":"accepting","healthy_until_ms":0,"free":{"instances":0,"cpu":0,"memory_bytes":0,"disk_bytes":0},
                "templates":[],"protocol_version":2,"retention_slots":4},
                "address":"127.0.0.1:9000","server_name":"host.test","peer_certificates_der":[path("host.der")]}],
            "template_registry":{"root":path("registry"),"max_templates_global":8,"max_templates_per_tenant":4,
                "max_artifact_bytes_global":16*1024*1024*1024u64,"max_artifact_bytes_per_tenant":8*1024*1024*1024u64,"validation_timeout_secs":30},
            "metadata_budget":{"max_certificate_bytes":65_536},
            "private_builds":null,
            "private_build_boundary":null,
            "templates":{"templates":[binding],"aliases":{"default":"base"},"compute_limits":{
                "max_vcpus_global":4,"max_vcpus_per_tenant":4,
                "max_memory_bytes_global":516*1024*1024u64,"max_memory_bytes_per_tenant":516*1024*1024u64}},
            "template_registrations":[{"revision":"base-r1","template_id":"base"}]
            ,"artifact_service":{"bind":"127.0.0.1:9100","server_name":"center.test","tls":{"certificate_chain_der":[path("center.der")],
                "private_key_der":path("center-key.der"),"trusted_roots_der":[path("ca.der")]},
                "max_connections":4,"handshake_timeout_ms":500,"request_timeout_ms":1000,"stream_timeout_ms":60000}
        });
        Self {
            root,
            owner,
            config,
        }
    }
    fn load(&self, config: &Value) -> Result<CenterAssemblyInputs, AssemblyError> {
        let path = self.root.path().join("center.json");
        write_private(&path, &serde_json::to_vec(config).unwrap());
        CenterAssemblyInputs::load(&path, self.owner)
    }
    fn with_checkpoint_save(&self) -> Value {
        let mut config = self.config.clone();
        let descriptor = &mut config["templates"]["templates"][0];
        descriptor["owner"] = json!(1);
        let descriptor: TemplateBinding = serde_json::from_value(descriptor.clone()).unwrap();
        config["checkpoint_save"] = json!({
            "revision": "base-r1", "scope": "workspace", "storage_bytes": 100,
            "limits": {"max_operations": 8, "max_storage_bytes_per_owner": 100,
                "max_executions_per_owner": 1, "default_retention_ms": 3000,
                "max_retention_ms": 4000, "result_retention_ms": 2000},
            "isolated_validation": {"deployment": "assembly-fixture", "tenant": 1,
                "descriptor_digest": descriptor.canonical_digest().unwrap()},
        });
        config
    }

    fn with_private_builds(&self) -> Value {
        let mut config = self.config.clone();
        let mut builder = config["templates"]["templates"][0].clone();
        builder["template_id"] = json!("builder-base");
        config["templates"]["templates"]
            .as_array_mut()
            .unwrap()
            .push(builder);
        config["template_registrations"]
            .as_array_mut()
            .unwrap()
            .push(json!({"revision":"builder-r1","template_id":"builder-base"}));
        let tls = tls::certificates_with_dual_roles();
        write_private(
            &self.root.path().join("builder.der"),
            tls.other.certificate.der(),
        );
        // A different valid leaf pin suffices for assembly; actual peer trust
        // against its issuer is tested by the transport, not invented here.
        let mut node = config["nodes"][0].clone();
        node["registration"]["identity"]["node_id"] = json!("host-builder");
        node["registration"]["role"] = json!("builder");
        node["address"] = json!("127.0.0.1:9001");
        node["server_name"] = json!("other.test");
        node["peer_certificates_der"] = json!([self.root.path().join("builder.der")]);
        config["nodes"].as_array_mut().unwrap().push(node);
        write_private(
            &self.root.path().join("build.key"),
            b"private-build-config-test-credential-0001",
        );
        config["private_builds"] = json!({"windows":{"max_open_windows":2,"max_duration_ms":60000},
            "window_duration_ms":5000,"max_anchors":1,"builder_revision":"builder-r1",
            "policy":{"max_timeout_secs":600,"max_lifetime_secs":900,
                      "startup_timeout_secs":30,"public_ipv4_enabled":true}});
        config["private_build_boundary"] = json!({"bind":"127.0.0.1:9200","backend_address":"127.0.0.1:9201",
            "credential_file":self.root.path().join("build.key"),"request_timeout_ms":60000,
            "max_request_bytes":65536,"max_response_bytes":409_600});
        config
    }
}

#[test]
fn documented_center_example_loads_with_operator_material_through_the_original_validator() {
    let fixture = Fixture::new();
    let mut example: Value =
        serde_json::from_str(include_str!("../../../../../deploy/center.example.json")).unwrap();
    // The example has intentionally empty credentials and no private keys.
    // Supply ONLY operator material from the existing protected/TLS fixture;
    // retain its complete shape, identity, bounds, timings and registrations.
    example["credentials"][0]["secret"] = fixture.config["credentials"][0]["secret"].clone();
    example["redis"]["password"] = fixture.config["redis"]["password"].clone();
    example["redis"]["writer_root"] = fixture.config["redis"]["writer_root"].clone();
    example["data_token_key"] = fixture.config["data_token_key"].clone();
    example["template_registry"]["root"] = fixture.config["template_registry"]["root"].clone();
    for field in [
        "certificate_chain_der",
        "private_key_der",
        "trusted_roots_der",
    ] {
        example["tls"][field] = fixture.config["tls"][field].clone();
        example["artifact_service"]["tls"][field] =
            fixture.config["artifact_service"]["tls"][field].clone();
    }
    example["nodes"][0]["peer_certificates_der"] =
        fixture.config["nodes"][0]["peer_certificates_der"].clone();
    let result = fixture.load(&example);
    assert!(result.is_ok(), "original validator: {:?}", result.err());
    for field in [
        "center_id",
        "nodes",
        "artifact_service",
        "node_observation",
        "private_builds",
        "private_build_boundary",
    ] {
        let mut missing = example.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(fixture.load(&missing).is_err(), "missing {field}");
    }
    let mut unknown = example.clone();
    unknown["mode"] = json!("legacy");
    assert!(fixture.load(&unknown).is_err());
    let mut missing_slot = example.clone();
    missing_slot["nodes"][0]["registration"]
        .as_object_mut()
        .unwrap()
        .remove("retention_slots");
    assert!(fixture.load(&missing_slot).is_err());
    let mut fake_healthy = example.clone();
    fake_healthy["nodes"][0]["registration"]["healthy_until_ms"] = json!(60_000);
    assert!(fixture.load(&fake_healthy).is_err());
    example["credentials"][0]["secret"] = json!("");
    assert!(fixture.load(&example).is_err());
}

#[test]
fn registered_static_template_loads_with_no_capacity_for_build_artifacts() {
    let fixture = Fixture::new();
    let mut config = fixture.config.clone();
    config["template_registry"]["max_templates_global"] = json!(1);
    config["template_registry"]["max_templates_per_tenant"] = json!(1);
    config["template_registry"]["max_artifact_bytes_global"] = json!(1);
    config["template_registry"]["max_artifact_bytes_per_tenant"] = json!(1);
    let loaded = fixture.load(&config).unwrap();
    assert!(loaded.private_build_boundary.is_none());
    assert!(loaded.provisioning.metadata.registry().records().is_empty());
    let registered = loaded.provisioning.metadata.static_artifacts().unwrap();
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].1.rootfs.size_bytes, 1024 * 1024 * 1024);
}

#[test]
fn private_build_capability_is_explicit_role_bound_and_uses_the_registered_digest() {
    let fixture = Fixture::new();
    let config = fixture.with_private_builds();
    let loaded = fixture.load(&config).unwrap();
    let private = loaded.provisioning.metadata.private_build_config().unwrap();
    let binding: TemplateBinding =
        serde_json::from_value(config["templates"]["templates"][1].clone()).unwrap();
    assert_eq!(private.builder_digest, binding.canonical_digest().unwrap());
    assert!(loaded.private_build_boundary.is_some());
    let mut missing = config.clone();
    missing["private_builds"]
        .as_object_mut()
        .unwrap()
        .insert("builder_digest".into(), json!(vec![0; 32]));
    assert!(fixture.load(&missing).is_err());
    for path in ["private_builds", "private_build_boundary"] {
        let mut changed = config.clone();
        changed[path] = Value::Null;
        assert!(fixture.load(&changed).is_err());
        changed.as_object_mut().unwrap().remove(path);
        assert!(fixture.load(&changed).is_err());
    }
    for revision in ["missing", "base-r1"] {
        let mut changed = config.clone();
        changed["private_builds"]["builder_revision"] = json!(revision);
        assert!(fixture.load(&changed).is_err());
    }
    let mut no_builder = config.clone();
    no_builder["nodes"][1]["registration"]["role"] = json!("runtime");
    assert!(fixture.load(&no_builder).is_err());
}

#[test]
fn private_build_transport_preserves_large_input_bounds_and_refuses_unsafe_boundaries() {
    let fixture = Fixture::new();
    let config = fixture.with_private_builds();
    for bytes in [65536_u64, 16 * 1024 * 1024 * 1024 + 64 * 1024] {
        let mut changed = config.clone();
        changed["private_build_boundary"]["max_request_bytes"] = json!(bytes);
        assert!(fixture.load(&changed).is_ok());
    }
    for (field, value) in [
        ("bind", json!("0.0.0.0:9200")),
        ("bind", json!("127.0.0.1:3000")),
        ("backend_address", json!("127.0.0.1:9200")),
        ("max_response_bytes", json!(409_599)),
        (
            "max_request_bytes",
            json!(16_u64 * 1024 * 1024 * 1024 + 64 * 1024 + 1),
        ),
    ] {
        let mut changed = config.clone();
        changed["private_build_boundary"][field] = value;
        assert!(fixture.load(&changed).is_err());
    }
}

#[test]
fn artifact_server_role_and_bounded_status_freshness_are_required() {
    let fixture = Fixture::new();
    let mut changed = fixture.config.clone();
    changed["artifact_service"]["server_name"] = json!("not-center.test");
    assert!(matches!(
        fixture.load(&changed),
        Err(AssemblyError::InvalidTls)
    ));
    for (window, skew) in [(0, 0), (1000, 0), (5000, 5001), (86_400_001, 0)] {
        let mut changed = fixture.config.clone();
        changed["node_observation"] = json!({"health_window_ms":window,"max_clock_skew_ms":skew});
        assert!(matches!(
            fixture.load(&changed),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
    let one_role = tls::certificates();
    write_private(&fixture.root.path().join("ca.der"), one_role.ca.der());
    write_private(
        &fixture.root.path().join("center.der"),
        one_role.center.certificate.der(),
    );
    write_private(
        &fixture.root.path().join("center-key.der"),
        &one_role.center.key.serialize_der(),
    );
    // with_single_cert alone accepts this client-only identity. Production
    // protected load must reject it BEFORE binding the artifact listener.
    assert!(matches!(
        fixture.load(&fixture.config),
        Err(AssemblyError::InvalidTls)
    ));
}

#[test]
fn center_inputs_load_protected_original_bindings_without_host_artifact_io() {
    let fixture = Fixture::new();
    let loaded = fixture.load(&fixture.config).unwrap();
    assert_eq!(loaded.hosts.len(), 1);
    assert_eq!(loaded.hosts[0].identity.node_id.as_str(), "host-a");
    assert!(loaded.provisioning.is_valid());
    assert_eq!(
        loaded.provisioning.center.bounds().operations_per_sandbox,
        4
    );
    assert!(loaded.provisioning.metadata.registry().records().is_empty());
    assert!(
        loaded
            .admission
            .try_acquire(sandproof_api::admission::RequestClass::Control)
            .is_some()
    );
    // Artifact paths deliberately do not exist on this center test machine.
    assert!(!Path::new("/trusted-host/rootfs").exists());
}

#[test]
fn unknown_host_fields_missing_budgets_and_invalid_defaults_fail_before_serving() {
    let fixture = Fixture::new();
    for (key, value) in [
        ("database", json!("/host.db")),
        ("jailer", json!("/bin/jailer")),
        ("bind", json!("0.0.0.0:3000")),
        ("max_timeout_secs", json!(299)),
        ("expiry_scan_ms", json!(0)),
        ("credentials", json!([])),
    ] {
        let mut config = fixture.config.clone();
        config[key] = value;
        assert!(matches!(
            fixture.load(&config),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
    let mut missing = fixture.config.clone();
    missing.as_object_mut().unwrap().remove("data_transfer");
    assert!(matches!(
        fixture.load(&missing),
        Err(AssemblyError::InvalidConfiguration)
    ));
    let mut missing_retention = fixture.config.clone();
    missing_retention["bounds"]
        .as_object_mut()
        .unwrap()
        .remove("result_retention_ms");
    assert!(matches!(
        fixture.load(&missing_retention),
        Err(AssemblyError::InvalidConfiguration)
    ));
    let mut zero_retention = fixture.config.clone();
    zero_retention["bounds"]["result_retention_ms"] = json!(0);
    assert!(matches!(
        fixture.load(&zero_retention),
        Err(AssemblyError::InvalidConfiguration)
    ));
    let mut foreign_user = fixture.config.clone();
    foreign_user["credentials"][0]["tenant"] = json!(2);
    assert!(matches!(
        fixture.load(&foreign_user),
        Err(AssemblyError::InvalidConfiguration)
    ));
    let mut no_control_room = fixture.config.clone();
    no_control_room["tls"]["max_connections"] = json!(8);
    assert!(matches!(
        fixture.load(&no_control_room),
        Err(AssemblyError::InvalidConfiguration)
    ));
    // Production must retain create/current intent plus confirmation/destroy
    // headroom for repeated renewal. Smaller pure-core diagnostic bounds are
    // still supported by that component, not silently deployed here.
    for operations in [2, 3] {
        let mut insufficient_history = fixture.config.clone();
        insufficient_history["bounds"]["operations_per_sandbox"] = json!(operations);
        assert!(matches!(
            fixture.load(&insufficient_history),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
}

#[test]
fn checkpoint_validation_requires_a_private_exact_descriptor_and_loopback() {
    let fixture = Fixture::new();
    assert!(
        fixture
            .load(&fixture.config)
            .unwrap()
            .checkpoint_save
            .is_none()
    );
    let config = fixture.with_checkpoint_save();
    let default = fixture.load(&config).unwrap().checkpoint_save.unwrap();
    assert!(!default.allow_restore && !default.allow_conditional_close);
    for (path, replacement) in [
        ("/bind", json!("0.0.0.0:3000")),
        ("/templates/templates/0/owner", Value::Null),
        (
            "/templates/templates/0/kernel/sha256",
            json!("d".repeat(64)),
        ),
        (
            "/checkpoint_save/isolated_validation/deployment",
            json!("other"),
        ),
        ("/checkpoint_save/isolated_validation/tenant", json!(2)),
    ] {
        let mut changed = config.clone();
        *changed.pointer_mut(path).unwrap() = replacement;
        assert!(matches!(
            fixture.load(&changed),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
}

#[test]
fn checkpoint_recovery_is_opt_in_for_isolated_deployments() {
    let fixture = Fixture::new();
    let mut config = fixture.with_checkpoint_save();
    config["checkpoint_save"]["allow_restore"] = json!(true);
    let restore = fixture.load(&config).unwrap().checkpoint_save.unwrap();
    assert!(restore.allow_restore);
    assert!(!restore.allow_conditional_close);
    config["checkpoint_save"]["allow_conditional_close"] = json!(true);
    assert!(matches!(
        fixture.load(&config),
        Err(AssemblyError::InvalidConfiguration)
    ));
    config["checkpoint_save"]["allow_conditional_close"] = json!(false);
    config["bind"] = json!("0.0.0.0:3000");
    assert!(matches!(
        fixture.load(&config),
        Err(AssemblyError::InvalidConfiguration)
    ));
}

#[test]
fn protected_cold_carriers_keep_the_same_registration_across_writer_switches() {
    use sandproof_protocol::checkpoint::host::{WHOLE_ROOT_SCOPE, WholeRootSaveMaterial};
    use sandproof_protocol::lifecycle::ContentDigest;

    let fixture = Fixture::new();
    let mut config = fixture.with_checkpoint_save();
    let old = config["checkpoint_save"]["isolated_validation"]["descriptor_digest"].clone();
    let mut next = config["templates"]["templates"][0].clone();
    next["template_id"] = json!("whole");
    next["revision"] = json!("r2");
    next["kernel"]["sha256"] =
        json!("389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e");
    next["kernel"]["size_bytes"] = json!(45_435_440);
    next["rootfs"]["sha256"] = json!("22".repeat(32));
    let checked: TemplateBinding = serde_json::from_value(next.clone()).unwrap();
    let digest = |byte| ContentDigest::from_sha256([byte; 32]);
    let whole = WholeRootSaveMaterial {
        template: ContentDigest::from_sha256(checked.canonical_digest().unwrap()),
        base: digest(0x22),
        tool: digest(3),
        writer_runtime: digest(4),
        mount_rules: digest(5),
        capture_policy: digest(6),
    };
    config["templates"]["templates"]
        .as_array_mut()
        .unwrap()
        .push(next);
    config["template_registrations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"revision":"whole-r2","template_id":"whole"}));
    config["branching"] = json!({
        "limits":{"max_batches":4,"max_branches_per_vm":2,"first_port":31000},
        "template_revisions":["base-r1","whole-r2"]
    });
    let carrier = |revision: &str, descriptor: Value| {
        json!({"template_revision":revision,"template_digest":descriptor,
            "resources":{"instances":1,"cpu":1,"memory_bytes":129*1024*1024,"disk_bytes":1024*1024*1024},
            "options": [], "startup_timeout_ms":1000,"timeout_ms":1000,"max_lifetime_ms":2000})
    };
    let old_carrier = carrier("base-r1", old);
    let whole_carrier = carrier("whole-r2", json!(whole.template));
    config["checkpoint_save"]["registered_whole_root"] =
        json!({"revision":"whole-r2","material":whole});
    config["checkpoint_save"]["historical_fork"] = json!({
        "trust_domain":"test-cold", "cold_create":old_carrier, "retained_cold_creates":[whole_carrier]
    });

    let original = fixture.load(&config).unwrap();
    let mut upgraded = config.clone();
    let save = &mut upgraded["checkpoint_save"];
    save["revision"] = json!("whole-r2");
    save["scope"] = json!(WHOLE_ROOT_SCOPE);
    save["whole_root_material"] = json!(whole);
    save["isolated_validation"]["descriptor_digest"] = json!(whole.template);
    save["historical_fork"]["cold_create"] = whole_carrier;
    save["historical_fork"]["retained_cold_creates"] = json!([old_carrier]);
    let new = fixture.load(&upgraded).unwrap();
    assert!(
        original
            .provisioning
            .metadata
            .registration_matches(&new.provisioning.metadata)
    );
    assert!(
        new.provisioning
            .metadata
            .registration_matches(&original.provisioning.metadata)
    );

    let mut missing = upgraded.clone();
    missing["checkpoint_save"]["historical_fork"]["retained_cold_creates"] = json!([]);
    assert!(
        !fixture
            .load(&missing)
            .unwrap()
            .provisioning
            .metadata
            .registration_matches(&original.provisioning.metadata)
    );
    let mut wrong = upgraded;
    wrong["checkpoint_save"]["historical_fork"]["retained_cold_creates"][0]["template_digest"] =
        json!(digest(9));
    assert!(matches!(
        fixture.load(&wrong),
        Err(AssemblyError::InvalidConfiguration)
    ));
}

#[test]
fn whole_root_deployment_requires_worker_evidence_and_the_fixed_memcg_template() {
    use sandproof_protocol::{
        checkpoint::host::{WHOLE_ROOT_SCOPE, WholeRootSaveMaterial},
        lifecycle::ContentDigest,
    };

    let fixture = Fixture::new();
    let mut config = fixture.with_checkpoint_save();
    config["checkpoint_save"]["scope"] = json!(WHOLE_ROOT_SCOPE);
    assert!(matches!(
        fixture.load(&config),
        Err(AssemblyError::InvalidConfiguration)
    ));

    let descriptor = &mut config["templates"]["templates"][0];
    descriptor["kernel"]["sha256"] =
        json!("389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e");
    descriptor["kernel"]["size_bytes"] = json!(45_435_440);
    descriptor["rootfs"]["sha256"] = json!("22".repeat(32));
    let descriptor: TemplateBinding = serde_json::from_value(descriptor.clone()).unwrap();
    let template = descriptor.canonical_digest().unwrap();
    config["checkpoint_save"]["isolated_validation"]["descriptor_digest"] = json!(template);
    let digest = |byte| ContentDigest::from_sha256([byte; 32]);
    let material = WholeRootSaveMaterial {
        template: ContentDigest::from_sha256(template),
        base: digest(0x22),
        tool: digest(3),
        writer_runtime: digest(4),
        mount_rules: digest(5),
        capture_policy: digest(6),
    };
    config["checkpoint_save"]["whole_root_material"] = serde_json::to_value(material).unwrap();
    let assembly = fixture.load(&config).unwrap();
    assert_eq!(
        assembly.checkpoint_save.unwrap().scope.as_str(),
        WHOLE_ROOT_SCOPE
    );
    for (path, replacement) in [
        ("/checkpoint_save/scope", json!("whole-root-v1")),
        ("/checkpoint_save/scope", json!("whole-root")),
        (
            "/checkpoint_save/whole_root_material/tool",
            json!(digest(0)),
        ),
        (
            "/checkpoint_save/whole_root_material/base",
            json!(digest(9)),
        ),
    ] {
        let mut changed = config.clone();
        *changed.pointer_mut(path).unwrap() = replacement;
        assert!(matches!(
            fixture.load(&changed),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
}

#[test]
fn checkpoint_owner_retention_preserves_legacy_provisioning_and_applies_overrides() {
    let fixture = Fixture::new();
    let mut config = fixture.with_checkpoint_save();
    let legacy = fixture.load(&config).unwrap().provisioning;
    config["checkpoint_save"]["owner_retention"] = json!([]);
    let empty = fixture.load(&config).unwrap().provisioning;
    assert_eq!(
        serde_json::to_vec(&legacy).unwrap(),
        serde_json::to_vec(&empty).unwrap()
    );
    assert!(legacy.metadata.registration_matches(&empty.metadata));

    let override_policy =
        json!([{"owner":"1", "default_retention_ms":300, "max_retention_ms":500}]);
    config["checkpoint_save"]["owner_retention"] = override_policy.clone();
    let configured = fixture.load(&config).unwrap().provisioning;
    assert!(!legacy.metadata.registration_matches(&configured.metadata));
    let saved = serde_json::to_value(configured.metadata).unwrap();
    assert_eq!(saved["checkpoints"]["owner_retention"], override_policy);
    assert_eq!(
        saved["checkpoints"]["limits"],
        config["checkpoint_save"]["limits"]
    );
}

#[test]
fn checkpoint_owner_retention_rejects_invalid_protected_configuration() {
    let fixture = Fixture::new();
    let policy = json!({"owner":"1", "default_retention_ms":300, "max_retention_ms":500});
    for policies in [
        Value::Null,
        json!([{"owner":"2", "default_retention_ms":300, "max_retention_ms":500}]),
        json!([{"owner":"1", "default_retention_ms":0, "max_retention_ms":500}]),
        json!([{"owner":"1", "default_retention_ms":501, "max_retention_ms":500}]),
        json!([{"owner":"1", "default_retention_ms":300, "max_retention_ms":4001}]),
        json!([policy.clone(), policy]),
    ] {
        let mut config = fixture.with_checkpoint_save();
        config["checkpoint_save"]["owner_retention"] = policies;
        assert!(matches!(
            fixture.load(&config),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
}

#[test]
fn frozen_branch_lifecycle_requires_the_original_registered_material() {
    use sandproof_protocol::checkpoint::host::WholeRootSaveMaterial;
    use sandproof_protocol::lifecycle::ContentDigest;

    let fixture = Fixture::new();
    for (revision, pinned_tool, admitted) in [
        ("stable-memcg-gate-c-v1", None, false),
        ("stable-memcg-gate-c-v1", Some(9), false),
        ("stable-memcg-gate-c-v1", Some(3), true),
        ("stable-memcg-alternate", Some(3), true),
        ("stable-memcg-b-only-v7", None, false),
        ("stable-memcg-capture-diag-v6", None, false),
    ] {
        let mut config = fixture.with_checkpoint_save();
        let mut binding: TemplateBinding =
            serde_json::from_value(config["templates"]["templates"][0].clone()).unwrap();
        binding.template_id = "wholecheckpoint".into();
        binding.revision = revision.into();
        binding.kernel.sha256 =
            "389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e".into();
        binding.kernel.size_bytes = 45_435_440;
        let template = binding.canonical_digest().unwrap();
        let registered_revision = format!("wholecheckpoint-{revision}");
        config["templates"]["templates"] = json!([binding]);
        config["templates"]["aliases"] = json!({"default":"wholecheckpoint"});
        config["template_registrations"] =
            json!([{"template_id":"wholecheckpoint","revision":registered_revision}]);
        config["branching"] = json!({
            "limits":{"max_batches":4,"max_branches_per_vm":2,"first_port":31000},
            "template_revisions":[registered_revision]
        });
        let digest = |byte| ContentDigest::from_sha256([byte; 32]);
        let save = &mut config["checkpoint_save"];
        save["revision"] = json!(registered_revision);
        save["scope"] = json!(WHOLE_ROOT_SCOPE);
        save["isolated_validation"]["descriptor_digest"] = json!(template);
        let material = json!(WholeRootSaveMaterial {
            template: ContentDigest::from_sha256(template),
            base: digest(0x22),
            tool: digest(3),
            writer_runtime: digest(4),
            mount_rules: digest(5),
            capture_policy: digest(6),
        });
        save["whole_root_material"] = material.clone();
        save["registered_whole_roots"] = json!([{
            "revision":registered_revision, "material":material,
            "whole_machine_tool":pinned_tool.map(digest)
        }]);
        save["historical_fork"] = json!({"trust_domain":"test-cold", "cold_create":{
            "template_revision":registered_revision, "template_digest":template,
            "resources":{"instances":1,"cpu":1,"memory_bytes":129*1024*1024,"disk_bytes":1024*1024*1024},
            "options":[], "startup_timeout_ms":1000,"timeout_ms":1000,"max_lifetime_ms":2000
        }});

        if pinned_tool != Some(9) {
            assert!(
                fixture
                    .load(&config)
                    .unwrap()
                    .whole_machine_branch_lifecycle
                    .is_empty()
            );
        }
        config["whole_machine_branch_lifecycle"] = json!(true);
        let result = fixture.load(&config);
        if admitted {
            let grants = result.unwrap().whole_machine_branch_lifecycle;
            assert_eq!(grants.len(), 1);
            assert_eq!(grants[0].descriptor_digest.as_bytes(), &template);
        } else {
            assert!(matches!(result, Err(AssemblyError::InvalidConfiguration)));
        }
    }
}

#[test]
fn nodes_require_exact_deployment_original_template_digest_and_tls_role_pins() {
    let fixture = Fixture::new();
    let mut foreign = fixture.config.clone();
    foreign["nodes"][0]["registration"]["identity"]["deployment_id"] = json!("other");
    assert!(matches!(
        fixture.load(&foreign),
        Err(AssemblyError::InvalidConfiguration)
    ));
    let mut digest = fixture.config.clone();
    digest["template_registrations"][0]["template_id"] = json!("missing-template");
    assert!(matches!(
        fixture.load(&digest),
        Err(AssemblyError::IncompleteTemplateRegistration)
    ));
    for field in ["healthy_until_ms", "free", "templates"] {
        let mut invented = fixture.config.clone();
        invented["nodes"][0]["registration"][field] = match field {
            "healthy_until_ms" => json!(100_000),
            "free" => json!({"instances":1,"cpu":1,"memory_bytes":1,"disk_bytes":1}),
            _ => json!([{"revision":"base-r1","digest":vec![0;32]}]),
        };
        assert!(matches!(
            fixture.load(&invented),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
    let mut center_pin = fixture.config.clone();
    center_pin["nodes"][0]["peer_certificates_der"] =
        json!([fixture.root.path().join("center.der")]);
    assert!(matches!(
        fixture.load(&center_pin),
        Err(AssemblyError::InvalidTls)
    ));
    let mut missing_registry = fixture.config.clone();
    missing_registry["template_registrations"] = json!([]);
    assert!(matches!(
        fixture.load(&missing_registry),
        Err(AssemblyError::IncompleteTemplateRegistration)
    ));
}

#[test]
fn tls_key_and_global_token_files_use_same_protected_owner_and_size_checks() {
    let fixture = Fixture::new();
    let token = fixture.root.path().join("token.key");
    write_private(&token, b"short-key");
    assert!(matches!(
        fixture.load(&fixture.config),
        Err(AssemblyError::InvalidConfiguration)
    ));
    write_private(&token, b"center-token-config-fixture-only-secret-00001");
    let key = fixture.root.path().join("center-key.der");
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        fixture.load(&fixture.config),
        Err(AssemblyError::ProtectedInput)
    ));
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let alias = fixture.root.path().join("key-alias.der");
    symlink(&key, &alias).unwrap();
    let mut config = fixture.config.clone();
    config["tls"]["private_key_der"] = json!(alias);
    assert!(matches!(
        fixture.load(&config),
        Err(AssemblyError::ProtectedInput)
    ));
    write_private(&key, b"not-a-key");
    assert!(matches!(
        fixture.load(&fixture.config),
        Err(AssemblyError::InvalidTls)
    ));
}

#[test]
fn provisioning_requires_whole_business_future_budget_without_separate_storage_mode() {
    let fixture = Fixture::new();
    let loaded = fixture.load(&fixture.config).unwrap();
    let required = loaded.provisioning.required_block_bytes();
    assert!(required > loaded.provisioning.center.bounds().required_block_bytes());
    for budget in [required - 1, 2_097_152] {
        let mut insufficient = fixture.config.clone();
        insufficient["redis"]["max_block_bytes"] = json!(budget);
        assert!(matches!(
            fixture.load(&insufficient),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
    let mut missing = fixture.config.clone();
    missing.as_object_mut().unwrap().remove("metadata_budget");
    assert!(matches!(
        fixture.load(&missing),
        Err(AssemblyError::InvalidConfiguration)
    ));
    for certificate in [0, 65_535, 16 * 1024 * 1024 + 1] {
        let mut invalid = fixture.config.clone();
        invalid["metadata_budget"]["max_certificate_bytes"] = json!(certificate);
        assert!(matches!(
            fixture.load(&invalid),
            Err(AssemblyError::InvalidConfiguration)
        ));
    }
}

#[cfg(target_os = "linux")]
#[path = "../../../store/tests/support/engine.rs"]
#[allow(
    dead_code,
    reason = "use the fixed Redis/AOF engine with deployment-owned configuration"
)]
mod engine;

#[cfg(target_os = "linux")]
#[path = "../../../store/tests/support/reply_loss.rs"]
#[allow(
    dead_code,
    reason = "reuse the store's actual Redis reply-loss fixture"
)]
mod reply_loss;

#[cfg(target_os = "linux")]
#[test]
fn node_cache_cutoff_survives_redis_restart_without_removing_global_template() {
    use crate::business::SharedBusinessAuthority;
    use sandproof_center_store::{RedisLedger, WriterLease, authority::CenterAuthority};
    use sandproof_internal::cache::{CacheAvailability, CacheRequest};

    let mut redis = engine::Engine::new();
    let fixture = Fixture::new();
    let mut config = fixture.with_checkpoint_save();
    config["redis"]["address"] = json!(redis.address);
    let redis_conf = fs::read_to_string(redis.root.path().join("redis.conf")).unwrap();
    config["redis"]["username"] = json!("default");
    config["redis"]["password"] = json!(
        redis_conf
            .lines()
            .find_map(|line| line.strip_prefix("requirepass "))
            .unwrap()
    );
    let open = |initialize| {
        let inputs = fixture.load(&config).unwrap();
        let lease = WriterLease::acquire(
            &inputs.writer_root,
            inputs.provisioning.center.deployment().clone(),
        )
        .unwrap();
        let ledger = if initialize {
            RedisLedger::initialize(
                inputs.redis_endpoint,
                inputs.store,
                lease,
                &inputs.provisioning,
            )
            .unwrap()
            .0
        } else {
            RedisLedger::open(inputs.redis_endpoint, inputs.store, lease)
                .unwrap()
                .0
        };
        SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap())
    };
    let authority = open(true);
    let original = authority.snapshot().unwrap();
    let (revision, descriptor) = original.metadata.static_artifacts().unwrap().remove(0);
    let item = CacheAvailability {
        node: original.center.nodes()[0].identity.clone(),
        revision,
        digest: descriptor.canonical_digest().unwrap(),
    };
    let request = CacheRequest {
        node: item.node.clone(),
        revision: item.revision.clone(),
        digest: item.digest,
        descriptor: descriptor.clone(),
    };
    assert!(authority.cutoff_checkpoint_cache(&item).is_err());
    authority.register_cache(&request, &item).unwrap();
    authority.cutoff_checkpoint_cache(&item).unwrap();
    drop(authority);
    redis.stop();
    redis.start();
    let authority = open(false);
    authority.cutoff_checkpoint_cache(&item).unwrap();
    assert!(authority.register_cache(&request, &item).is_err());
    let reopened = authority.snapshot().unwrap();
    assert!(reopened.metadata.cache_cutoff(&item));
    assert_eq!(
        reopened
            .metadata
            .artifact_binding(&item.revision, &item.digest)
            .unwrap(),
        descriptor
    );
    assert!(reopened.center.nodes()[0].templates.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "assemble the protected node and carrier combinations used by real Redis"
)]
fn cache_cutoff_crosses_256_and_respects_original_redis_budget() {
    use crate::{business::SharedBusinessAuthority, checkpoint::CheckpointLimits};
    use sandproof_center_core::{AvailableTemplate, NodeMode, NodeRole};
    use sandproof_center_store::{
        RedisLedger, authority::CenterAuthority, business::BusinessMetadata,
    };
    use sandproof_internal::cache::CacheAvailability;
    use sandproof_protocol::{
        checkpoint::host::WholeRootSaveMaterial,
        internal::{NodeIdentity, lifecycle::Resources},
        lifecycle::ContentDigest,
    };

    let mut redis = engine::Engine::new();
    let fixture = Fixture::new();
    let original = fixture.load(&fixture.config).unwrap();
    let mut catalog: TemplateCatalog =
        serde_json::from_value(fixture.config["templates"].clone()).unwrap();
    let initial = catalog.templates.pop().unwrap();
    catalog.aliases.clear();

    let mut registrations = Vec::new();
    let mut versions = Vec::new();
    for byte in 1..=32_u8 {
        let mut binding = initial.clone();
        binding.template_id = format!("carrier-{byte}");
        binding.owner = Some(1);
        binding.kernel.sha256 =
            "389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e".into();
        binding.kernel.size_bytes = 45_435_440;
        binding.rootfs.path = format!("/protected/carrier-{byte}/rootfs").into();
        binding.rootfs.sha256 = format!("{byte:02x}").repeat(32);
        let revision: sandproof_protocol::ResourceId =
            format!("{}-{}", binding.template_id, binding.revision)
                .as_str()
                .try_into()
                .unwrap();
        let material = WholeRootSaveMaterial {
            template: ContentDigest::from_sha256(binding.canonical_digest().unwrap()),
            base: ContentDigest::from_sha256([byte; 32]),
            tool: ContentDigest::from_sha256([101; 32]),
            writer_runtime: ContentDigest::from_sha256([102; 32]),
            mount_rules: ContentDigest::from_sha256([103; 32]),
            capture_policy: ContentDigest::from_sha256([104; 32]),
        };
        versions.push((revision.clone(), material));
        registrations.push(TemplateRegistration {
            revision,
            template_id: binding.template_id.clone(),
        });
        catalog.templates.push(binding);
    }
    let templates = versions
        .iter()
        .map(|(revision, _)| revision.clone())
        .collect();
    let mut metadata = RegistryMetadata::new(
        catalog,
        registrations,
        original.provisioning.metadata.registry().config().clone(),
        MetadataBudget {
            max_certificate_bytes: 65_536,
        },
        None,
    )
    .unwrap()
    .with_registered_checkpoint_versions(
        CheckpointLimits {
            max_operations: 1,
            max_storage_bytes_per_owner: 1024,
            max_executions_per_owner: 1,
            default_retention_ms: 1000,
            max_retention_ms: 1000,
            result_retention_ms: 1000,
        },
        templates,
        versions.clone(),
        Vec::new(),
    )
    .unwrap();

    let deployment = engine::deployment();
    let resources = original.provisioning.center.nodes()[0].limit;
    let mut cutoffs = Vec::new();
    let mut available = Vec::new();
    let nodes = (1..=9)
        .map(|index| {
            let identity = NodeIdentity {
                deployment_id: deployment.clone(),
                node_id: format!("cutoff-host-{index}").as_str().try_into().unwrap(),
                node_generation: 1.try_into().unwrap(),
            };
            let templates = versions
                .iter()
                .skip(1)
                .filter_map(|(revision, material)| {
                    let item = CacheAvailability {
                        node: identity.clone(),
                        revision: revision.clone(),
                        digest: material.template.into_bytes(),
                    };
                    if cutoffs.len() < 256 {
                        cutoffs.push(item);
                        None
                    } else {
                        available.push(item.clone());
                        Some(AvailableTemplate {
                            revision: item.revision,
                            digest: item.digest,
                        })
                    }
                })
                .collect();
            NodeRegistration {
                identity,
                role: NodeRole::Runtime,
                mode: NodeMode::Accepting,
                limit: resources,
                free: Resources::ZERO,
                free_execution_slots: None,
                templates,
                protocol_version: 2,
                healthy_until_ms: 0,
                retention_slots: 2,
            }
        })
        .collect();
    let center = CenterState::new(
        deployment.clone(),
        Bounds {
            max_nodes: 9,
            max_templates_per_node: 32,
            max_sandboxes: 2,
            operations_per_sandbox: 4,
            max_options_bytes: 4096,
            result_retention_ms: 1000,
            platform: resources,
        },
        nodes,
        vec![TenantBudget {
            tenant: "1".try_into().unwrap(),
            limit: resources,
        }],
        CenterIdentity {
            deployment,
            center: "center".try_into().unwrap(),
        },
        vec![LifecycleWindow {
            owner: "1".try_into().unwrap(),
            window: 1.try_into().unwrap(),
        }],
    )
    .unwrap();
    assert_eq!(cutoffs.len(), 256);
    let first = cutoffs[0].clone();
    let mut wire = serde_json::to_value(metadata).unwrap();
    wire["cache_cutoffs"] = json!(cutoffs);
    metadata = serde_json::from_value(wire).unwrap();
    let provisioned = BusinessEnvelope { center, metadata };
    assert!(provisioned.is_valid());

    let mut next_metadata = serde_json::to_value(&provisioned.metadata).unwrap();
    next_metadata["cache_cutoffs"]
        .as_array_mut()
        .unwrap()
        .push(json!(available[0]));
    let next: RegistryMetadata = serde_json::from_value(next_metadata).unwrap();
    let budget = provisioned.center.required_authority_bytes() + next.required_block_bytes();
    assert!(budget > provisioned.required_block_bytes());
    let (ledger, _) = RedisLedger::initialize(
        engine::endpoint(redis.address),
        engine::Engine::config(budget),
        redis.lease(),
        &provisioned,
    )
    .unwrap();
    let authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    authority.cutoff_checkpoint_cache(&available[0]).unwrap();
    let durable = redis.durable_block().1;
    assert_eq!(
        authority.cutoff_checkpoint_cache(&available[1]),
        Err(sandproof_api::PortError::QuotaExceeded)
    );
    assert_eq!(redis.durable_block().1, durable);
    drop(authority);

    redis.stop();
    redis.start();
    let (ledger, _) = RedisLedger::<BusinessEnvelope<RegistryMetadata>>::open(
        engine::endpoint(redis.address),
        engine::Engine::config(budget),
        redis.lease(),
    )
    .unwrap();
    let reopened = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    reopened.cutoff_checkpoint_cache(&first).unwrap();
    reopened.cutoff_checkpoint_cache(&available[0]).unwrap();
    let snapshot = reopened.snapshot().unwrap();
    assert_eq!(snapshot.required_block_bytes(), budget);
    assert!(snapshot.metadata.cache_cutoff(&first));
    assert!(snapshot.metadata.cache_cutoff(&available[0]));
    assert!(!snapshot.metadata.cache_cutoff(&available[1]));
    let remaining = snapshot
        .center
        .nodes()
        .iter()
        .find(|node| node.identity == available[1].node)
        .unwrap();
    assert!(remaining.templates.iter().any(|template| {
        template.revision == available[1].revision && template.digest == available[1].digest
    }));
    assert_eq!(redis.durable_block().1, durable);
}

#[cfg(target_os = "linux")]
#[test]
fn registered_whole_root_writers_switch_and_roll_back_on_one_ledger() {
    whole_root_ledger_scenario(WholeRootLedgerScenario::RollBack);
}

#[cfg(target_os = "linux")]
#[test]
fn independent_v7_checkpoint_keeps_cold_fork_after_v6_cache_cutoff() {
    whole_root_ledger_scenario(WholeRootLedgerScenario::RetireIndependent);
}

#[cfg(target_os = "linux")]
#[test]
fn v7_checkpoint_with_v6_file_parent_blocks_v6_cache_cutoff() {
    whole_root_ledger_scenario(WholeRootLedgerScenario::RetainReferenced);
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum WholeRootLedgerScenario {
    RollBack,
    RetireIndependent,
    RetainReferenced,
}

#[cfg(target_os = "linux")]
#[allow(
    clippy::too_many_lines,
    reason = "exercise protected role changes and exact receipts on one real Redis ledger"
)]
fn whole_root_ledger_scenario(scenario: WholeRootLedgerScenario) {
    use crate::{
        AuthorityPort, LifecyclePolicy,
        business::{HistoricalForkProvision, SharedBusinessAuthority},
    };
    use sandproof_center_store::{RedisLedger, WriterLease, authority::CenterAuthority};
    use sandproof_internal::cache::{CacheAvailability, CacheRequest};
    use sandproof_protocol::{
        checkpoint::{
            Action, Completion, ForkSource, Outcome, Request, TargetExecution, TargetId,
            TargetPrecondition,
            host::{SaveAdoption, WholeRootSaveMaterial},
        },
        lifecycle::{
            ContentDigest, CreateObservation, CreateParameters, CurrentCreateReadiness,
            CurrentReadyFacts, LifecycleOperation, PublicDestroyRequest,
            TerminalLifecycleObservation, TerminalStatus,
        },
    };

    const NOW: u64 = 20;
    const OWNER_RETENTION_MS: u64 = 1_500;
    let mut redis = engine::Engine::new();
    let proxy = reply_loss::ReplyLoss::new(redis.address);
    let fixture = Fixture::new();
    let digest = |byte| ContentDigest::from_sha256([byte; 32]);
    let whole = |version: &str, base: u8, tool: u8| {
        let mut row: TemplateBinding =
            serde_json::from_value(fixture.config["templates"]["templates"][0].clone()).unwrap();
        row.template_id = "wholecheckpoint".into();
        row.revision = version.into();
        row.owner = Some(1);
        row.kernel.sha256 =
            "389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e".into();
        row.kernel.size_bytes = 45_435_440;
        row.rootfs.sha256 = format!("{base:02x}").repeat(32);
        row.rootfs.path = format!("/trusted-host/{version}/rootfs").into();
        let material = WholeRootSaveMaterial {
            template: ContentDigest::from_sha256(row.canonical_digest().unwrap()),
            base: digest(base),
            tool: digest(tool),
            writer_runtime: digest(tool + 1),
            mount_rules: digest(tool + 2),
            capture_policy: digest(tool + 3),
        };
        (row, material)
    };
    let [(old, old_material), (new, new_material)] =
        if let Some(path) = std::env::var_os("SANDPROOF_DUAL_WHOLE_ROOT_RECEIPT") {
            let bindings: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            ["v6", "v7"].map(|version| {
                let row = &bindings[version];
                (
                    serde_json::from_value(row["protected_template"].clone()).unwrap(),
                    serde_json::from_value(row["whole_root_material"].clone()).unwrap(),
                )
            })
        } else {
            [whole("r6", 22, 31), whole("r7", 23, 41)]
        };
    let create = |row: &TemplateBinding, material: WholeRootSaveMaterial| CreateParameters {
        template_revision: format!("{}-{}", row.template_id, row.revision)
            .try_into()
            .unwrap(),
        template_digest: *material.template.as_bytes(),
        resources: sandproof_protocol::internal::lifecycle::Resources {
            instances: 1,
            cpu: u64::from(row.resources.cpu_count),
            memory_bytes: row.resources.host_memory_bytes,
            disk_bytes: row.resources.disk_bytes,
        },
        options: serde_json::to_vec(&sandproof_controller_service::CreateOptions {
            networking: Some(sandproof_controller_service::CreateNetworking {
                allow_internet_access: Some(false),
                network: None,
            }),
            ..Default::default()
        })
        .unwrap(),
        startup_timeout_ms: 1000,
        timeout_ms: 1000,
        max_lifetime_ms: 2000,
    };
    let old_create = create(&old, old_material);
    let new_create = create(&new, new_material);
    let mut config = fixture.with_checkpoint_save();
    config["templates"]["templates"] = json!([old, new]);
    config["templates"]["aliases"] = json!({"default":"wholecheckpoint"});
    let resources = json!({"instances":4, "cpu":8, "memory_bytes":12*1024*1024*1024u64,
        "disk_bytes":40*1024*1024*1024u64});
    config["bounds"]["platform"] = resources.clone();
    config["nodes"][0]["registration"]["limit"] = resources.clone();
    config["tenants"][0]["limit"] = resources;
    config["template_registrations"] = json!([
        {"template_id":"wholecheckpoint","revision":old_create.template_revision},
        {"template_id":"wholecheckpoint","revision":new_create.template_revision}
    ]);
    config["branching"] = json!({"limits":{"max_batches":4,"max_branches_per_vm":2,"first_port":31000},
        "template_revisions":[old_create.template_revision,new_create.template_revision]});
    config["redis"]["address"] = json!(proxy.address);
    // AOF comes from the original fixed Redis fixture. Keep its password out of result logs.
    let redis_conf = fs::read_to_string(redis.root.path().join("redis.conf")).unwrap();
    config["redis"]["username"] = json!("default");
    config["redis"]["password"] = json!(
        redis_conf
            .lines()
            .find_map(|line| line.strip_prefix("requirepass "))
            .unwrap()
    );
    let grant = &mut config["checkpoint_save"];
    grant["scope"] = json!(WHOLE_ROOT_SCOPE);
    grant["limits"]["max_storage_bytes_per_owner"] = json!(200);
    grant["limits"]["max_executions_per_owner"] = json!(2);
    grant["owner_retention"] = json!([{
        "owner": "1", "default_retention_ms": OWNER_RETENTION_MS, "max_retention_ms": 3000
    }]);
    grant["registered_whole_roots"] = json!([
        {"revision":old_create.template_revision,"material":old_material},
        {"revision":new_create.template_revision,"material":new_material}
    ]);
    let phase = |primary: &CreateParameters,
                 material: WholeRootSaveMaterial,
                 retained: &CreateParameters| {
        let mut phase = config.clone();
        let save = &mut phase["checkpoint_save"];
        save["revision"] = json!(primary.template_revision);
        save["whole_root_material"] = json!(material);
        save["isolated_validation"]["descriptor_digest"] = json!(primary.template_digest);
        save["historical_fork"] = json!({"trust_domain":"cold-compat",
            "cold_create":primary,"retained_cold_creates":[retained]});
        phase
    };
    let old_config = phase(&old_create, old_material, &new_create);
    let mut single_config = old_config.clone();
    for path in [
        "/templates/templates",
        "/template_registrations",
        "/branching/template_revisions",
        "/checkpoint_save/registered_whole_roots",
        "/checkpoint_save/historical_fork/retained_cold_creates",
    ] {
        single_config
            .pointer_mut(path)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .pop()
            .unwrap();
    }
    let mut new_config = phase(&new_create, new_material, &old_create);
    new_config["checkpoint_save"]["registered_whole_roots"]
        .as_array_mut()
        .unwrap()
        .reverse();
    for (field, replacement) in [
        (
            "/checkpoint_save/registered_whole_roots/0/revision",
            json!(old_create.template_revision),
        ),
        (
            "/checkpoint_save/registered_whole_roots/0/material/template",
            json!(old_material.template),
        ),
        (
            "/checkpoint_save/registered_whole_roots/0/material/base",
            json!(digest(251)),
        ),
        (
            "/checkpoint_save/registered_whole_roots/0/material/writer_runtime",
            json!(old_material.writer_runtime),
        ),
        ("/templates/templates/1/owner", json!(2)),
    ] {
        let mut wrong = new_config.clone();
        *wrong.pointer_mut(field).unwrap() = replacement;
        assert!(fixture.load(&wrong).is_err(), "{field}");
    }
    let open = |input: CenterAssemblyInputs, initialize| {
        let lease = WriterLease::acquire(
            &input.writer_root,
            input.provisioning.center.deployment().clone(),
        )
        .unwrap();
        let (ledger, observed) = if initialize {
            RedisLedger::initialize(
                input.redis_endpoint,
                input.store,
                lease,
                &input.provisioning,
            )
            .map(|(ledger, committed)| (ledger, committed.state().clone()))
        } else {
            RedisLedger::<BusinessEnvelope<RegistryMetadata>>::open(
                input.redis_endpoint,
                input.store,
                lease,
            )
            .map(|(ledger, observed)| (ledger, observed.state().clone()))
        }
        .unwrap();
        assert!(
            observed
                .center
                .registration_matches(&input.provisioning.center)
        );
        assert!(
            observed
                .metadata
                .registration_matches(&input.provisioning.metadata)
        );
        (
            SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap()),
            input.checkpoint_save.unwrap(),
        )
    };
    let owner = "1".try_into().unwrap();
    let (mut authority, old_policy) = open(fixture.load(&single_config).unwrap(), true);
    let mut changed_retained = old_config.clone();
    changed_retained["checkpoint_save"]["registered_whole_roots"][1]["material"]["writer_runtime"] =
        json!(old_material.writer_runtime);
    let different = fixture.load(&changed_retained).unwrap();
    assert!(
        !authority
            .snapshot()
            .unwrap()
            .metadata
            .registration_matches(&different.provisioning.metadata)
    );
    let node = authority.snapshot().unwrap().center.nodes()[0].clone();
    authority
        .refresh_node(&node.identity, 5000, node.limit)
        .unwrap();
    let register = |authority: &SharedBusinessAuthority, descriptor, create: &CreateParameters| {
        let request = CacheRequest {
            node: node.identity.clone(),
            revision: create.template_revision.clone(),
            digest: create.template_digest,
            descriptor,
        };
        authority
            .register_cache(
                &request,
                &CacheAvailability {
                    node: request.node.clone(),
                    revision: request.revision.clone(),
                    digest: request.digest,
                },
            )
            .unwrap();
    };
    register(&authority, old, &old_create);
    let save = |authority: &mut SharedBusinessAuthority,
                policy: &crate::CheckpointSavePolicy,
                create: &CreateParameters,
                material: WholeRootSaveMaterial,
                sequence: u64,
                physical_parents: Vec<crate::checkpoint::MaterialParent>| {
        let selected = SharedBusinessAuthority::snapshot(authority)
            .unwrap()
            .metadata
            .resolve(1, "default", policy.writer_revision.as_ref())
            .unwrap();
        assert_eq!(selected.revision(), &create.template_revision);
        assert_eq!(selected.digest(), create.template_digest);
        let lifecycle_policy = LifecyclePolicy {
            max_timeout_secs: 5,
            max_lifetime_secs: 5,
            startup_timeout_secs: 1,
            public_ipv4_enabled: false,
        };
        let initial = authority
            .create_current(&owner, create, lifecycle_policy, 0)
            .unwrap();
        let LifecycleOperation::Create {
            create: binding,
            target_incarnation,
        } = &initial.request.operation
        else {
            unreachable!()
        };
        authority
            .accept_lifecycle_create_observation(&CreateObservation {
                request: initial.clone(),
                current_request: initial.clone(),
                historical_create_succeeded: true,
                readiness: CurrentCreateReadiness::Observed {
                    facts: CurrentReadyFacts {
                        started_at_ms: 10,
                        end_at_ms: 10 + binding.timeout_ms,
                        max_end_at_ms: 10 + binding.max_lifetime_ms,
                        startup_deadline_ms: binding.startup_deadline_ms,
                        observed_at_ms: 10,
                    },
                },
            })
            .unwrap();
        let session = initial.request.binding.session.clone();
        let request = Request {
            protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
            window: 1.try_into().unwrap(),
            sequence: sequence.try_into().unwrap(),
            action: Action::Checkpoint {
                expected: TargetPrecondition {
                    execution: TargetExecution {
                        target: TargetId::Original {
                            session: session.clone(),
                        },
                        session: session.clone(),
                        incarnation: *target_incarnation,
                        generation: 1.try_into().unwrap(),
                    },
                    version: initial.accepted_version,
                },
                retention_ms: None,
            },
        };
        let standard = physical_parents.is_empty();
        let allocation = crate::checkpoint::Allocation::Save {
            checkpoint: format!(
                "cp-{}-{:016x}-{sequence:016x}",
                owner.as_str(),
                request.window.get()
            )
            .as_str()
            .try_into()
            .unwrap(),
            scope: if standard {
                policy.scope.clone()
            } else {
                "workspace".try_into().unwrap()
            },
            storage_bytes: policy.storage_bytes.get(),
        };
        let accepted = if standard {
            authority.accept_checkpoint_save_for_writer(
                &owner,
                &request,
                allocation,
                policy.writer_revision.as_ref(),
                NOW,
            )
        } else {
            authority.accept_checkpoint_operation_with_parents(
                &owner,
                &request,
                allocation,
                physical_parents.clone(),
                NOW,
            )
        }
        .unwrap();
        let plan = authority
            .claim_checkpoint_dispatch(&accepted.operation)
            .unwrap();
        let receipt = SaveAdoption {
            intent: crate::checkpoint_dispatch::save_intent(&plan).unwrap(),
            manifest: digest(u8::try_from(sequence).unwrap()),
            adoption: digest(55),
            reserved_bytes: 72.try_into().unwrap(),
            physical_parents,
            whole_root_material: standard.then_some(material),
        };
        let host = plan.host.clone();
        let wrong = if material == old_material {
            new_material
        } else {
            old_material
        };
        assert!(
            authority
                .observe_checkpoint_save_adoption(
                    &host,
                    plan.clone(),
                    SaveAdoption {
                        whole_root_material: Some(wrong),
                        ..receipt.clone()
                    },
                    NOW
                )
                .is_err()
        );
        let adoption = receipt.adoption;
        authority
            .observe_checkpoint_save_adoption(&host, plan, receipt, NOW)
            .unwrap();
        let ready = authority
            .query_checkpoint_operation(
                &owner,
                accepted.operation.window,
                accepted.operation.sequence,
                NOW,
            )
            .unwrap();
        let Outcome::Ready {
            completion: Completion::Saved { checkpoint },
        } = ready.outcome
        else {
            panic!("the version-specific B must be adopted");
        };
        assert_eq!(
            checkpoint.checkpoint_expires_at_ms,
            NOW + OWNER_RETENTION_MS
        );
        let destroy = authority
            .accept_public_destroy(
                &owner,
                session,
                &PublicDestroyRequest {
                    window: request.window,
                    sequence: (sequence + 1u64).try_into().unwrap(),
                    expected_version: initial.accepted_version,
                },
            )
            .unwrap();
        authority
            .accept_lifecycle_terminal_observation(
                &TerminalLifecycleObservation {
                    request: destroy,
                    status: TerminalStatus::Cleaned,
                },
                NOW,
            )
            .unwrap();
        (checkpoint, adoption, host)
    };
    let fork = |authority: &SharedBusinessAuthority,
                policy: crate::CheckpointSavePolicy,
                checkpoint: &sandproof_protocol::checkpoint::Checkpoint,
                sequence: u64| {
        let configured = policy.historical_fork.unwrap();
        let original = checkpoint.template_revision.clone();
        let request = Request {
            protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
            window: 1.try_into().unwrap(),
            sequence: sequence.try_into().unwrap(),
            action: Action::Fork {
                source: ForkSource::Checkpoint {
                    checkpoint: checkpoint.checkpoint.clone(),
                },
                count: 1.try_into().unwrap(),
            },
        };
        let before = authority.snapshot().unwrap().metadata.private_sandboxes();
        let provision = HistoricalForkProvision {
            batch: format!("phase-{sequence}").try_into().unwrap(),
            trust_domain: configured.trust_domain,
            cold_create: Some(configured.cold_create),
            retained_cold_creates: configured.retained_cold_creates,
        };
        authority
            .accept_historical_fork(&owner, &request, &provision, NOW)
            .unwrap();
        let after = authority.snapshot().unwrap();
        let private = after
            .metadata
            .private_sandboxes()
            .into_iter()
            .find(|session| !before.contains(session))
            .unwrap();
        let carrier = after
            .center
            .lifecycle_session(
                &owner,
                &sandproof_protocol::lifecycle::SessionId::from_protocol_id(private),
            )
            .unwrap()
            .operations()[0]
            .intent();
        let expected = if original == old_create.template_revision {
            &old_create
        } else {
            &new_create
        };
        assert!(
            matches!(&carrier.request.operation, LifecycleOperation::Create {create, ..}
            if create.template_revision == original && create.template_digest == expected.template_digest)
        );
        assert_eq!(
            &authority
                .query_checkpoint(&owner, &checkpoint.checkpoint, NOW)
                .unwrap(),
            checkpoint
        );
    };

    let (old_b, old_adoption, old_host) = save(
        &mut authority,
        &old_policy,
        &old_create,
        old_material,
        1,
        Vec::new(),
    );
    assert!(
        authority
            .cutoff_checkpoint_cache(&CacheAvailability {
                node: node.identity.clone(),
                revision: old_create.template_revision.clone(),
                digest: old_create.template_digest,
            })
            .is_err()
    );
    let previous = authority.snapshot().unwrap();
    let proposed = fixture.load(&old_config).unwrap();
    assert!(
        !previous
            .metadata
            .registration_matches(&proposed.provisioning.metadata)
    );
    assert!(matches!(
        fixture
            .load(&single_config)
            .unwrap()
            .append_checkpoint_carrier(&proposed),
        Err(sandproof_center_store::StoreError::WriterUnavailable)
    ));
    let previous = serde_json::to_value(previous).unwrap();
    drop(authority);
    let append = |desired: &Value| {
        fixture
            .load(&single_config)
            .unwrap()
            .append_checkpoint_carrier(&fixture.load(desired).unwrap())
    };
    let mut changed_original = old_config.clone();
    let save_policy = &mut changed_original["checkpoint_save"];
    save_policy["registered_whole_roots"][0]["material"]["writer_runtime"] =
        json!(new_material.writer_runtime);
    save_policy["whole_root_material"]["writer_runtime"] = json!(new_material.writer_runtime);
    assert!(matches!(
        append(&changed_original),
        Err(sandproof_center_store::StoreError::Configuration)
    ));
    for (field, replacement) in [
        (
            "/checkpoint_save/limits/max_storage_bytes_per_owner",
            json!(201),
        ),
        (
            "/checkpoint_save/historical_fork/trust_domain",
            json!("changed-domain"),
        ),
        ("/checkpoint_save/storage_bytes", json!(73)),
        (
            "/checkpoint_save/owner_retention/0/default_retention_ms",
            json!(1499),
        ),
    ] {
        let mut invalid = old_config.clone();
        *invalid.pointer_mut(field).unwrap() = replacement;
        assert!(
            matches!(
                append(&invalid),
                Err(sandproof_center_store::StoreError::Configuration)
            ),
            "{field}"
        );
    }
    assert!(matches!(
        append(&new_config),
        Err(sandproof_center_store::StoreError::Configuration)
    ));
    proxy.lose_after(0);
    assert!(matches!(
        append(&old_config),
        Err(sandproof_center_store::StoreError::OutcomeUnknown)
    ));
    redis.stop();
    redis.start();
    let observed = append(&old_config).unwrap();
    assert!(observed.already_registered);
    assert_eq!(observed.added, new_create.template_revision);
    let repeated = append(&old_config).unwrap();
    assert!(repeated.already_registered);
    assert_eq!(repeated.revision, observed.revision + 1);
    let (retained, retained_policy) = open(fixture.load(&old_config).unwrap(), false);
    let retained_state = serde_json::to_value(retained.snapshot().unwrap()).unwrap();
    for pointer in [
        "/center",
        "/metadata/checkpoints/records",
        "/metadata/branch_batches/batches",
    ] {
        assert_eq!(retained_state.pointer(pointer), previous.pointer(pointer));
    }
    assert_eq!(
        retained_policy.writer_revision,
        Some(old_create.template_revision.clone())
    );
    assert_eq!(
        retained
            .query_checkpoint(&owner, &old_b.checkpoint, NOW)
            .unwrap(),
        old_b
    );
    register(&retained, new, &new_create);
    drop(retained);
    let (mut upgraded, new_policy) = open(fixture.load(&new_config).unwrap(), false);
    assert_eq!(
        upgraded
            .query_checkpoint(&owner, &old_b.checkpoint, NOW)
            .unwrap(),
        old_b
    );
    let physical_parents = if scenario == WholeRootLedgerScenario::RetainReferenced {
        assert_eq!(old_host, node.identity);
        vec![crate::checkpoint::MaterialParent {
            checkpoint: old_b.checkpoint.clone(),
            adoption: old_adoption,
            kind: crate::checkpoint::MaterialKind::FileLayer,
        }]
    } else {
        Vec::new()
    };
    let (new_b, _, _) = save(
        &mut upgraded,
        &new_policy,
        &new_create,
        new_material,
        3,
        physical_parents,
    );
    if scenario != WholeRootLedgerScenario::RollBack {
        let delete = Request {
            protocol_version: sandproof_protocol::checkpoint::PROTOCOL_VERSION,
            window: 1.try_into().unwrap(),
            sequence: 5.try_into().unwrap(),
            action: Action::Delete {
                checkpoint: old_b.checkpoint.clone(),
            },
        };
        upgraded
            .logically_delete_checkpoint(&owner, &delete, NOW)
            .unwrap();
        let retirement =
            upgraded.begin_checkpoint_material_retirement(&owner, &old_b.checkpoint, NOW);
        let retained = scenario == WholeRootLedgerScenario::RetainReferenced;
        if retained {
            assert!(retirement.is_err());
        } else {
            upgraded
                .confirm_checkpoint_material_retirement(
                    &node.identity,
                    &crate::checkpoint::MaterialRetirementReceipt {
                        retirement: retirement.unwrap(),
                        released_bytes: 72,
                    },
                )
                .unwrap();
        }
        assert!(
            upgraded
                .query_checkpoint(&owner, &old_b.checkpoint, NOW)
                .is_err()
        );
        let cache = CacheAvailability {
            node: node.identity.clone(),
            revision: old_create.template_revision.clone(),
            digest: old_create.template_digest,
        };
        drop(upgraded);
        let result = fixture
            .load(&new_config)
            .unwrap()
            .cutoff_checkpoint_cache(&cache);
        if retained {
            assert_eq!(result, Err("cache cutoff refused or references remain"));
        } else {
            result.unwrap();
        }
        redis.stop();
        redis.start();
        let (reopened, policy) = open(fixture.load(&new_config).unwrap(), false);
        let state = reopened.snapshot().unwrap();
        assert_eq!(state.metadata.cache_cutoff(&cache), !retained);
        assert_eq!(
            state.center.nodes()[0].templates.iter().any(|template| {
                template.revision == cache.revision && template.digest == cache.digest
            }),
            retained,
        );
        fork(&reopened, policy, &new_b, 6);
        return;
    }
    fork(&upgraded, new_policy, &old_b, 5);
    drop(upgraded);
    let (rolled_back, rollback_policy) = open(fixture.load(&old_config).unwrap(), false);
    assert_eq!(
        rolled_back
            .snapshot()
            .unwrap()
            .metadata
            .resolve(1, "default", rollback_policy.writer_revision.as_ref())
            .unwrap()
            .revision(),
        &old_create.template_revision
    );
    fork(&rolled_back, rollback_policy, &new_b, 6);
    assert_eq!(
        rolled_back
            .query_checkpoint(&owner, &old_b.checkpoint, NOW)
            .unwrap(),
        old_b
    );
}
