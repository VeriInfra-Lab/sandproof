use super::{ControllerJournal, WorkAction, core};
use crate::{JournalError, application::AbortUnlaunchedPermit};

impl ControllerJournal {
    pub(crate) fn unlaunched_abort_permit(
        &self,
        action: &WorkAction<core::EffectId>,
    ) -> Result<Option<AbortUnlaunchedPermit>, JournalError> {
        let core::Command::AbortPrepare {
            sandbox,
            epoch,
            generation,
            vm,
            slot,
        } = *action.command.command()
        else {
            return Ok(None);
        };
        let world = self.world()?;
        if !self.matches_current_abort_prepare(&world, action)?
            || !matches!(
                world.effect_status(&action.command),
                Some(core::EffectStatus::Dispatched | core::EffectStatus::OutcomeUnknown)
            )
            || world.vm_record(vm).is_some()
            || world.slot_record(slot).is_some()
        {
            return Ok(None);
        }

        // DispatchPrepare requires the exact opening worker fence. The initial
        // attempt and its positive Ready row prove this prerequisite was never
        // established. Current terminal intent revokes any future open or
        // Prepare dispatch. The store lease excludes another controller writer.
        let open = core::EffectId::initial(core::Command::InstallFence {
            sandbox,
            epoch,
            terminal: false,
        });
        let terminal = core::LogicalEffectId {
            command: core::Command::InstallFence {
                sandbox,
                epoch,
                terminal: true,
            },
        };
        if world.effect_status(&open) != Some(core::EffectStatus::Committed)
            || !world
                .logical_effect(&open.logical)
                .is_some_and(|row| row.current_attempt == open.attempt && row.result.is_none())
            || !world.logical_effect(&terminal).is_some_and(|row| {
                matches!(
                    row.result,
                    Some(core::LogicalEffectResult::Succeeded { .. })
                )
            })
        {
            return Ok(None);
        }

        let mut rows = self
            .journal
            .connection
            .prepare("SELECT action_json, dispatch_state FROM outbox WHERE sandbox_id=?1")?;
        let mut original_ready = false;
        let mut abort_claimed = false;
        for row in rows.query_map([action.identity.sandbox.as_str()], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?))
        })? {
            let (encoded, state) = row?;
            let saved: WorkAction<core::EffectId> = serde_json::from_slice(&encoded)?;
            if saved.command == open {
                original_ready = state == "ready"
                    && saved.identity.operation == action.identity.operation
                    && saved.identity.owner == action.identity.owner
                    && saved.identity.sandbox == action.identity.sandbox
                    && saved.identity.generation == generation
                    && saved.identity.epoch == epoch;
            }
            if matches!(saved.command.command(), core::Command::PrepareVm {
                vm: prepared_vm, slot: prepared_slot, ..
            } if *prepared_vm == vm || *prepared_slot == slot)
            {
                return Ok(None);
            }
            if saved == *action {
                abort_claimed = matches!(state.as_str(), "dispatched" | "receipted");
            }
        }
        // With a registered credential, keep the original ordinary cleanup.
        // A local write without SQLite registration remains subject to the
        // host's read-only credential absence check and retains uncertainty.
        if !original_ready || !abort_claimed || self.original_data_credential(sandbox)?.is_some() {
            return Ok(None);
        }
        Ok(Some(AbortUnlaunchedPermit(action.clone())))
    }
}
