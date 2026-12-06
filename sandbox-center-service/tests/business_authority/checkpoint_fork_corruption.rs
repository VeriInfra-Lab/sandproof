use super::*;
use crate::lifecycle_public::{OTHER_KEY, OWNER_KEY, public_credentials, read_public, send_public};
use axum::http::StatusCode;
use sandproof_api::{admission::RequestAdmission, checkpoint::router_with_admission};
use sandproof_center_service::{
    CenterCheckpointPort, CheckpointSavePolicy,
    checkpoint::CheckpointPlan,
    historical_fork::{HistoricalForkHost, HistoricalHostReceipt, HistoricalHostWork},
};
use sandproof_controller_service::CheckpointMaterialReaderReleased;
use std::sync::Arc;

struct OriginalHost<'a> {
    observation: &'a HistoricalForkObservation,
    reader: Option<CheckpointMaterialReaderReleased>,
}

impl HistoricalForkHost for OriginalHost<'_> {
    fn drive_fork(
        &self,
        original: &CheckpointPlan,
        work: HistoricalHostWork<'_>,
    ) -> Result<Option<HistoricalHostReceipt>, PortError> {
        let material = match (work, self.observation) {
            (
                HistoricalHostWork::Observe(material),
                HistoricalForkObservation::MaterialCorrupt { .. },
            )
            | (HistoricalHostWork::Discard(material), HistoricalForkObservation::Cleaned(_)) => {
                material
            }
            _ => panic!("reconcile only the original claimed operation"),
        };
        assert_eq!(material.reader, original.operation);
        assert_eq!(Some(material.adoption), original.input_adoption);
        Ok(Some(HistoricalHostReceipt {
            authenticated_node: original.host.clone(),
            original: original.clone(),
            observation: self.observation.clone(),
            reader: self.reader.clone(),
        }))
    }
}

struct UnreachableHost;

impl HistoricalForkHost for UnreachableHost {
    fn drive_fork(
        &self,
        _original: &CheckpointPlan,
        work: HistoricalHostWork<'_>,
    ) -> Result<Option<HistoricalHostReceipt>, PortError> {
        assert!(matches!(work, HistoricalHostWork::Observe(_)));
        Err(PortError::OutcomeUnknown)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::too_many_lines,
    reason = "check one durable Fork across the original observation, reopen and reader cleanup"
)]
async fn confirmed_material_corruption_waits_for_original_reader_before_failure() {
    let mut fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (authority, limit, owner, expected) = running(&fixture, &proxy);
    let request = adopt(&authority, &owner, &expected);
    let accepted = authority
        .accept_historical_fork(&owner, &request, &provision(), NOW)
        .unwrap();
    let operation = &accepted.operation;
    let plan = authority
        .claim_historical_fork_dispatch(operation, NOW)
        .unwrap();
    let view = |authority: &SharedBusinessAuthority| {
        authority
            .query_checkpoint_operation(&owner, request.window, request.sequence, NOW)
            .unwrap()
            .outcome
    };
    let checkpoint: CheckpointId = "history-b".try_into().unwrap();
    let reader_held = |authority: &SharedBusinessAuthority| {
        authority
            .checkpoint_has_pending_readers(&owner, &checkpoint)
            .unwrap()
    };
    let competing = Request {
        sequence: 3.try_into().unwrap(),
        ..request.clone()
    };
    let compete = |authority: &SharedBusinessAuthority| {
        authority.accept_historical_fork(
            &owner,
            &competing,
            &HistoricalForkProvision {
                batch: "competing".try_into().unwrap(),
                ..provision()
            },
            NOW,
        )
    };
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(save_cleanup::FixedClock));
    assert_eq!(
        app.drive_historical_fork(operation, &UnreachableHost),
        Err(PortError::OutcomeUnknown)
    );
    assert_eq!(view(&authority), Outcome::Reconciling {});
    assert!(reader_held(&authority));

    let corruption = HistoricalForkObservation::MaterialCorrupt {
        evidence: digest(13),
    };
    let mut wrong = plan.clone();
    wrong.input_adoption = Some(digest(14));
    assert_eq!(
        authority.observe_historical_fork(&plan.host, &wrong, &corruption, NOW),
        Err(PortError::Conflict)
    );
    assert_eq!(view(&authority), Outcome::Reconciling {});
    let host = OriginalHost {
        observation: &corruption,
        reader: None,
    };
    app.drive_historical_fork(operation, &host).unwrap();
    authority
        .observe_historical_fork(&plan.host, &plan, &corruption, NOW)
        .unwrap();
    assert_eq!(view(&authority), Outcome::CleaningUp {});
    assert!(reader_held(&authority));
    assert_eq!(compete(&authority), Err(PortError::QuotaExceeded));
    assert_eq!(
        authority.accept_historical_fork(&owner, &request, &provision(), NOW),
        Ok(accepted.clone())
    );
    assert_eq!(
        authority.observe_historical_fork(
            &plan.host,
            &plan,
            &HistoricalForkObservation::Prepared(candidates(&plan)),
            NOW,
        ),
        Err(PortError::Conflict)
    );

    drop(app);
    drop(authority);
    fixture.stop();
    fixture.start();
    let (ledger, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let authority = SharedBusinessAuthority::new(CenterAuthority::attach(ledger).unwrap());
    let (_, app, _) = templates::application(&authority, false);
    let app = app.with_clock(Arc::new(save_cleanup::FixedClock));
    assert_eq!(view(&authority), Outcome::CleaningUp {});
    let cleanup = discard_guest_fork(
        &plan,
        &GuestForkContext {
            runtime: &"runtime".try_into().unwrap(),
            generation: NonZeroU64::MIN,
            max_material_bytes: 100.try_into().unwrap(),
        },
        |request| {
            Ok::<_, ()>(serde_json::json!({
                "version": 1, "plan": request["plan"], "status": "discarded"
            }))
        },
    )
    .unwrap();
    let cleanup = HistoricalForkObservation::Cleaned(cleanup);
    let reader = CheckpointMaterialReaderReleased {
        operation: operation.clone(),
        node: plan.host.clone(),
        checkpoint: "history-b".try_into().unwrap(),
        manifest: plan.input_manifest.unwrap(),
        adoption: plan.input_adoption.unwrap(),
    };
    let mut stale = reader.clone();
    stale.adoption = digest(15);
    let mut foreign = reader.clone();
    foreign.operation.sequence = competing.sequence;
    for invalid in [None, Some(stale), Some(foreign)] {
        assert_eq!(
            app.drive_historical_fork(
                operation,
                &OriginalHost {
                    observation: &cleanup,
                    reader: invalid,
                },
            ),
            Err(PortError::Conflict)
        );
        assert_eq!(view(&authority), Outcome::CleaningUp {});
        assert!(reader_held(&authority));
        assert_eq!(compete(&authority), Err(PortError::QuotaExceeded));
    }
    let host = OriginalHost {
        observation: &cleanup,
        reader: Some(reader),
    };
    app.drive_historical_fork(operation, &host).unwrap();
    app.drive_historical_fork(operation, &host).unwrap();
    assert_eq!(
        view(&authority),
        Outcome::Failed {
            reason: Failure::CheckpointUnavailable,
        }
    );
    assert_eq!(
        authority.accept_historical_fork(&owner, &request, &provision(), NOW),
        Ok(accepted.clone())
    );
    assert!(!reader_held(&authority));
    assert!(authority.query_checkpoint(&owner, &checkpoint, NOW).is_ok());
    let (unrelated_save, allocation, _) = save(&expected, 4, "still-full");
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &unrelated_save, allocation, NOW),
        Err(PortError::QuotaExceeded)
    );
    assert!(compete(&authority).is_ok());

    let router = router_with_admission(
        Arc::new(CenterCheckpointPort::new(
            Arc::new(app),
            CheckpointSavePolicy {
                writer_revision: None,
                scope: "workspace".try_into().unwrap(),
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
    let path = "/sandproof/lifecycle/operations/1/2";
    let result = send_public(&router, "GET", path, OWNER_KEY, None).await;
    assert_eq!(result.status(), StatusCode::OK);
    let result: serde_json::Value = read_public(result).await;
    assert_eq!(
        result["operation"],
        serde_json::to_value(operation).unwrap()
    );
    assert_eq!(
        result["outcome"],
        serde_json::json!({"state": "failed", "reason": "checkpoint_unavailable"})
    );
    assert_eq!(
        send_public(&router, "GET", path, OTHER_KEY, None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_public(
            &router,
            "GET",
            "/sandproof/lifecycle/checkpoints/history-b",
            OWNER_KEY,
            None,
        )
        .await
        .status(),
        StatusCode::OK
    );
}
