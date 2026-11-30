"""Observe an exact empty whole-VM roster through the original protected listener."""

import json

from .checkpoint import SHA256, VERSION, _runtime
from .control import sync_directory

_FREEZE = "checkpoint_freeze_whole_vm_branches"
_OBSERVE = "checkpoint_observe_whole_vm_branches"
_INSTALL = {"checkpoint_restore_whole_vm_branches", "checkpoint_observe_restored_whole_vm_branches"}


class WholeVmGuest:
    def __init__(self, checkpoint, fanout):
        self.checkpoint = checkpoint
        self.owner = checkpoint.owner
        self.fanout = fanout
        self.path = self.owner.state / "whole-vm-freeze"

    def blocks_fanout(self):
        return self.path.exists()

    def import_materials(self, *args):
        if self.blocks_fanout():
            raise ValueError("workspace is held for a whole-VM freeze")
        return self.checkpoint.import_materials(*args)

    def export_materials(self, *args):
        if self.blocks_fanout():
            raise ValueError("workspace is held for a whole-VM freeze")
        return self.checkpoint.export_materials(*args)

    def dispatch(self, request):
        action = request.get("operation")
        if action in (_FREEZE, _OBSERVE):
            with self.owner.requests:
                return self._freeze(action, request)
        if action in _INSTALL:
            raise ValueError("whole-VM branch installation requires protected retained/discard effects")
        if self.blocks_fanout() and action not in {"checkpoint_probe", "checkpoint_bind_runtime",
                                                  "checkpoint_observe_runtime_binding"}:
            raise ValueError("workspace is held for a whole-VM freeze")
        return self.checkpoint.dispatch(request)

    def _empty(self):
        # Check both the original journal and the actual owned scope roots.
        for path in self.fanout.state.glob("*.json"):
            row = json.loads(path.read_bytes())
            if row.get("phase") not in {"released", "failed_clean"}:
                return False
        return not any(path for root in (self.fanout.backend.cgroups, self.fanout.backend.data)
                       for path in root.iterdir())

    def _freeze(self, action, request):
        if (self.owner.lock is None or request.keys() != {"operation", "version", "freeze"}
                or type(request["version"]) is not int or request["version"] != VERSION):
            raise ValueError("invalid whole-VM branch freeze request")
        freeze = request["freeze"]
        if (type(freeze) is not dict or freeze.keys() != {
                "source_runtime_id", "source_generation", "capture", "source_work_sha256",
                "full_work_sha256", "roster_sha256", "members"}
                or type(freeze["capture"]) is not dict or not freeze["capture"]
                or type(freeze["members"]) is not list
                or not all(type(freeze[key]) is str and SHA256.fullmatch(freeze[key])
                           for key in ("source_work_sha256", "full_work_sha256", "roster_sha256"))):
            raise ValueError("invalid whole-VM branch roster")
        self.owner._check_runtime(_runtime({"runtime_id": freeze["source_runtime_id"],
                                           "generation": freeze["source_generation"]}))
        if freeze["members"] or not self._empty():
            raise ValueError("live branch roster has no verified ingress freeze")
        if (self.checkpoint.has_pending_effects() or any(
                json.loads(path.read_bytes()).get("phase") != "discarded"
                for path in self.owner.state.glob("*.json"))):
            raise ValueError("workspace has pending capture or candidate work")
        if self.path.exists():
            if json.loads(self.path.read_bytes()) != freeze:
                raise ValueError("another whole-VM branch roster is already held")
            sync_directory(self.owner.state)
        elif action == _OBSERVE:
            raise ValueError("original whole-VM branch freeze is not recorded")
        else:
            self.owner._write(self.path, freeze)
        return {"version": VERSION, "status": "frozen", "freeze": freeze}
