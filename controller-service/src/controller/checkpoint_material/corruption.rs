//! Durable observations from the original historical Fork material reader.
use super::{
    CheckpointMaterialTarget, ControllerJournal, HostCheckpointMaterialPlan, PreparationBinding,
    WorldTransaction, bound_root, ownership, preparation,
};
use crate::{
    JournalError,
    application::branching::historical::{HistoricalMaterialCorruption, HistoricalPrepareCall},
};
use rusqlite::{Connection, OptionalExtension, params};
use sandproof_protocol::{
    checkpoint::{TargetId, host::ForkReadIntent},
    lifecycle::ContentDigest,
};
use sha2::{Digest, Sha256};
use std::path::Path;

const TABLE: &str = "host_checkpoint_fork_corruption";
const SQL: &str = "CREATE TABLE host_checkpoint_fork_corruption (
    operation BLOB PRIMARY KEY NOT NULL REFERENCES host_checkpoint_material_reader(operation) ON DELETE CASCADE,
    binding BLOB NOT NULL CHECK(length(binding)=32),
    evidence BLOB NOT NULL CHECK(length(evidence)=32)
)";

pub(super) fn install(tx: &WorldTransaction<'_>) -> Result<(), JournalError> {
    if !preparation::has_schema(tx, TABLE, SQL)? {
        tx.execute_batch(SQL)?;
    }
    Ok(())
}

impl HostCheckpointMaterialPlan {
    pub(crate) fn matches_fork_capture(&self, claim: &ForkReadIntent) -> bool {
        let target = match (&self.source.target, &claim.captured.target) {
            (CheckpointMaterialTarget::Root, TargetId::Original { session }) => {
                session == &claim.captured.session
            }
            (CheckpointMaterialTarget::Branch { sandbox }, TargetId::Branch { branch }) => {
                sandbox == branch
            }
            _ => false,
        };
        target
            && self.source.session == claim.captured.session
            && self.source.incarnation == claim.captured.incarnation
            && self.source.generation == claim.captured.generation
            && self.template_revision == claim.template_revision
            && self.scope == claim.scope
    }
}

pub(super) fn recorded(connection: &Connection, operation: &[u8]) -> Result<bool, JournalError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM host_checkpoint_fork_corruption WHERE operation=?1)",
        [operation],
        |row| row.get(0),
    )?)
}

struct ReceiptBinding<'a> {
    operation: Vec<u8>,
    digest: [u8; 32],
    reader: ContentDigest,
    call: &'a HistoricalPrepareCall,
    preparation: &'a PreparationBinding<'a>,
}

impl<'a> ReceiptBinding<'a> {
    fn load(
        connection: &Connection,
        preparation: &'a PreparationBinding<'a>,
        call: &'a HistoricalPrepareCall,
    ) -> Result<Self, JournalError> {
        let (operation, original) = preparation.key_and_bytes()?;
        let reader: Vec<u8> = connection.query_row(
            "SELECT binding FROM host_checkpoint_material_reader WHERE operation=?1 AND finished=0",
            [&operation],
            |row| row.get(0),
        )?;
        let (work, _) = ownership::decode_reader(&reader)?;
        if work != preparation.original.reader {
            return Err(JournalError::Conflict);
        }
        let reader = ContentDigest::from_sha256(Sha256::digest(reader).into());
        let digest = Sha256::digest(serde_json::to_vec(&(
            "historical-fork-corruption-binding-v1",
            &call.material,
            call.original_prepare,
            &call.branches.batch,
            &call.branches.targets,
            original,
            reader,
        ))?)
        .into();
        Ok(Self {
            operation,
            digest,
            reader,
            call,
            preparation,
        })
    }

    fn receipt(&self, evidence: ContentDigest) -> Box<HistoricalMaterialCorruption> {
        Box::new(HistoricalMaterialCorruption {
            material: self.call.material.clone(),
            original_prepare: self.preparation.original.original_prepare,
            carrier: self.preparation.carrier.clone(),
            reader_binding: self.reader,
            evidence,
        })
    }
}

impl ControllerJournal {
    pub(crate) fn checkpoint_fork_corruption(
        &self,
        root: &Path,
        preparation: &PreparationBinding<'_>,
        call: &HistoricalPrepareCall,
    ) -> Result<Option<Box<HistoricalMaterialCorruption>>, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        bound_root(connection, root)?;
        let (operation, _) = preparation.key_and_bytes()?;
        let previous: Option<(Vec<u8>, Vec<u8>)> = connection
            .query_row(
                "SELECT binding, evidence FROM host_checkpoint_fork_corruption WHERE operation=?1",
                [&operation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((original, evidence)) = previous else {
            return Ok(None);
        };
        let binding = ReceiptBinding::load(connection, preparation, call)?;
        let evidence: [u8; 32] = evidence
            .try_into()
            .map_err(|_| JournalError::CorruptStore)?;
        if original.as_slice() != binding.digest || evidence == [0; 32] {
            return Err(JournalError::Conflict);
        }
        Ok(Some(binding.receipt(ContentDigest::from_sha256(evidence))))
    }

    pub(crate) fn checkpoint_fork_undispatched(
        &self,
        preparation: &PreparationBinding<'_>,
    ) -> Result<bool, JournalError> {
        let connection = &self.journal.connection;
        self.committed_world.ensure_ready(connection)?;
        preparation::undispatched(connection, preparation)
    }

    pub(crate) fn record_checkpoint_fork_corruption(
        &mut self,
        root: &Path,
        preparation: &PreparationBinding<'_>,
        call: &HistoricalPrepareCall,
        witness: ContentDigest,
    ) -> Result<Box<HistoricalMaterialCorruption>, JournalError> {
        let tx = WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?;
        bound_root(&tx, root)?;
        if !preparation::undispatched(&tx, preparation)? {
            return Err(JournalError::Conflict);
        }
        let binding = ReceiptBinding::load(&tx, preparation, call)?;
        let evidence = ContentDigest::from_sha256(
            Sha256::digest(serde_json::to_vec(&(binding.digest, witness))?).into(),
        );
        tx.execute(
            "INSERT INTO host_checkpoint_fork_corruption(operation,binding,evidence)
             VALUES(?1,?2,?3)",
            params![
                binding.operation,
                binding.digest.as_slice(),
                evidence.as_bytes().as_slice()
            ],
        )?;
        tx.commit()?;
        Ok(binding.receipt(evidence))
    }
}
