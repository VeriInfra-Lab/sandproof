"""Private, bounded material volumes for the original host storage journal."""

from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import stat
import shutil
import subprocess
import tempfile
from threading import Lock

from .checkpoint import CaptureFailure
from .control import private_directory, sync_directory
from .linux import OVERLAY_PATH, WHOLE_ROOT_SCOPE, _decode

MAX_FILES = 32
MAX_HOST_PLAN_BYTES = 32_768
BLOCK = 256 * 1024


def _label(index):
    return "process" if index == 0 else f"layer-{index - 1:02d}"


def _record(index, length, digest):
    # Match HostCheckpointMaterialPlan.file serde, including the digest array.
    return {"name": _label(index), "kind": "process_image" if index == 0 else "file_layer",
            "bytes": length, "sha256": list(digest)}


def _digest_bytes(value):
    return (type(value) is list and len(value) == 32
            and all(type(byte) is int and 0 <= byte <= 255 for byte in value))


def _size(records, budget):
    if type(records) is not list or not 2 <= len(records) <= MAX_FILES:
        raise ValueError("material requires a process volume and ordered file layers")
    used = 0
    for index, row in enumerate(records):
        digest = row.get("sha256") if type(row) is dict else None
        if not _digest_bytes(digest):
            raise ValueError("invalid material digest")
        length = row.get("bytes")
        if (type(length) is not int or length <= 0
                or row != _record(index, length, digest) or length > budget - used):
            raise ValueError("material names, order or byte budget mismatch")
        used += length
    return used


def _open_regular(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    stream = os.fdopen(fd, "rb")
    if not stat.S_ISREG(os.fstat(fd).st_mode):
        stream.close()
        raise ValueError("material volume is not a regular file")
    return stream


def _hash_stream(source, length, output=None):
    digest = hashlib.sha256()
    remaining = length
    while remaining:
        block = source.read(min(remaining, BLOCK))
        if not block or len(block) > remaining:
            raise ValueError("material byte stream is truncated or oversized")
        if output is not None:
            output.write(block)
        digest.update(block)
        remaining -= len(block)
    if source.read(1):
        raise ValueError("material byte stream exceeds reservation")
    return digest.digest()


def _stat_stamp(info):
    return [
        info.st_dev,
        info.st_ino,
        info.st_size,
        info.st_mtime_ns,
        info.st_ctime_ns,
        stat.S_IMODE(info.st_mode),
    ]


def _verify_stamp(stream, row, stamp, *, message):
    info = os.fstat(stream.fileno())
    if (not stat.S_ISREG(info.st_mode)
            or info.st_uid != os.geteuid()
            or stat.S_IMODE(info.st_mode) != 0o400
            or info.st_size != row["bytes"]):
        raise ValueError(message)
    if stamp is not None:
        if _stat_stamp(info) != stamp:
            raise ValueError(message)
    else:
        if _hash_stream(stream, row["bytes"]) != bytes(row["sha256"]):
            raise ValueError(message)
        stream.seek(0)


@dataclass(frozen=True)
class Export:
    """Offer in line 3's ordinal order, with open files valid for this context."""

    capture: object
    files: list
    readers: tuple


@dataclass(frozen=True)
class Import:
    """Exact adopted material staged for the original private candidate."""

    prepare: object
    process: Path
    layers: tuple[Path, ...]
    sizes: tuple[int, ...]

    @property
    def volumes(self):
        return (self.process, *self.layers)


@dataclass(frozen=True)
class MountOccupancy:
    name: str
    bytes: int
    allocated_bytes: int
    backing_inode: int
    backing_device: int
    mount_id: int
    mount_device: str


@dataclass(frozen=True)
class MountedMaterial:
    imported: Import
    images: Path
    lowers: tuple[Path, ...]
    occupancy: tuple[MountOccupancy, ...]


def _same_json(a, b):
    return json.dumps(a, sort_keys=True) == json.dumps(b, sort_keys=True)


def _host_records(plan, host_manifest, original_operation, original_source):
    if (plan.kind != "prepare" or not isinstance(host_manifest, bytes)
            or not 0 < len(host_manifest) <= MAX_HOST_PLAN_BYTES
            or hashlib.sha256(host_manifest).hexdigest() != plan.material_sha256):
        raise ValueError("host adoption manifest differs from the prepare plan")
    data = _decode(host_manifest)
    if (type(data) is not dict or data.get("checkpoint") != plan.checkpoint_id
            or data.get("scope") != plan.scope or original_operation is None or original_source is None
            or not _same_json(data.get("operation"), original_operation)
            or not _same_json(data.get("source"), original_source)
            or data.get("physical_parents") != []):
        raise ValueError("host adoption operation, source, scope or dependencies mismatch")
    records = data.get("files")
    _size(records, plan.max_material_bytes)
    return records


def capture_failure_manifest(plan, raw, digest):
    from .checkpoint import SHA256, _generation, _public_id

    if (plan.kind != "capture" or type(raw) is not str or type(digest) is not str
            or not SHA256.fullmatch(digest)):
        raise ValueError("invalid failed capture manifest")
    encoded = raw.encode()
    if (not 0 < len(encoded) <= MAX_HOST_PLAN_BYTES
            or hashlib.sha256(encoded).hexdigest() != digest):
        raise ValueError("failed capture manifest digest mismatch")
    manifest = _decode(encoded)
    fields = {"operation", "accepted_request", "checkpoint", "source", "template_revision",
              "template", "scope", "tool", "logical_parent", "physical_parents", "files"}
    if plan.scope == WHOLE_ROOT_SCOPE:
        fields.add("whole_root_material")
    if type(manifest) is not dict or manifest.keys() != fields:
        raise ValueError("invalid complete host capture manifest")
    if plan.scope == WHOLE_ROOT_SCOPE:
        material = manifest["whole_root_material"]
        if (type(material) is not dict
                or material.keys() != {"template", "base", "tool", "writer_runtime", "mount_rules", "capture_policy"}
                or not all(_digest_bytes(value) and any(value) for value in material.values())
                or not _same_json(material["template"], manifest["template"])
                or not _same_json(material["tool"], manifest["tool"])
                or type(manifest["files"]) is not list or len(manifest["files"]) != 2):
            raise ValueError("invalid captured whole-root material version")
    try:
        operation = manifest["operation"]
        if type(operation) is not dict or operation.keys() != {"deployment", "owner", "window", "sequence"}:
            raise ValueError("invalid original Save operation")
        for key in ("deployment", "owner"):
            _public_id(operation[key])
        for key in ("window", "sequence"):
            _generation(operation[key])
        # The public Save allocator derives its private writer/checkpoint
        # identity from this exact owner, window and request sequence.
        checkpoint = f"cp-{operation['owner']}-{operation['window']:016x}-{operation['sequence']:016x}"
        if plan.operation_id != checkpoint or plan.checkpoint_id != checkpoint:
            raise ValueError("failed manifest belongs to another accepted Save")
        accepted = manifest["accepted_request"]
        if (type(accepted) is not list or not accepted
                or any(type(byte) is not int or not 0 <= byte <= 255 for byte in accepted)):
            raise ValueError("invalid original accepted request bytes")
        intent = _decode(bytes(accepted))
        wire = intent["request"]
        action = wire["action"]
        execution = action["expected"]["execution"]
        target = plan.target
        public_target, stored_target = (
            ({"kind": "original", "session": target.session_id}, {"kind": "root"})
            if target.kind == "session" else
            ({"kind": "branch", "branch": target.target_id},
             {"kind": "branch", "sandbox": target.target_id})
        )
        expected_source = {"node": intent["node"], "session": target.session_id, "target": stored_target,
                           "incarnation": _generation(execution["incarnation"]), "generation": target.generation,
                           "capture": operation["sequence"], "writer": plan.operation_id}
        if (not _same_json(manifest["source"], expected_source)
                or not _same_json(intent["operation"], operation)
                or intent["node"]["deployment_id"] != operation["deployment"]
                or not _same_json({"window": wire["window"], "sequence": wire["sequence"]},
                                  {key: operation[key] for key in ("window", "sequence")})
                or type(wire["protocol_version"]) is not int or wire["protocol_version"] != 1
                or action["kind"] != "checkpoint" or execution["target"] != public_target
                or execution["session"] != target.session_id
                or _generation(execution["generation"]) != target.generation
                or manifest["checkpoint"] != plan.checkpoint_id or intent["checkpoint"] != plan.checkpoint_id
                or manifest["scope"] != plan.scope or intent["scope"] != plan.scope
                or manifest["template_revision"] != intent["template_revision"]
                or _generation(intent["storage_bytes"]) != plan.max_material_bytes
                or manifest["physical_parents"] != [] or intent.get("physical_parents", []) != []
                or manifest["logical_parent"] is not None):
            raise ValueError("failed manifest differs from the original Save")
    except (IndexError, KeyError, TypeError) as error:
        raise ValueError("incomplete failed Save identity") from error
    _size(manifest["files"], plan.max_material_bytes)
    return operation, manifest["files"]


def write_ext4_volume(root, output, length):
    """Produce a private whole ext4 volume, preserving filesystem metadata."""
    if not root.is_dir() or root.is_symlink() or type(length) is not int or length < 1024**2 or length % 4096:
        raise ValueError("invalid material root or volume reservation")
    with output.open("xb") as stream:
        stream.truncate(length)
    try:
        subprocess.run(
            ["/usr/sbin/mke2fs", "-q", "-F", "-t", "ext4", "-b", "4096",
             "-E", "nodiscard,lazy_itable_init=0,lazy_journal_init=0", "-d", str(root), str(output)],
            check=True, timeout=120, stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            env={"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C"},
        )
    except subprocess.SubprocessError as error:
        raise OSError("checkpoint volume could not be sealed") from error


class CheckpointMaterials:
    """Owner-only stores. Paths are chosen by the adapter, never by the wire."""

    def __init__(self, root, *, max_bytes, volume_sizes, encode=write_ext4_volume,
                 runtime_reserve_bytes=0):
        self.root = Path(root)
        private_directory(self.root)
        if type(max_bytes) is not int or not 0 < max_bytes < 1 << 63:
            raise ValueError("invalid protected material capacity")
        if type(runtime_reserve_bytes) is not int or not 0 <= runtime_reserve_bytes <= max_bytes:
            raise ValueError("invalid protected runtime reserve")
        self.max_bytes = max_bytes
        self.runtime_reserve_bytes = runtime_reserve_bytes
        self.volume_sizes = volume_sizes
        self.encode = encode
        self.lock = Lock()
        self._pending_bytes = 0
        self._staging_ops = set()
        self._active_cas = {}
        self._cas_locks = {}

    @staticmethod
    def _cas_key(plan):
        return hashlib.sha256(f"{plan.checkpoint_id}\0{plan.material_sha256}".encode()).hexdigest()

    def _cas_lock(self, cas_key):
        with self.lock:
            return self._cas_locks.setdefault(cas_key, Lock())

    def _enter_cas(self, cas_key):
        with self.lock:
            self._active_cas[cas_key] = self._active_cas.get(cas_key, 0) + 1

    def _exit_cas(self, cas_key):
        with self.lock:
            remaining = self._active_cas.get(cas_key, 0) - 1
            if remaining <= 0:
                self._active_cas.pop(cas_key, None)
            else:
                self._active_cas[cas_key] = remaining

    def _consumed_bytes_locked(self):
        seen_inodes = set()
        consumed = self._pending_bytes
        for entry in self.root.iterdir():
            if not entry.is_dir() or entry.is_symlink():
                continue
            if entry.name == ".shared":
                for cas_entry in entry.iterdir():
                    if cas_entry.is_dir() and not cas_entry.is_symlink() and not cas_entry.name.startswith(".stage-cas-"):
                        for item in cas_entry.glob("*.ext4"):
                            info = item.stat(follow_symlinks=False)
                            key = (info.st_dev, info.st_ino)
                            if key not in seen_inodes:
                                seen_inodes.add(key)
                                consumed += info.st_size
            elif not entry.name.startswith(".stage-"):
                for item in entry.glob("*.ext4"):
                    info = item.stat(follow_symlinks=False)
                    key = (info.st_dev, info.st_ino)
                    if key not in seen_inodes:
                        seen_inodes.add(key)
                        consumed += info.st_size
        return consumed

    def _check_budget(self, plan, lengths, *, disk_needed=None):
        budget = min(plan.max_material_bytes, self.max_bytes)
        consumed = self._consumed_bytes_locked()
        total = 0
        if not 2 <= len(lengths) <= MAX_FILES:
            raise ValueError("invalid material volume count")
        for size in lengths:
            if type(size) is not int or not 0 < size <= budget - total:
                raise ValueError("material volume exceeds reserved budget")
            total += size
        needed = total if disk_needed is None else disk_needed
        if needed > self.max_bytes - consumed:
            raise ValueError("material staging capacity unavailable")
        if self.runtime_reserve_bytes and needed > 0:
            usage = os.statvfs(self.root)
            if usage.f_bavail * usage.f_frsize < needed + self.runtime_reserve_bytes:
                raise ValueError("material staging would consume the protected runtime reserve")
        return needed

    def require_capacity(self, plan, roots):
        with self.lock:
            self._check_budget(plan, tuple(self.volume_sizes(plan, roots)))

    @contextmanager
    def _stage(self, plan, lengths, *, disk_needed=None):
        with self.lock:
            reserved = self._check_budget(plan, lengths, disk_needed=disk_needed)
            destination = self.root / plan.operation_id
            if destination.exists() or destination.is_symlink() or plan.operation_id in self._staging_ops:
                raise ValueError("material operation already has a volume set")
            self._staging_ops.add(plan.operation_id)
            self._pending_bytes += reserved
        released = False
        try:
            with tempfile.TemporaryDirectory(prefix=".stage-", dir=self.root) as directory:
                stage = Path(directory)
                yield stage
                with self.lock:
                    if destination.exists() or destination.is_symlink():
                        raise ValueError("material operation already has a volume set")
                    sync_directory(stage)
                    stage.rename(destination)
                    sync_directory(self.root)
                    self._pending_bytes -= reserved
                    self._staging_ops.discard(plan.operation_id)
                    released = True
        finally:
            if not released:
                with self.lock:
                    self._pending_bytes -= reserved
                    self._staging_ops.discard(plan.operation_id)

    @staticmethod
    def _seal(stage, plan, records, *, stamps=None, cas_key=None):
        payload = {"plan": plan.wire(), "files": records}
        if stamps is not None:
            payload["stamps"] = stamps
        if cas_key is not None:
            payload["cas_key"] = cas_key
        with (stage / "manifest.json").open("x", encoding="utf-8") as stream:
            json.dump(payload, stream, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())

    @staticmethod
    def _seal_cas(cas_stage, plan, records, stamps):
        payload = {
            "checkpoint_id": plan.checkpoint_id,
            "material_sha256": plan.material_sha256,
            "files": records,
            "stamps": stamps,
        }
        with (cas_stage / "manifest.json").open("x", encoding="utf-8") as stream:
            json.dump(payload, stream, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())

    @staticmethod
    def _valid_stamps(stamps, count):
        return (type(stamps) is list and len(stamps) == count
                and all(type(row) is list and len(row) == 6
                        and all(type(item) is int for item in row) for row in stamps))

    def _load_manifest(self, plan):
        slot = self.root / plan.operation_id
        with _open_regular(slot / "manifest.json") as stream:
            raw = stream.read(MAX_HOST_PLAN_BYTES + 1)
        if len(raw) > MAX_HOST_PLAN_BYTES:
            raise ValueError("staged manifest exceeds bound")
        record = _decode(raw)
        if record["plan"] != plan.wire():
            raise ValueError("staged material belongs to a different plan")
        records = record["files"]
        _size(records, min(plan.max_material_bytes, self.max_bytes))
        stamps = record.get("stamps")
        if stamps is not None and not self._valid_stamps(stamps, len(records)):
            raise ValueError("invalid material stamps")
        cas_key = record.get("cas_key")
        if cas_key is not None and (
            type(cas_key) is not str or len(cas_key) != 64
            or not all(ch in "0123456789abcdef" for ch in cas_key)
        ):
            raise ValueError("invalid content-addressed material reference")
        return slot, records, stamps, cas_key

    def _load(self, plan):
        slot, records, _, _ = self._load_manifest(plan)
        return slot, records

    def _load_cas(self, cas_slot, plan, expected_records=None):
        with _open_regular(cas_slot / "manifest.json") as stream:
            raw = stream.read(MAX_HOST_PLAN_BYTES + 1)
        if len(raw) > MAX_HOST_PLAN_BYTES:
            raise ValueError("content-addressed manifest exceeds bound")
        record = _decode(raw)
        if (type(record) is not dict
                or record.get("checkpoint_id") != plan.checkpoint_id
                or record.get("material_sha256") != plan.material_sha256):
            raise ValueError("content-addressed material belongs to another checkpoint")
        records = record.get("files")
        _size(records, min(plan.max_material_bytes, self.max_bytes))
        if expected_records is not None and records != expected_records:
            raise ValueError("content-addressed material manifest differs from adoption")
        stamps = record.get("stamps")
        if not self._valid_stamps(stamps, len(records)):
            raise ValueError("content-addressed material lacks valid stamps")
        return records, stamps

    def _volume_dir(self, slot, cas_key):
        if cas_key is None:
            return slot
        return self.root / ".shared" / cas_key

    def capture(self, plan, roots):
        if plan.kind != "capture":
            raise ValueError("export requires the original capture")
        if (self.root / plan.operation_id).exists():
            return self._load(plan)[1]
        lengths = tuple(self.volume_sizes(plan, roots))
        if len(lengths) != len(roots):
            raise ValueError("material root and volume count mismatch")
        records = []
        stamps = []
        with self._stage(plan, lengths) as stage:
            for index, (root, length) in enumerate(zip(roots, lengths, strict=True)):
                volume = stage / (_label(index) + ".ext4")
                try:
                    self.encode(root, volume, length)
                except OSError as error:
                    if index == 0 and isinstance(error.__cause__, subprocess.SubprocessError):
                        raise CaptureFailure("seal-process-material", error, tool="process-mke2fs") from error
                    raise
                try:
                    with _open_regular(volume) as stream:
                        os.fchmod(stream.fileno(), 0o400)
                        digest = _hash_stream(stream, length)
                        os.fsync(stream.fileno())
                        stamps.append(_stat_stamp(os.fstat(stream.fileno())))
                except OSError as error:
                    phase = "sync-process-material" if index == 0 else "sync-root-material"
                    raise CaptureFailure(phase, error) from error
                records.append(_record(index, length, digest))
            self._seal(stage, plan, records, stamps=stamps)
        return records

    @contextmanager
    def export(self, plan, ordinal=None):
        if plan.kind != "capture":
            raise ValueError("export requires the original capture")
        slot, records, stamps, _ = self._load_manifest(plan)
        if ordinal is not None and (type(ordinal) is not int or not 0 <= ordinal < len(records)):
            raise ValueError("invalid material ordinal")
        with ExitStack() as stack:
            if ordinal is not None:
                row = records[ordinal]
                reader = stack.enter_context(_open_regular(slot / (row["name"] + ".ext4")))
                _verify_stamp(reader, row, None if stamps is None else stamps[ordinal],
                              message="sealed capture bytes changed")
                readers = tuple(reader if index == ordinal else None for index in range(len(records)))
            else:
                readers = tuple(stack.enter_context(_open_regular(slot / (row["name"] + ".ext4")))
                                for row in records)
                for index, (reader, row) in enumerate(zip(readers, records, strict=True)):
                    _verify_stamp(reader, row, None if stamps is None else stamps[index],
                                  message="sealed capture bytes changed")
            yield Export(plan, records, readers)

    def has_verified_cas(self, plan):
        if plan.kind != "prepare":
            return False
        cas_slot = self.root / ".shared" / self._cas_key(plan)
        if not cas_slot.is_dir():
            return False
        try:
            records, stamps = self._load_cas(cas_slot, plan)
            self._verify_volumes(cas_slot, records, stamps)
            return True
        except (OSError, ValueError):
            return False

    def import_adopted(self, plan, host_manifest, original_operation, original_source, readers):
        records = _host_records(plan, host_manifest, original_operation, original_source)
        if len(readers) != len(records):
            raise ValueError("import stream count differs from manifest")
        if (self.root / plan.operation_id).exists():
            slot, saved, stamps, cas_key = self._load_manifest(plan)
            if saved != records:
                raise ValueError("original material manifest changed")
            if cas_key is not None:
                cas_slot = self.root / ".shared" / cas_key
                cas_records, cas_stamps = self._load_cas(cas_slot, plan, saved)
                self._verify_volumes(cas_slot, cas_records, cas_stamps)
            else:
                self._verify_volumes(slot, saved, stamps)
            return
        cas_key = self._cas_key(plan)
        with self._cas_lock(cas_key):
            self._enter_cas(cas_key)
            try:
                if (self.root / plan.operation_id).exists():
                    slot, saved, stamps, existing_cas = self._load_manifest(plan)
                    if saved != records:
                        raise ValueError("original material manifest changed")
                    volume_dir = self._volume_dir(slot, existing_cas)
                    self._verify_volumes(volume_dir, saved, stamps)
                    return
                cas_dir = self.root / ".shared"
                cas_slot = cas_dir / cas_key
                if cas_slot.exists():
                    cas_records, cas_stamps = self._load_cas(cas_slot, plan, records)
                    self._verify_volumes(cas_slot, cas_records, cas_stamps)
                    with self._stage(plan, [row["bytes"] for row in records], disk_needed=0) as stage:
                        self._seal(stage, plan, records, stamps=cas_stamps, cas_key=cas_key)
                    return
                lengths = [row["bytes"] for row in records]
                with self._stage(plan, lengths) as stage:
                    private_directory(cas_dir)
                    with tempfile.TemporaryDirectory(prefix=".stage-cas-", dir=cas_dir) as cas_tmp:
                        cas_stage = Path(cas_tmp)
                        stamps = []
                        for reader, row in zip(readers, records, strict=True):
                            with (cas_stage / (row["name"] + ".ext4")).open("xb") as output:
                                if _hash_stream(reader, row["bytes"], output) != bytes(row["sha256"]):
                                    raise ValueError("imported material digest differs from adoption")
                                output.flush()
                                os.fchmod(output.fileno(), 0o400)
                                os.fsync(output.fileno())
                                stamps.append(_stat_stamp(os.fstat(output.fileno())))
                        self._seal_cas(cas_stage, plan, records, stamps)
                        sync_directory(cas_stage)
                        self._seal(stage, plan, records, stamps=stamps, cas_key=cas_key)
                        with self.lock:
                            if cas_slot.exists():
                                raise ValueError("content-addressed material slot already exists")
                            cas_stage.rename(cas_slot)
                            sync_directory(cas_dir)
            finally:
                self._exit_cas(cas_key)

    @staticmethod
    def _verify_volumes(slot, records, stamps=None):
        volumes = tuple(slot / (row["name"] + ".ext4") for row in records)
        for index, (volume, row) in enumerate(zip(volumes, records, strict=True)):
            with _open_regular(volume) as stream:
                _verify_stamp(stream, row, None if stamps is None else stamps[index],
                              message="staged import volume changed")
        return volumes

    def imported(self, plan, *, verify=True):
        if plan.kind != "prepare":
            raise ValueError("material import requires the original prepare")
        slot, records, stamps, cas_key = self._load_manifest(plan)
        volume_dir = self._volume_dir(slot, cas_key)
        if verify:
            if cas_key is not None:
                cas_records, cas_stamps = self._load_cas(volume_dir, plan, records)
                volumes = self._verify_volumes(volume_dir, cas_records, cas_stamps)
            else:
                volumes = self._verify_volumes(volume_dir, records, stamps)
        else:
            volumes = tuple(volume_dir / (row["name"] + ".ext4") for row in records)
        process, *layers = volumes
        return Import(plan, process, tuple(layers), tuple(row["bytes"] for row in records))

    def retire_import(self, plan):
        if plan.kind != "prepare":
            raise ValueError("only a private candidate's import can be retired here")
        self._retire(plan)

    def import_absent(self, plan):
        if plan.kind != "prepare":
            raise ValueError("only a private candidate import can be checked")
        return all(not (self.root / name).exists() and not (self.root / name).is_symlink()
                   for name in (plan.operation_id, ".retire-" + plan.operation_id))

    def retire_capture(self, plan):
        if plan.kind != "capture":
            raise ValueError("only an adopted capture can be retired here")
        self._retire(plan)

    def _gc_unreferenced_cas_locked(self):
        cas_dir = self.root / ".shared"
        if not cas_dir.is_dir():
            return
        referenced = set(self._active_cas.keys())
        for entry in self.root.iterdir():
            if entry.name.startswith(".") or not entry.is_dir() or entry.is_symlink():
                continue
            manifest = entry / "manifest.json"
            if not manifest.is_file():
                continue
            try:
                with _open_regular(manifest) as stream:
                    raw = stream.read(MAX_HOST_PLAN_BYTES + 1)
                if len(raw) <= MAX_HOST_PLAN_BYTES:
                    cas_key = _decode(raw).get("cas_key")
                    if type(cas_key) is str:
                        referenced.add(cas_key)
            except (OSError, ValueError):
                pass
        for cas_entry in list(cas_dir.iterdir()):
            if cas_entry.name.startswith(".retire-cas-"):
                shutil.rmtree(cas_entry)
                sync_directory(cas_dir)
                continue
            if cas_entry.name.startswith(".stage-cas-") or not cas_entry.is_dir() or cas_entry.is_symlink():
                continue
            if cas_entry.name not in referenced:
                retiring = cas_dir / (".retire-cas-" + cas_entry.name)
                cas_entry.rename(retiring)
                sync_directory(cas_dir)
                shutil.rmtree(retiring)
                sync_directory(cas_dir)
        if not any(cas_dir.iterdir()):
            cas_dir.rmdir()
            sync_directory(self.root)

    def _retire(self, plan):
        with self.lock:
            slot = self.root / plan.operation_id
            if slot.exists():
                self._load_manifest(plan)
                slot.rename(self.root / (".retire-" + plan.operation_id))
                sync_directory(self.root)
            retiring = self.root / (".retire-" + plan.operation_id)
            if retiring.exists():
                shutil.rmtree(retiring)
                sync_directory(self.root)
            self._gc_unreferenced_cas_locked()


def _mount_occupancy(root, volume, expected_bytes, mountinfo, devices):
    rows = [row.split(" - ", 1) for row in mountinfo.splitlines()
            if row.split(" ", 5)[4:5] == [str(root)]]
    if len(rows) != 1:
        raise OSError("checkpoint material does not have exactly one visible mount")
    before, after = (part.split() for part in rows[0])
    mount_id, _, device, fs_root, _, flags, *_ = before
    fs_kind, _, super_flags = after
    if (fs_kind != "ext4" or fs_root != "/"
            or not {"ro", "nodev", "nosuid", "noexec"} <= set(flags.split(","))
            or "ro" not in super_flags.split(",")):
        raise OSError("checkpoint material mount is not the protected read-only ext4 root")
    with _open_regular(volume) as stream:
        backing = os.fstat(stream.fileno())
        mapped = (devices / device / "loop/backing_file").read_text().rstrip("\n")
        mounted = root.stat()
        if (mapped != str(volume) or expected_bytes != backing.st_size
                or f"{os.major(mounted.st_dev)}:{os.minor(mounted.st_dev)}" != device
                or not os.path.samestat(backing, volume.stat(follow_symlinks=False))):
            raise OSError("checkpoint material backing or mount device changed")
    return MountOccupancy(root.name, backing.st_size, backing.st_blocks * 512,
                          backing.st_ino, backing.st_dev, int(mount_id), device)


class MaterialMounts:
    """Mount verified ext4 volumes read-only in a protected guest mount namespace."""

    def __init__(self, directory):
        self.directory = Path(directory)
        private_directory(self.directory)
        if (self.directory.resolve(strict=True) != self.directory
                or not OVERLAY_PATH.fullmatch(str(self.directory))):
            raise ValueError("material mount directory must be canonical")

    @staticmethod
    def _run(argv):
        try:
            subprocess.run(argv, check=True, timeout=15, stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           env={"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C"})
        except subprocess.SubprocessError as error:
            raise OSError("checkpoint material mount status is inconclusive") from error

    def mount(self, plan, imported):
        if plan != imported.prepare:
            raise ValueError("verified bytes bind another candidate")
        slot = self.directory / plan.operation_id
        slot.mkdir(mode=0o700)
        roots = []
        for index, volume in enumerate(imported.volumes):
            root = slot / _label(index)
            root.mkdir(mode=0o700)
            self._run(["/usr/bin/mount", "-t", "ext4", "-o", "loop,ro,noload,nodev,nosuid,noexec",
                       str(volume), str(root)])
            roots.append(root)
        images, *layers = roots
        return MountedMaterial(imported, images, tuple(layers), self.occupancy(imported))

    def occupancy(self, imported):
        slot = self.directory / imported.prepare.operation_id
        with Path("/proc/self/mountinfo").open() as info:
            mountinfo = info.read(1024 * 1024 + 1)
        if len(mountinfo) > 1024 * 1024:
            raise OSError("checkpoint mount table exceeds bound")
        return tuple(
            _mount_occupancy(slot / _label(index), volume, length, mountinfo, Path("/sys/dev/block"))
            for index, (volume, length) in enumerate(zip(imported.volumes, imported.sizes, strict=True))
        )

    def absent(self, plan):
        slot = self.directory / plan.operation_id
        return not slot.exists() and not slot.is_symlink()

    def retire(self, plan):
        slot = self.directory / plan.operation_id
        if slot.exists():
            for mount in sorted(slot.iterdir(), reverse=True):
                if mount.is_mount():
                    self._run(["/usr/bin/umount", str(mount)])
                mount.rmdir()
            slot.rmdir()
        return not slot.exists()
