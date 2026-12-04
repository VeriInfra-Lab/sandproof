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

    def _check_budget(self, plan, lengths):
        budget = min(plan.max_material_bytes, self.max_bytes)
        consumed = sum(item.stat().st_size for row in self.root.iterdir()
                       for item in row.glob("*.ext4"))
        needed = 0
        if not 2 <= len(lengths) <= MAX_FILES:
            raise ValueError("invalid material volume count")
        for size in lengths:
            if type(size) is not int or not 0 < size <= budget - needed:
                raise ValueError("material volume exceeds reserved budget")
            needed += size
        if needed > self.max_bytes - consumed:
            raise ValueError("material staging capacity unavailable")
        if self.runtime_reserve_bytes:
            usage = os.statvfs(self.root)
            if usage.f_bavail * usage.f_frsize < needed + self.runtime_reserve_bytes:
                raise ValueError("material staging would consume the protected runtime reserve")

    def require_capacity(self, plan, roots):
        with self.lock:
            self._check_budget(plan, tuple(self.volume_sizes(plan, roots)))

    @contextmanager
    def _stage(self, plan, lengths):
        with self.lock:
            self._check_budget(plan, lengths)
            destination = self.root / plan.operation_id
            if destination.exists() or destination.is_symlink():
                raise ValueError("material operation already has a volume set")
            with tempfile.TemporaryDirectory(prefix=".stage-", dir=self.root) as directory:
                stage = Path(directory)
                yield stage
                sync_directory(stage)
                stage.rename(destination)
                sync_directory(self.root)

    @staticmethod
    def _seal(stage, plan, records):
        with (stage / "manifest.json").open("x", encoding="utf-8") as stream:
            json.dump({"plan": plan.wire(), "files": records}, stream, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())

    def _load(self, plan):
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
        return slot, records

    def capture(self, plan, roots):
        if plan.kind != "capture":
            raise ValueError("export requires the original capture")
        if (self.root / plan.operation_id).exists():
            return self._load(plan)[1]
        lengths = tuple(self.volume_sizes(plan, roots))
        if len(lengths) != len(roots):
            raise ValueError("material root and volume count mismatch")
        records = []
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
                except OSError as error:
                    phase = "sync-process-material" if index == 0 else "sync-root-material"
                    raise CaptureFailure(phase, error) from error
                records.append(_record(index, length, digest))
            self._seal(stage, plan, records)
        return records

    @contextmanager
    def export(self, plan):
        if plan.kind != "capture":
            raise ValueError("export requires the original capture")
        slot, records = self._load(plan)
        with ExitStack() as stack:
            readers = tuple(stack.enter_context(_open_regular(slot / (row["name"] + ".ext4")))
                            for row in records)
            for reader, row in zip(readers, records, strict=True):
                if _hash_stream(reader, row["bytes"]) != bytes(row["sha256"]):
                    raise ValueError("sealed capture bytes changed")
                reader.seek(0)
            yield Export(plan, records, readers)

    def import_adopted(self, plan, host_manifest, original_operation, original_source, readers):
        records = _host_records(plan, host_manifest, original_operation, original_source)
        if len(readers) != len(records):
            raise ValueError("import stream count differs from manifest")
        if (self.root / plan.operation_id).exists():
            slot, saved = self._load(plan)
            if saved != records:
                raise ValueError("original material manifest changed")
            self._verify_volumes(slot, saved)
            return
        with self._stage(plan, [row["bytes"] for row in records]) as stage:
            for reader, row in zip(readers, records, strict=True):
                with (stage / (row["name"] + ".ext4")).open("xb") as output:
                    if _hash_stream(reader, row["bytes"], output) != bytes(row["sha256"]):
                        raise ValueError("imported material digest differs from adoption")
                    output.flush()
                    os.fchmod(output.fileno(), 0o400)
                    os.fsync(output.fileno())
            self._seal(stage, plan, records)

    @staticmethod
    def _verify_volumes(slot, records):
        volumes = tuple(slot / (row["name"] + ".ext4") for row in records)
        for volume, row in zip(volumes, records, strict=True):
            with _open_regular(volume) as stream:
                if _hash_stream(stream, row["bytes"]) != bytes(row["sha256"]):
                    raise ValueError("staged import volume changed")
        return volumes

    def imported(self, plan, *, verify=True):
        if plan.kind != "prepare":
            raise ValueError("material import requires the original prepare")
        slot, records = self._load(plan)
        if verify:
            volumes = self._verify_volumes(slot, records)
        else:
            # The sealed manifest supplies object identities for mount
            # observation only. Candidate preparation always rehashes bytes.
            volumes = tuple(slot / (row["name"] + ".ext4") for row in records)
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

    def _retire(self, plan):
        with self.lock:
            slot = self.root / plan.operation_id
            if slot.exists():
                self._load(plan)
                slot.rename(self.root / (".retire-" + plan.operation_id))
                sync_directory(self.root)
            retiring = self.root / (".retire-" + plan.operation_id)
            if retiring.exists():
                shutil.rmtree(retiring)
                sync_directory(self.root)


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
