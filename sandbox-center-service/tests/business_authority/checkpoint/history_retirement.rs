use super::*;
use sandproof_center_service::checkpoint::{
    CheckpointRetirementHost, MaterialRetirement, MaterialRetirementProgress,
    MaterialRetirementReceipt,
};
use sandproof_protocol::internal::NodeIdentity;

#[derive(Default)]
struct RetirementHost {
    available: bool,
    observed: std::cell::RefCell<Vec<MaterialRetirement>>,
}

impl CheckpointRetirementHost for RetirementHost {
    fn retire_material(
        &self,
        permit: &MaterialRetirement,
    ) -> Result<Option<(NodeIdentity, MaterialRetirementReceipt)>, PortError> {
        self.observed.borrow_mut().push(permit.clone());
        Ok(self.available.then(|| {
            (
                permit.host.clone(),
                MaterialRetirementReceipt {
                    retirement: permit.clone(),
                    released_bytes: 30,
                },
            )
        }))
    }
}

fn canonical_save(
    owner: &TenantId,
    expected: &TargetPrecondition,
    window: u64,
    sequence: u64,
) -> (Request, Allocation, CheckpointId) {
    let (mut request, mut allocation, checkpoint) = save(
        expected,
        sequence,
        &format!("cp-{}-{window:016x}-{sequence:016x}", owner.as_str()),
    );
    request.window = window.try_into().unwrap();
    let Allocation::Save { storage_bytes, .. } = &mut allocation else {
        unreachable!()
    };
    *storage_bytes = 30;
    (request, allocation, checkpoint)
}

fn publish_save(authority: &SharedBusinessAuthority, operation: &OperationKey, now_ms: u64) {
    let plan = authority.claim_checkpoint_dispatch(operation).unwrap();
    authority
        .observe_checkpoint_operation(
            &plan.host,
            &CheckpointReceipt {
                plan: plan.clone(),
                disposition: HostDisposition::Adopted {
                    manifest: digest(10),
                    adoption: digest(11),
                    reserved_bytes: 30,
                    physical_parents: Vec::new(),
                },
            },
            now_ms,
        )
        .unwrap();
}

fn delete_request(save: &Request, window: u64, sequence: u64, checkpoint: CheckpointId) -> Request {
    Request {
        window: window.try_into().unwrap(),
        sequence: sequence.try_into().unwrap(),
        action: Action::Delete { checkpoint },
        ..save.clone()
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "three full cycles across original save and delete windows"
)]
fn retired_save_history_recycles_operation_slots_without_reusing_original_id() {
    let fixture = Engine::new();
    let proxy = reply_loss::ReplyLoss::new(fixture.address);
    let (mut authority, limit, owner, expected) = running_with_operation_limit(&fixture, &proxy, 2);
    let held_host = RetirementHost::default();
    let ready_host = RetirementHost {
        available: true,
        ..RetirementHost::default()
    };
    let (first, first_allocation, first_id) = canonical_save(&owner, &expected, 1, 1);
    let (second, second_allocation, second_id) = canonical_save(&owner, &expected, 1, 2);
    let first_key = authority
        .accept_checkpoint_operation(&owner, &first, first_allocation.clone(), NOW)
        .unwrap()
        .operation;
    publish_save(&authority, &first_key, NOW);
    let first_delete = delete_request(&first, 1, 4, first_id);
    let original_deletion = authority
        .logically_delete_checkpoint(&owner, &first_delete, NOW + 10)
        .unwrap();
    assert_eq!(
        authority.pending_checkpoint_material_retirements(NOW + 10),
        Ok(vec![first_key.clone()])
    );
    assert_eq!(
        authority.drive_checkpoint_material_retirement_for_save(&first_key, NOW + 10, &held_host),
        Ok(MaterialRetirementProgress::Held)
    );

    let second_key = authority
        .accept_checkpoint_operation(&owner, &second, second_allocation, NOW + 10)
        .unwrap()
        .operation;
    publish_save(&authority, &second_key, NOW + 10);
    close_public_window(&mut authority, &owner, first.window);
    assert_eq!(
        authority.logically_delete_checkpoint(&owner, &first_delete, 200),
        Ok(original_deletion)
    );
    let second_delete = delete_request(&second, 3, 2, second_id);
    authority
        .logically_delete_checkpoint(&owner, &second_delete, 200)
        .unwrap();
    assert_eq!(
        authority.drive_checkpoint_material_retirement_for_save(&second_key, 200, &ready_host),
        Ok(MaterialRetirementProgress::Settled)
    );

    // Reopen the real Redis ledger with one original permit still unsettled.
    drop(authority);
    let (redis, _) = RedisLedger::open(
        engine::endpoint(proxy.address),
        Engine::config(limit),
        fixture.lease(),
    )
    .unwrap();
    let authority = SharedBusinessAuthority::new(CenterAuthority::attach(redis).unwrap());
    authority
        .refresh_node(&wire::node("host-a"), 4000, resources(2))
        .unwrap();
    let (third, third_allocation, third_id) = canonical_save(&owner, &expected, 3, 3);
    assert_eq!(
        authority.pending_checkpoint_material_retirements(2020),
        Ok(vec![first_key.clone()])
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &third, third_allocation.clone(), 2020),
        Err(PortError::QuotaExceeded)
    );

    let permit = held_host.observed.borrow()[0].clone();
    assert_eq!(
        authority.drive_checkpoint_material_retirement_for_save(&first_key, 2020, &ready_host),
        Ok(MaterialRetirementProgress::Settled)
    );
    assert_eq!(ready_host.observed.borrow()[1], permit);
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &third, third_allocation.clone(), 2020),
        Err(PortError::QuotaExceeded)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &third, first_allocation.clone(), 2200),
        Err(PortError::Conflict)
    );
    let third_key = authority
        .accept_checkpoint_operation(&owner, &third, third_allocation, 2200)
        .unwrap()
        .operation;
    assert_eq!(
        authority.query_checkpoint_operation(&owner, first.window, first.sequence, 2200),
        Err(PortError::NotFound)
    );
    assert_eq!(
        authority.accept_checkpoint_operation(&owner, &first, first_allocation, 2200),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.logically_delete_checkpoint(&owner, &first_delete, 2200),
        Err(PortError::Conflict)
    );
    assert_eq!(
        authority.confirm_checkpoint_material_retirement(
            &permit.host,
            &MaterialRetirementReceipt {
                retirement: permit.clone(),
                released_bytes: 30
            },
        ),
        Err(PortError::NotFound)
    );
    assert!(
        authority
            .checkpoint_work(&ready_host.observed.borrow()[0].host, &second_key)
            .is_ok()
    );
    publish_save(&authority, &third_key, 2200);
    let third_delete = delete_request(&third, 3, 4, third_id);
    authority
        .logically_delete_checkpoint(&owner, &third_delete, 2200)
        .unwrap();
    assert_eq!(
        authority.drive_checkpoint_material_retirement_for_save(&third_key, 2200, &ready_host),
        Ok(MaterialRetirementProgress::Settled)
    );
}
