//! Protected HTTP through the actual registered receiver with an empty native carrier pool.
use super::*;
use sandproof_internal::{
    ArtifactClient, ClientTls, InternalClient, RegisteredEndpoint,
    lifecycle::CenterPeerRegistration,
};
use sandproof_protocol::{
    checkpoint::{TargetExecution, TargetId, restore::RestoreRouteIdentity},
    lifecycle::{ContentDigest, CurrentCreateReadiness},
};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
use tokio::net::TcpListener;

#[allow(
    dead_code,
    reason = "original lifecycle fixture exposes other operations"
)]
#[path = "../../../../../controller-service/tests/support/lifecycle_application.rs"]
mod current;
#[path = "../../../../../sandbox-internal/tests/support/tls.rs"]
mod tls;

fn registered_host(root: &Path, artifact_client: ArtifactClient) -> receiver::RegisteredHost {
    let mut settings = host_settings();
    let path = |name: &str| json!(root.join(name));
    let namespace = "0011830000000005";
    settings["template_cache"]["root"] = path("cache");
    settings["template_cache"]["namespace"] = json!(namespace);
    settings["capture"]["layout_parent"] = path("c");
    let native = &mut settings["native"];
    native["namespace"] = json!(namespace);
    native["database"] = path("db/controller.db");
    native["node_state_dir"] = path("node");
    native["chroot_base"] = path("c/v");
    native["kernel"] = path("kernel");
    native["rootfs"] = path("rootfs");
    native["jailer"] = json!("/usr/bin/true");
    native["firecracker"] = json!("/usr/bin/true");
    let profile = &mut native["bounded_host"]["physical_storage"];
    profile["coordination_file"] = path("profile");
    // Cover 4096 provisioned inodes at 4 KiB plus the profile marker.
    profile["filesystem_overhead_bytes"] = json!(32 * 1024 * 1024);
    profile["host_template_caches"][0]["root"] = path("cache");
    profile["host_template_caches"][0]["namespace"] = json!(namespace);
    profile["service_data"][0]["root"] = path("c/s");
    let pool = &mut profile["pools"][0];
    pool["namespace"] = json!(namespace);
    pool["database"] = path("db/controller.db");
    pool["node_state_dir"] = path("node");
    pool["chroot_base"] = path("c/v");
    pool["runtime_copy_bytes"] = json!(1024 * 1024);
    pool["host_metadata_bytes"] = json!(805_306_368);
    pool["host_metadata_inodes"] = json!(2048);

    for name in ["profile", "kernel", "rootfs"] {
        let file = root.join(name);
        fs::write(&file, b"").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    for name in [
        "db",
        "node",
        "c",
        "c/v",
        "c/s",
        "cache",
        "cache/inbox",
        "cache/artifacts",
    ] {
        let directory = root.join(name);
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let cache_lock = root.join("cache/.cache.lock");
    fs::write(&cache_lock, b"").unwrap();
    fs::set_permissions(cache_lock, fs::Permissions::from_mode(0o600)).unwrap();

    let config: HostConfig = serde_json::from_value(settings).unwrap();
    let (contract, driver) = config.validate_static().unwrap();
    let admission = RequestAdmission::new(config.data_requests(&contract)).unwrap();
    let mut node = node_configuration(&config.native, contract.bounded.clone());
    node.host_resources = None;
    let physical = sandproof_node::PhysicalProfileLease::activate(
        node.bounded_host.physical_storage.as_ref().unwrap(),
        &node.namespace,
        &node.firecracker,
        &node.kernel,
    )
    .unwrap();
    let disk_bytes = 4096;
    let worker = LinuxWorker::new(node).unwrap();
    let mut journal = ControllerJournal::open_complete(
        root.join("db/controller.db"),
        &config.native.namespace,
        contract.bounded,
        contract.maintenance,
        0,
    )
    .unwrap();
    let inbox = current::config();
    journal
        .initialize_lifecycle_inbox(inbox.clone(), config.source_observation, &mut NeverCrash)
        .unwrap();
    let managed = application_config(&config.native, disk_bytes).unwrap();
    let host = NodeHost::new(worker, physical, "/usr/bin/true".into());
    let app = Arc::new(ControllerApplication::new(journal, host, managed));
    let facade = HostFacade::new(app, contract.transfers, admission).unwrap();
    let templates = TemplateCache::open(
        config.template_cache,
        inbox.node.clone(),
        artifact_client,
        facade.lifecycle(),
    )
    .unwrap();
    receiver::RegisteredHost {
        facade,
        templates: Arc::new(templates),
        compute: driver.compute,
        node: inbox.node,
        retention_slots: inbox.max_sessions,
        native_namespace: config.native.namespace,
        checkpoint_save: None,
        checkpoint_preparation: None,
    }
}

fn selected_route(
    origin: &sandproof_protocol::lifecycle::AcceptedLifecycleIntent,
) -> RestoreRouteIdentity {
    let session = origin.request.binding.session.clone();
    let mut operation = origin.request.binding.key.clone();
    operation.sequence = 2.try_into().unwrap();
    RestoreRouteIdentity {
        operation,
        execution: TargetExecution {
            incarnation: 101.try_into().unwrap(),
            generation: 2.try_into().unwrap(),
            target: TargetId::Original {
                session: session.clone(),
            },
            session,
        },
        port: 31000.try_into().unwrap(),
        listener: ContentDigest::from_sha256([12; 32]),
    }
}

#[tokio::test]
#[ignore = "real protected Linux host assembly requires a private root-owned filesystem"]
async fn protected_registered_host_dispatches_selected_create_and_rejects_unknown_origin() {
    let directory = tempfile::Builder::new()
        .prefix("sp-create-")
        .tempdir_in("/var/lib")
        .unwrap();
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let certificates = tls::certificates_with_dual_roles();
    let limits = Limits::new(4, Duration::from_secs(2), Duration::from_secs(5)).unwrap();
    let inbox = current::config();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let roots = vec![certificates.ca.der().clone()];
    let artifact_client = ArtifactClient::new(
        ClientTls::new(
            certificates.host.material(),
            roots.clone(),
            vec![certificates.center.pin()],
        )
        .unwrap(),
        address,
        "center.test".into(),
        inbox.node.clone(),
        limits,
        Duration::from_secs(5),
        Duration::from_secs(5),
    )
    .unwrap();
    let handler = registered_host(directory.path(), artifact_client);
    let server = InternalServer::new(
        ServerTls::new(
            certificates.host.material(),
            roots.clone(),
            vec![certificates.center.pin()],
        )
        .unwrap(),
        inbox.node.clone(),
        limits,
        handler,
    )
    .with_center_peer(
        CenterPeerRegistration::new(
            inbox.center,
            inbox.node.clone(),
            vec![certificates.center.pin()],
        )
        .unwrap(),
    )
    .unwrap();
    let endpoint = RegisteredEndpoint::new(address, "host.test".into(), inbox.node).unwrap();
    let client = InternalClient::new(
        ClientTls::new(
            certificates.center.material(),
            roots,
            vec![certificates.host.pin()],
        )
        .unwrap(),
        endpoint,
        limits,
    );
    let (stop, shutdown) = oneshot::channel();
    let serve = tokio::spawn(async move { server.serve(listener, shutdown).await });

    let origin = current::request();
    client.record_lifecycle(&origin).await.unwrap();
    let selected = selected_route(&origin);

    let old = client.observe_lifecycle_create(&origin).await.unwrap();
    assert_eq!(old.readiness, CurrentCreateReadiness::Pending);
    let exact = client
        .observe_checkpoint_create(&origin, &selected)
        .await
        .unwrap();
    assert_eq!(exact, old);
    assert!(!exact.historical_create_succeeded);

    let mut unknown = origin.clone();
    let sandproof_protocol::lifecycle::LifecycleOperation::Create { create, .. } =
        &mut unknown.request.operation
    else {
        unreachable!()
    };
    create.timeout_ms += 1;
    let error = client
        .observe_checkpoint_create(&unknown, &selected)
        .await
        .unwrap_err();
    assert!(
        matches!(error, sandproof_internal::TransportError::Rejected),
        "{error:?}"
    );

    stop.send(()).unwrap();
    serve.await.unwrap().unwrap();
}
