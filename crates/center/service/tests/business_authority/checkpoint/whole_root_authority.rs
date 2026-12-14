use super::*;
use crate::lifecycle_public::{OWNER_KEY, public_credentials, read_public, send_public};
use axum::http::StatusCode;
use sandproof_api::{admission::RequestAdmission, checkpoint::router_with_admission};
use sandproof_center_service::{CenterCheckpointPort, CheckpointSaveHost, CheckpointSavePolicy};
use sandproof_controller_service::application::Clock;
use sandproof_protocol::checkpoint::{
    Acceptance, Completion, OperationView,
    host::{SaveAdoption, SaveDispatch, WHOLE_ROOT_SCOPE, WholeRootSaveMaterial},
};
use std::{cell::Cell, sync::Arc};

const SUBMIT: &str = "/sandproof/lifecycle/checkpoint-operations";
const ORIGINAL: &str = "/sandproof/lifecycle/operations/1/1";

struct FixedClock;

impl Clock for FixedClock {
    fn now_ms(&self) -> Result<i64, PortError> {
        Ok(i64::try_from(NOW).unwrap())
    }
}

fn protected_input() -> (
    BusinessEnvelope<RegistryMetadata>,
    TemplateBinding,
    WholeRootSaveMaterial,
) {
    registered_input("base", "r1")
}

fn registered_input(
    template: &str,
    guest_revision: &str,
) -> (
    BusinessEnvelope<RegistryMetadata>,
    TemplateBinding,
    WholeRootSaveMaterial,
) {
    let state = envelope_with_owners(&["8"]);
    let mut descriptor = descriptor(template, None);
    descriptor.revision = guest_revision.into();
    descriptor.kernel.sha256 =
        "389fe460c1fafe67ad8af33be30e96ef23c5e85cd6462049f28c85ddb833499e".into();
    descriptor.kernel.size_bytes = 45_435_440;
    let mut encoded = serde_json::to_value(state).unwrap();
    encoded["metadata"]["catalog"]["templates"][0] = serde_json::to_value(&descriptor).unwrap();
    encoded["metadata"]["registrations"][0] = serde_json::to_value(TemplateRegistration {
        revision: format!("{template}-{guest_revision}")
            .as_str()
            .try_into()
            .unwrap(),
        template_id: template.into(),
    })
    .unwrap();
    let material = WholeRootSaveMaterial {
        template: ContentDigest::from_sha256(descriptor.canonical_digest().unwrap()),
        base: digest(0x22),
        tool: digest(3),
        writer_runtime: digest(4),
        mount_rules: digest(5),
        capture_policy: digest(6),
    };
    (
        serde_json::from_value(encoded).unwrap(),
        descriptor,
        material,
    )
}

fn limits() -> CheckpointLimits {
    CheckpointLimits {
        max_operations: 8,
        max_storage_bytes_per_owner: 100,
        max_executions_per_owner: 2,
        default_retention_ms: 3000,
        max_retention_ms: 4000,
        result_retention_ms: 2000,
    }
}

fn attach(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    limit: usize,
) -> SharedBusinessAuthority {
    let (ledger, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap())
}

fn running_standard(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
) -> (
    SharedBusinessAuthority,
    usize,
    TargetPrecondition,
    WholeRootSaveMaterial,
) {
    running_registered_standard(fixture, proxy, "base", "r1")
}

fn running_registered_standard(
    fixture: &Engine,
    proxy: &reply_loss::ReplyLoss,
    template: &str,
    guest_revision: &str,
) -> (
    SharedBusinessAuthority,
    usize,
    TargetPrecondition,
    WholeRootSaveMaterial,
) {
    use sandproof_internal::cache::{CacheAvailability, CacheRequest};
    let (mut state, descriptor, material) = registered_input(template, guest_revision);
    let revision: ResourceId = format!("{template}-{guest_revision}")
        .as_str()
        .try_into()
        .unwrap();
    state.metadata = state
        .metadata
        .with_standard_whole_root_checkpoints(limits(), revision.clone(), material)
        .unwrap();
    let limit = state.required_block_bytes();
    let (ledger, _) = RedisLedger::initialize(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
        &state,
    )
    .unwrap();
    let mut authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    let node = wire::node("host-a");
    let original = CacheRequest {
        node: node.clone(),
        revision: revision.clone(),
        digest: *material.template.as_bytes(),
        descriptor,
    };
    authority
        .register_cache(
            &original,
            &CacheAvailability {
                node,
                revision: revision.clone(),
                digest: original.digest,
            },
        )
        .unwrap();
    let params = sandproof_protocol::lifecycle::CreateParameters {
        template_revision: revision,
        template_digest: original.digest,
        ..lifecycle_parameters()
    };
    let target = running_target_with_parameters(&mut authority, &"8".try_into().unwrap(), &params);
    (authority, limit, target, material)
}

#[test]
fn exact_memcg_descriptor_and_read_only_base_are_required() {
    let (state, _, material) = protected_input();
    let revision: ResourceId = "base-r1".try_into().unwrap();
    for invalid in [
        WholeRootSaveMaterial {
            base: digest(8),
            ..material
        },
        WholeRootSaveMaterial {
            mount_rules: digest(0),
            ..material
        },
        WholeRootSaveMaterial {
            template: digest(99),
            ..material
        },
    ] {
        assert!(
            state
                .metadata
                .clone()
                .with_standard_whole_root_checkpoints(limits(), revision.clone(), invalid)
                .is_err()
        );
    }
    let mut wrong_kernel = material;
    wrong_kernel.template =
        ContentDigest::from_sha256(descriptor("base", None).canonical_digest().unwrap());
    assert!(matches!(
        envelope().metadata.with_standard_whole_root_checkpoints(
            limits(),
            revision.clone(),
            wrong_kernel
        ),
        Err(PortError::Invalid)
    ));
    state
        .metadata
        .with_standard_whole_root_checkpoints(limits(), revision, material)
        .unwrap();
}

struct Host<'a> {
    material: Cell<Option<WholeRootSaveMaterial>>,
    calls: Cell<(u8, u8)>,
    lose_publication_reply: Cell<Option<&'a reply_loss::ReplyLoss>>,
}

impl Host<'_> {
    fn receipt(&self, request: &SaveDispatch) -> SaveAdoption {
        SaveAdoption {
            intent: request.intent.clone(),
            manifest: digest(7),
            adoption: digest(8),
            reserved_bytes: 72.try_into().unwrap(),
            physical_parents: Vec::new(),
            whole_root_material: self.material.get(),
        }
    }
}

impl CheckpointSaveHost for Host<'_> {
    fn send_save(&self, request: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError> {
        let (sends, observations) = self.calls.get();
        assert_eq!(sends, 0);
        self.calls.set((1, observations));
        Ok(Some(self.receipt(request)))
    }

    fn observe_save(&self, request: &SaveDispatch) -> Result<Option<SaveAdoption>, PortError> {
        let (sends, observations) = self.calls.get();
        self.calls.set((sends, observations + 1));
        if let Some(proxy) = self.lose_publication_reply.take() {
            proxy.lose_after(1);
        }
        Ok(Some(self.receipt(request)))
    }
}

fn assert_unversioned_or_wrong_adoption(
    host: &Host<'_>,
    material: WholeRootSaveMaterial,
    mut observe: impl FnMut() -> Result<(), PortError>,
) {
    assert_eq!(observe(), Err(PortError::Conflict));
    for wrong in [
        WholeRootSaveMaterial {
            template: digest(10),
            ..material
        },
        WholeRootSaveMaterial {
            base: digest(11),
            ..material
        },
        WholeRootSaveMaterial {
            tool: digest(12),
            ..material
        },
        WholeRootSaveMaterial {
            mount_rules: digest(13),
            ..material
        },
        WholeRootSaveMaterial {
            capture_policy: digest(14),
            ..material
        },
        WholeRootSaveMaterial {
            writer_runtime: digest(15),
            ..material
        },
    ] {
        host.material.set(Some(wrong));
        assert_eq!(observe(), Err(PortError::Conflict));
    }
}

#[tokio::test]
async fn public_standard_whole_root_requires_original_versioned_host_adoption() {
    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, expected, material) = running_standard(&fixture, &proxy);
    let (first, _, _) = save(&expected, 1, "unused");
    let (second, _, _) = save(&expected, 2, "unused");
    let first = serde_json::to_value(first).unwrap();
    let second = serde_json::to_value(second).unwrap();
    let (_, application, _) = templates::application(&authority, false);
    let application = Arc::new(application.with_clock(Arc::new(FixedClock)));
    let router = router_with_admission(
        Arc::new(CenterCheckpointPort::new(
            Arc::clone(&application),
            CheckpointSavePolicy {
                writer_revision: None,
                scope: WHOLE_ROOT_SCOPE.try_into().unwrap(),
                storage_bytes: 100.try_into().unwrap(),
                historical_fork: None,
                allow_restore: false,
                allow_conditional_close: false,
            },
        )),
        public_credentials(),
        Arc::new(RequestAdmission::default()),
    )
    .unwrap();
    let accepted = send_public(&router, "POST", SUBMIT, OWNER_KEY, Some(&first)).await;
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let original = read_public::<Acceptance>(accepted).await.operation;
    assert_eq!(
        send_public(&router, "POST", SUBMIT, OWNER_KEY, Some(&second))
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    let host = Host {
        material: Cell::new(None),
        calls: Cell::new((0, 0)),
        lose_publication_reply: Cell::new(None),
    };
    assert_unversioned_or_wrong_adoption(&host, material, || {
        application.drive_checkpoint_save(&original, &host)
    });
    let reconciling = send_public(&router, "GET", ORIGINAL, OWNER_KEY, None).await;
    assert_eq!(
        read_public::<OperationView>(reconciling).await.outcome,
        Outcome::Reconciling {}
    );

    host.material.set(Some(material));
    host.lose_publication_reply.set(Some(&proxy));
    assert_eq!(
        application.drive_checkpoint_save(&original, &host),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(
        send_public(&router, "GET", ORIGINAL, OWNER_KEY, None)
            .await
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(host.calls.get(), (1, 7));
    drop((application, router, authority));
    fixture.stop();
    fixture.start();
    let authority = attach(&fixture, &proxy, limit);
    let ready = authority
        .query_checkpoint_operation(&original.owner, original.window, original.sequence, NOW)
        .unwrap();
    let Outcome::Ready {
        completion: Completion::Saved { checkpoint },
    } = ready.outcome
    else {
        panic!("expected the exact adopted whole-root material");
    };
    assert_eq!(checkpoint.scope.as_str(), WHOLE_ROOT_SCOPE);
    assert_eq!(checkpoint.template_revision.as_str(), "base-r1");
    assert_eq!(
        authority.query_checkpoint(&original.owner, &checkpoint.checkpoint, NOW),
        Ok(checkpoint)
    );
}

async fn submit_original(router: &axum::Router, request: &Request) -> Acceptance {
    let response = send_public(
        router,
        "POST",
        SUBMIT,
        OWNER_KEY,
        Some(&serde_json::to_value(request).unwrap()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    read_public(response).await
}

#[tokio::test]
async fn registered_restore_revision_reaches_the_host_freeze_mode() {
    use sandproof_host_service::checkpoint_material::restore::RestoreFreezeMode;
    use sandproof_internal::checkpoint_restore::{
        RestorePreparationAction, RestorePreparationCall,
    };
    use sandproof_protocol::checkpoint::restore::RestorePoll;

    let diagnostic = "stable-memcg-session-freeze-evidence-v1";
    let resumable = "stable-memcg-session-fenced-resume-v3";
    for (template, guest_revision, expected_mode) in [
        ("wholecheckpoint", diagnostic, RestoreFreezeMode::Diagnostic),
        ("wholecheckpoint", resumable, RestoreFreezeMode::Resumable),
        (
            "wholecheckpoint",
            "stable-memcg-session-active-sdk-v1",
            RestoreFreezeMode::Legacy,
        ),
        ("othercheckpoint", diagnostic, RestoreFreezeMode::Legacy),
        ("prewholecheckpoint", resumable, RestoreFreezeMode::Legacy),
    ] {
        let fixture = Engine::new();
        let proxy = reply_loss::ReplyLoss::new(fixture.address);
        let (authority, _, expected, material) =
            running_registered_standard(&fixture, &proxy, template, guest_revision);
        let (save, _, _) = save(&expected, 1, "unused");
        let (_, application, _) = templates::application(&authority, false);
        let application = Arc::new(application.with_clock(Arc::new(FixedClock)));
        let router = router_with_admission(
            Arc::new(CenterCheckpointPort::new(
                Arc::clone(&application),
                CheckpointSavePolicy {
                    writer_revision: None,
                    scope: WHOLE_ROOT_SCOPE.try_into().unwrap(),
                    storage_bytes: 100.try_into().unwrap(),
                    historical_fork: None,
                    allow_restore: true,
                    allow_conditional_close: false,
                },
            )),
            public_credentials(),
            Arc::new(RequestAdmission::default()),
        )
        .unwrap();
        let original = submit_original(&router, &save).await.operation;
        let host = Host {
            material: Cell::new(Some(material)),
            calls: Cell::new((0, 0)),
            lose_publication_reply: Cell::new(None),
        };
        application.drive_checkpoint_save(&original, &host).unwrap();
        let saved = authority
            .query_checkpoint_operation(&original.owner, original.window, original.sequence, NOW)
            .unwrap();
        let Outcome::Ready {
            completion: Completion::Saved { checkpoint },
        } = saved.outcome
        else {
            panic!("the registered original checkpoint was not adopted");
        };
        let restore = Request {
            sequence: 2.try_into().unwrap(),
            action: Action::Restore {
                expected,
                checkpoint: checkpoint.checkpoint,
            },
            ..save
        };
        let accepted = submit_original(&router, &restore).await;
        let (dispatch, poll) = authority
            .checkpoint_restore_dispatch(&wire::node("host-a"), &accepted.operation)
            .unwrap();
        assert_eq!(poll, RestorePoll::Start);
        let original = RestorePreparationCall {
            dispatch,
            action: RestorePreparationAction::Prepare,
        };
        let received: RestorePreparationCall =
            serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
        assert!(received.dispatch.valid());
        assert_eq!(
            received.dispatch.template_revision.as_str(),
            format!("{template}-{guest_revision}")
        );
        assert_eq!(
            RestoreFreezeMode::for_revision(&received.dispatch.template_revision),
            expected_mode
        );
        assert_eq!(
            RestoreFreezeMode::for_revision(&guest_revision.try_into().unwrap()),
            RestoreFreezeMode::Legacy
        );
    }
}
