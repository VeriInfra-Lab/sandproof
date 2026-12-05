#!/usr/bin/env python3
"""Check the production retirement seams and exercise the exact host SQL."""

import argparse
import hashlib
import itertools
import json
from pathlib import Path
import sqlite3


HOST = "controller-service/src/controller/checkpoint_material"
CENTER = "sandbox-center-service/src/checkpoint"
AUTHORITY = "sandbox-center-service/src/business/authority/checkpoint.rs"
STORE = "sandbox-center-store/src"
HOST_OWNERSHIP = f"{HOST}/ownership.rs"


def single(source, text):
    assert source.count(text) == 1, text
    return source.index(text)


def section(source, start, end=None):
    first = single(source, start)
    return source[first:] if end is None else source[first:source.index(end, first + len(start))]


def ordered(source, *parts):
    last = -1
    for part in parts:
        last = source.find(part, last + 1)
        assert last >= 0, part


def sql(source, marker):
    start = single(source, marker) + len(marker)
    return source[start:source.index('"', start)]


def check_host(read):
    material = read(f"{HOST}.rs")
    ownership = read(HOST_OWNERSHIP)
    host_retire = section(ownership, "pub fn retire_checkpoint_materials(")
    begin = "WorldTransaction::begin(&mut self.journal.connection, &self.committed_world)?"
    ordered(host_retire, begin, "if !saved.adopted", "match retire_row(&tx, permit)?",
            "tx.commit()?;", "let held: bool =", "if held {\n            return Ok(None);",
            "files::remove_published(root, saved.digest, seal)?;", begin,
            "SET removed=1 WHERE checkpoint=?1 AND removed=0", "tx.commit()?;",
            "files::finish_retirement(root, saved.digest, seal)?;", "Ok(Some(receipt))")
    ordered(host_retire, "Some(true) => {", "drop(tx);", "files::finish_retirement",
            "return Ok(Some(receipt));", "Some(false) =>")
    reserve = section(material, "pub fn reserve_checkpoint_materials(",
                      "pub fn checkpoint_material_status(")
    ordered(reserve, begin, "if cutoff(&tx, &reference.checkpoint)?",
            "require_physical_parents(&tx, root, plan)?",
            "INSERT INTO host_checkpoint_material(operation,",
            "INSERT INTO host_checkpoint_material_parent VALUES(?1,?2,?3)", "tx.commit()?;")
    pin = section(ownership, "pub(super) fn pin_reader(", "impl ControllerJournal")
    ordered(pin, "if existing.is_none()", "if cutoff(tx, &work.material.checkpoint)?",
            "INSERT INTO host_checkpoint_material_reader")
    close = section(ownership, "pub fn finish_checkpoint_reader(", "pub fn retire_checkpoint_materials(")
    ordered(close, begin, "match reader(&tx, work)?", "SET finished=1 WHERE operation=?1",
            "tx.commit()?", "Ok(CheckpointMaterialReaderReleased")
    files = read(f"{HOST}/files.rs")
    ordered(section(files, "pub(super) fn remove_published(", "pub(super) fn finish_retirement("),
            "begin_retirement(root, digest, seal)?", "FileIdentity::read", "entry_count",
            "fs::remove_file(path)?", "sync_all()?")
    version = read(f"{HOST}/version.rs")
    ordered(section(version, "pub fn retire_checkpoint_material_version(",
                    "pub fn claim_checkpoint_material_dependency_retirement("),
            begin, "capture_may_use(&tx, key)? || live_plan_uses(", "SET retired=1", "tx.commit()")
    ordered(section(version, "pub fn claim_checkpoint_material_dependency_retirement("),
            begin, "live_plan_uses(&tx", "if !retired", "INSERT INTO host_checkpoint_material_retired_dependency",
            "tx.commit()")
    adapter = read("controller-service/src/application/coordinator/checkpoint_material.rs")
    ordered(section(adapter, "fn with_checkpoint_journal<T>(", "pub fn configure_checkpoint_materials("),
            "context.expected_node()", "self.inner.lock()", "checkpoint_material_node_is_current(node)",
            "apply(&mut inner.journal)")
    ordered(section(adapter, "pub fn retire_checkpoint_materials("),
            "self.with_checkpoint_journal(context, &permit.host",
            ".retire_checkpoint_materials(root, permit, self.clock.now_ms()?)")
    held_prefix = "SELECT EXISTS(SELECT 1 FROM host_checkpoint_material_reader"
    return (
        [sql(material, f'const {name}_SQL: &str = "') for name in ("MATERIAL", "REFERENCE")]
        + [sql(ownership, f'const {name}_SQL: &str = "') for name in ("READER", "RETIRE")],
        held_prefix + sql(host_retire, '"' + held_prefix),
    )


def check_center(read):
    ledger = read(f"{CENTER}.rs")
    material = read(f"{CENTER}/material.rs")
    authority = read(AUTHORITY)
    store = read(f"{STORE}/store.rs")
    publication = section(ledger, "pub(crate) fn logically_delete(", "pub(crate) fn checkpoint(")
    assert ".retirement =" not in publication and ".deletion = Some" in publication
    ordered(section(ledger, "fn charges(&self, owner:", "fn has_room("), "if row.physically_retired() {", "0", "} else {", "additional_bytes")
    ordered(section(material, "fn has_material_references(", "fn pending_retirements("),
            "self.find_checkpoint_reader(owner, checkpoint)", "child.holds_parents()",
            "parent.checkpoint == *checkpoint && parent.adoption == adoption")
    ordered(section(material, "fn begin_retirement_at(", "pub(crate) fn confirm_retirement("),
            "if let Some(retirement)", "retirement_permit(now_ms)", "self.has_material_references(",
            ".retirement = Some(", "evidence: None", "released_bytes: None")
    ordered(section(material, "pub(crate) fn confirm_retirement("),
            "row.adopted_bytes() != Some(receipt.released_bytes)", "row.retirement.as_mut()",
            "receipt.digest()", "&state.permit.host != authenticated", "state.permit != receipt.retirement",
            "original != evidence", "state.evidence = Some(evidence)", "state.released_bytes = Some")
    ordered(section(authority, "pub fn reconcile_checkpoint_material_retirement(", "fn change_checkpoints"),
            "self.snapshot()?", "if status.evidence.is_some()", "host.retire_material(permit)?",
            "return Ok(MaterialRetirementProgress::Held)", "authenticated != permit.host",
            "self.confirm_checkpoint_material_retirement(&authenticated, &receipt)?",
            "Ok(MaterialRetirementProgress::Settled)")
    durable_authority = read(f"{STORE}/authority.rs")
    ordered(section(durable_authority, "pub fn decide<R>(", "fn commit_center("),
            "let (next, result) = decision(current)?;", "self.commit(&next)?;", "Ok(result)")
    ordered(section(durable_authority, "pub fn recover(&mut self)"), "self.observed = None",
            "self.ledger.reconnect()?", "self.ledger.read()?", "self.ledger.reaffirm(&observed)?",
            "self.observed = Some(committed.into_observed())")
    ordered(section(read(f"{STORE}/scripts.rs"), 'pub(crate) const CAS: &str = r"'),
            "'revision') ~= ARGV[3]", "'payload') ~= ARGV[7]", "'HSET'", "return 0")
    ordered(section(store, "fn write(", "fn deadline("), "scripts::CAS", "Phase::Cas",
            "return self.fence_unknown()", "self.check_health(deadline)",
            "return self.fence_unknown()", "Ok(Committed(", "fn fence_unknown",
            "self.write_fenced = true", "StoreError::OutcomeUnknown")
    ordered(read("sandbox-center-service/src/checkpoint_dispatch.rs"),
            "impl CheckpointRetirementHost for crate::RegisteredHosts", "self.client(&permit.host)?",
            "client.checkpoint_retirement(permit)", "client.node_identity().clone()")
    single(read("sandbox-server/src/linux/host_entry/receiver.rs"),
           ".retire_checkpoint_materials(context, config.root.clone(), permit)")


def check_rows(schema, held_sql):
    rows = []
    for reader, child, writer in itertools.product((False, True), repeat=3):
        with sqlite3.connect(":memory:") as connection:
            connection.execute("PRAGMA foreign_keys=ON")
            for statement in schema:
                connection.execute(statement)
            for name, phase in [("a", 2), ("b", 2), ("w", 0), ("unrelated", 2)]:
                connection.execute(
                    "INSERT INTO host_checkpoint_material VALUES (CAST(?1 AS BLOB),?1,x'01',zeroblob(32),1,zeroblob(8192),?2)",
                    (name, phase),
                )
            connection.execute("INSERT INTO host_checkpoint_material_reader VALUES (x'72','a',x'01',?)",
                               (int(not reader),))
            connection.execute("INSERT INTO host_checkpoint_material_reader VALUES (x'71','unrelated',x'01',0)")
            connection.execute("INSERT INTO host_checkpoint_material_parent VALUES ('b','a',0)")
            connection.execute("INSERT INTO host_checkpoint_material_retirement VALUES ('b',x'01',?)",
                               (int(not child),))
            if writer:
                connection.execute("INSERT INTO host_checkpoint_material_parent VALUES ('w','a',1)")
            [actual] = connection.execute(held_sql, ("a",)).fetchone()
            assert actual == (reader or child or writer), (reader, child, writer, actual)
            rows.append(dict(reader=reader, child=child, writer=writer, held=bool(actual)))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--source-only", action="store_true", help="check anchors without SQLite")
    args = parser.parse_args()
    source_hashes = {}

    def read(relative):
        raw = (args.root / relative).read_bytes()
        source_hashes[relative] = hashlib.sha256(raw).hexdigest()
        return raw.decode()

    schema, held = check_host(read)
    check_center(read)
    report = dict(source_sha256=source_hashes, held_sql=held)
    if not args.source_only:
        report.update(sqlite_version=sqlite3.sqlite_version, rows=check_rows(schema, held))
    print(json.dumps(report, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
