"""Fixed shared-filesystem growth bounds and operation-specific headroom.

The operator provisions one private coordination file for every managed pool on
this volume. The Rust host activates it only with all managed roots empty and
the byte growth envelope plus largest-operation headroom and 2x inode peak free. Other profiles, unmanaged writers, external collectors
and filesystem/jailer-specific overhead beyond the declared bound are explicit
availability premises. This is not a filesystem quota or a second controller.
"""
import fcntl
import json
import os
from pathlib import Path
import stat

from tools.redis_aof_storage import check_directory as check_redis_aof, redis_aof

MAXIMUM = 2**63 - 1
PROFILE_FIELDS = {"version", "coordination_file", "pools", "public_build", "host_template_caches", "service_data", "filesystem_overhead_bytes", "filesystem_overhead_inodes"}
POOL_FIELDS = {"role", "namespace", "database", "node_state_dir", "chroot_base", "rootfs_budget_bytes", "max_host_slots",
               "kernel_copy_bytes", "runtime_copy_bytes", "cleanup_reserve_bytes", "host_metadata_bytes", "host_metadata_inodes", "jail_inodes_per_slot"}
PUBLIC_FIELDS = {"workspace_owner_uid", "registry_owner_uid", "root", "registry_root", "workspace_bytes", "registry_bytes", "max_jobs", "max_templates", "inode_budget"}
CACHE_FIELDS = {"namespace", "root", "max_entries", "max_downloads", "max_entry_bytes", "artifact_bytes",
                "temporary_bytes", "metadata_bytes", "inode_budget"}
SERVICE_FIELDS = {'root','owner_uid','peak_bytes','inode_budget'}


def positive(value):
    if type(value) is not int or not 0 < value <= MAXIMUM:
        raise ValueError("explicit representable physical budget required")
    return value


def envelope(profile):
    parts, inodes = envelope_breakdown(profile)
    return sum(item["bytes"] for item in parts), inodes


def envelope_breakdown(profile):
    """Validate the original profile and explain every byte in its envelope."""
    if (type(profile) is not dict or set(profile) != PROFILE_FIELDS or type(profile["version"]) is not int or profile["version"] != 1
            or type(profile["pools"]) is not list or not 1 <= len(profile["pools"]) <= 2):
        raise ValueError("invalid fixed physical profile")
    parts = [{"kind": "filesystem_overhead", "bytes": positive(profile["filesystem_overhead_bytes"])}]
    inodes = 1
    roots, namespaces, roles = [profile["coordination_file"]], set(), []
    for pool in profile["pools"]:
        if type(pool) is not dict or set(pool) != POOL_FIELDS:
            raise ValueError("invalid physical pool")
        namespace = pool["namespace"]
        if (not isinstance(namespace, str) or len(namespace) != 16 or any(c not in "0123456789abcdef" for c in namespace)
                or namespace in namespaces):
            raise ValueError("physical pool namespace mismatch")
        namespaces.add(namespace)
        roles.append(pool["role"])
        for field in POOL_FIELDS - {"role", "namespace", "database", "node_state_dir", "chroot_base"}:
            positive(pool[field])
        if pool["jail_inodes_per_slot"] < 4 or pool["host_metadata_bytes"] > pool["cleanup_reserve_bytes"]:
            raise ValueError("physical pool metadata bound is insufficient")
        roots.extend(pool[field] for field in ("database", "node_state_dir", "chroot_base"))
        parts.extend((
            {"kind": "working_disks", "role": pool["role"], "bytes": pool["rootfs_budget_bytes"]},
            {"kind": "runtime_copies", "role": pool["role"],
             "bytes": pool["max_host_slots"] * (pool["kernel_copy_bytes"] + pool["runtime_copy_bytes"])},
            {"kind": "cleanup", "role": pool["role"], "bytes": pool["cleanup_reserve_bytes"]},
        ))
        inodes += pool["host_metadata_inodes"] + pool["max_host_slots"] * pool["jail_inodes_per_slot"] + 7
    public = profile["public_build"]
    if sorted(roles) != (["runtime"] if public is None else ["builder", "runtime"]):
        raise ValueError("unsupported physical pool roles")
    if public is not None:
        if type(public) is not dict or set(public) != PUBLIC_FIELDS:
            raise ValueError("invalid physical public build profile")
        if any(type(public[name]) is not int or not 0 <= public[name] <= 2**32-1
                for name in ('workspace_owner_uid','registry_owner_uid')):
            raise ValueError('explicit representable public build owner required')
        parts.extend((
            {"kind": "build_workspace", "bytes": positive(public["workspace_bytes"])},
            {"kind": "build_registry", "bytes": positive(public["registry_bytes"])},
        ))
        inodes += positive(public["inode_budget"])
        if public["inode_budget"] < 8 + 19 * positive(public["max_jobs"]) + 5 * positive(public["max_templates"]):
            raise ValueError("physical public inode provision is insufficient")
        roots.extend((public["root"], public["registry_root"]))
    caches = profile['host_template_caches']
    if type(caches) is not list or len(caches) > 2:
        raise ValueError('explicit finite physical host template caches required')
    cache_namespaces = set()
    for cache in caches:
        if type(cache) is not dict or set(cache) != CACHE_FIELDS:
            raise ValueError('invalid physical host template cache profile')
        namespace = cache['namespace']
        if not isinstance(namespace, str) or namespace not in namespaces or namespace in cache_namespaces:
            raise ValueError('physical cache must name one distinct original pool')
        cache_namespaces.add(namespace)
        for name in CACHE_FIELDS - {'root', 'namespace'}:
            positive(cache[name])
        if (cache['max_downloads'] > cache['max_entries']
                or cache['max_entry_bytes'] > cache['artifact_bytes']
                or cache['temporary_bytes'] < cache['max_downloads'] * cache['max_entry_bytes']
                or cache['metadata_bytes'] < 4096 + cache['max_entries'] * 2 * (64 * 1024 + 4096)
                or cache['inode_budget'] < 4 + 5 * cache['max_entries'] + 5 * cache['max_downloads']):
            raise ValueError('host template cache omits retained, unknown-download or metadata provision')
        # Ready and pending payloads share artifact_bytes. The temporary
        # sublimit above still bounds downloads, including interrupted ones.
        parts.extend(
            {"kind": "host_template_cache_" + field, "root": cache["root"], "bytes": cache[field + "_bytes"]}
            for field in ("artifact", "metadata")
        )
        inodes += cache['inode_budget']
        roots.append(cache['root'])
    services = profile['service_data']
    if type(services) is not list or len(services) > 8:
        raise ValueError('explicit finite physical service data required')
    separate_redis = False
    for service in services:
        if (type(service) is not dict or set(service) not in (SERVICE_FIELDS, SERVICE_FIELDS | {'on_demand_capture'},
                                                         SERVICE_FIELDS | {'redis_aof'})
                or type(service['owner_uid']) is not int or not 0 <= service['owner_uid'] <= 2**32-1):
            raise ValueError('invalid fixed physical service data owner or fields')
        if 'redis_aof' in service:
            if separate_redis:
                raise ValueError('at most one dedicated Redis AOF root required')
            roots.append(redis_aof(service)['root'])
            separate_redis = True
        size = positive(service['peak_bytes'])
        if 'on_demand_capture' in service:
            jail = Path(profile['pools'][0]['chroot_base'])
            if (service['on_demand_capture'] is not True or len(profile['pools']) != 1
                    or service['owner_uid'] != 0 or jail.name != 'v'
                    or service['root'] != str(jail.with_name('s'))):
                raise ValueError('on-demand capture requires the single runtime snapshot root')
        else:
            parts.append({"kind": "service_data", "root": service["root"], "bytes": size})
        inodes += positive(service['inode_budget'])
        roots.append(service['root'])
    paths = []
    for value in roots:
        if not isinstance(value, str) or not value.startswith("/") or "\0" in value or any(p in ("", ".", "..") for p in value.split("/")[1:]):
            raise ValueError("absolute canonical physical profile path required")
        path = Path(value)
        if path == Path("/") or any(path == other or path in other.parents or other in path.parents for other in paths):
            raise ValueError("physical allocation roots overlap")
        paths.append(path)
    peak = sum(item["bytes"] for item in parts)
    if peak + _new_work_headroom(profile) > MAXIMUM or 2 * positive(profile["filesystem_overhead_inodes"]) > MAXIMUM or profile["filesystem_overhead_inodes"] < inodes:
        raise ValueError("physical envelope overflow or insufficient inode provision")
    return parts, profile["filesystem_overhead_inodes"]


def _cleanup_headroom(profile):
    return profile['filesystem_overhead_bytes'] + sum(pool['cleanup_reserve_bytes'] for pool in profile['pools'])


def _new_work_headroom(profile):
    cleanup = _cleanup_headroom(profile)
    growth = [0]
    growth.extend(pool['rootfs_budget_bytes'] + pool['kernel_copy_bytes'] + pool['runtime_copy_bytes']
                  for pool in profile['pools'])
    growth.extend(cache['max_entry_bytes'] + cache['metadata_bytes'] for cache in profile['host_template_caches'])
    public = profile['public_build']
    if public is not None:
        growth.append(public['workspace_bytes'] + public['registry_bytes'])
    return cleanup + max(growth)


def publication_headroom(profile):
    """The existing public builder's immediate workspace/registry requirement."""
    envelope(profile)
    public = profile['public_build']
    if public is None:
        raise ValueError('public build physical provision required')
    return _cleanup_headroom(profile) + public['workspace_bytes'] + public['registry_bytes']


def activation_budget(profile):
    """The complete activation budget, before observing any filesystem."""
    parts, inodes = envelope_breakdown(profile)
    peak = sum(item["bytes"] for item in parts)
    headroom = _new_work_headroom(profile)
    return dict(parts=parts, peak_bytes=peak, headroom_bytes=headroom,
                required_bytes=peak + headroom, required_inodes=2 * inodes)


def activation_capacity(profile, filesystem):
    """Compare the activation budget with the actual available bytes and inodes."""
    budget = activation_budget(profile)
    for service in profile['service_data']:
        if 'redis_aof' in service:
            check_redis_aof(service, os.stat(filesystem).st_dev, fresh=True)
    free = os.statvfs(filesystem)
    available_bytes = free.f_bavail * free.f_frsize
    available_inodes = free.f_favail
    return dict(budget, available_bytes=available_bytes, available_inodes=available_inodes,
                missing_bytes=max(0, budget['required_bytes'] - available_bytes),
                missing_inodes=max(0, budget['required_inodes'] - available_inodes))


def validate_configuration(runtime, builder, build, *, file_size=None):
    """Cross-check both known configs; host additionally derives its exact metadata.

    Both pools require the same complete profile and explicit capacity.
    Missing configuration is rejection, never an optional successful mode.
    """
    def optional_object(pool, key):
        value = pool.get(key)
        if value is None:
            return {}
        if type(value) is not dict:
            raise ValueError("invalid optional physical configuration: " + key)
        return value
    profiles = [optional_object(pool, "bounded_host").get("physical_storage") for pool in (runtime, builder)]
    full = [optional_object(pool, "maintenance").get("capacity") for pool in (runtime, builder)]
    if (any(type(value) is not dict or not value for value in full) or profiles[0] is None
            or profiles[0] != profiles[1] or not build.get("bounded_builds")):
        raise ValueError("full physical capacity requires identical explicit profiles and bounded pools/builds")
    profile = profiles[0]
    journal = sum(positive(build["bounded_builds"][field]) for field in ("database_bytes", "wal_bytes", "recovery_reserve_bytes"))
    if build["limits"]["workspace_bytes"] < journal:
        raise ValueError("physical workspace must contain the complete public journal reserve")
    peak, inodes = envelope(profile)
    if len(profile["pools"]) != 2 or profile["public_build"] is None:
        raise ValueError("public builds require the fixed runtime/builder physical profile")
    size = file_size or (lambda path: Path(path).stat().st_size)
    for role, settings in (("runtime", runtime), ("builder", builder)):
        matches = [pool for pool in profile["pools"] if pool["namespace"] == settings["namespace"]]
        if len(matches) != 1:
            raise ValueError("physical profile does not name this pool")
        pool = matches[0]
        host = settings["bounded_host"]
        capacity = settings["maintenance"]["capacity"]
        if (pool["role"] != role
                or any(pool[field] != settings[field] for field in ("database", "node_state_dir", "chroot_base"))
                or pool["rootfs_budget_bytes"] != settings["max_disk_bytes_global"] - settings["cleanup_reserve_bytes"]
                or pool["cleanup_reserve_bytes"] != settings["cleanup_reserve_bytes"]
                or pool["max_host_slots"] != host["maintenance"]["max_host_slots"]
                or pool["host_metadata_bytes"] + capacity["max_online_storage_bytes"] > pool["cleanup_reserve_bytes"]):
            raise ValueError("physical profile differs from a configured pool budget")
        kernel = max([size(settings["kernel"])] + [item["kernel"]["size_bytes"] for item in settings["templates"]["templates"]])
        if role == 'runtime':
            kernel = max(kernel, build['registry']['max_artifact_bytes_per_tenant'])
        if pool["kernel_copy_bytes"] < kernel or pool["runtime_copy_bytes"] < size(settings["firecracker"]):
            raise ValueError("physical profile omits a kernel/runtime copy maximum")
    public, registry = profile["public_build"], build["registry"]
    # Registry artifact quota excludes the retained manifest and owner marker.
    registry_peak = registry["max_artifact_bytes_global"] + registry["max_templates_global"] * (64 * 1024 + 87)
    # Workspace: root + lease/DB/WAL/SHM, final (directory + nine files)
    # and preparing (directory + two marker names) per retained job. Candidate
    # staging: one directory + up to five files per job. Published registry:
    # registry/inbox/artifacts + directory/kernel/rootfs/manifest/owner per row.
    inode_minimum = 8 + 19 * build["limits"]["max_jobs"] + 5 * registry["max_templates_global"]
    if (public["root"] != build["root"] or public["registry_root"] != registry["root"]
            or public['workspace_owner_uid'] != os.geteuid()
            or public['registry_owner_uid'] != build['registry_owner_uid']
            or public["workspace_bytes"] != build["limits"]["workspace_bytes"]
            or public["max_jobs"] != build["limits"]["max_jobs"] or public["max_templates"] != registry["max_templates_global"]
            or public["registry_bytes"] < registry_peak or public["inode_budget"] < inode_minimum):
        raise ValueError("physical profile omits public workspace/registry envelope")
    return profile, peak, inodes


class PhysicalProfileLease:
    """Read-only admission lease; only the Rust host may activate fresh roots."""
    def __init__(self, profile):
        self.profile = profile
        self.peak, self.inodes = envelope(profile)
        path = Path(profile["coordination_file"])
        self.file = path.open("rb")
        try:
            fcntl.flock(self.file.fileno(), fcntl.LOCK_SH | fcntl.LOCK_NB)
            self.identity = (os.fstat(self.file.fileno()).st_dev, os.fstat(self.file.fileno()).st_ino)
            self.validate()
            # Complete bytes may follow an initializer's uncertain fsync.
            # Confirm their durability; Python never writes/repairs a prefix.
            os.fsync(self.file.fileno())
            parent = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            try:
                os.fsync(parent)
            finally:
                os.close(parent)
        except BaseException:
            self.file.close()
            raise

    def validate(self):
        path = Path(self.profile["coordination_file"])
        if path.resolve(strict=True) != path:
            raise ValueError("physical profile coordination path changed")
        meta, current = os.fstat(self.file.fileno()), path.lstat()
        if (not stat.S_ISREG(meta.st_mode) or stat.S_ISLNK(current.st_mode) or meta.st_nlink != 1
                or meta.st_uid != os.geteuid() or meta.st_mode & 0o077 or meta.st_size > 16 * 1024 * 1024
                or (current.st_dev, current.st_ino) != self.identity or (meta.st_dev, meta.st_ino) != self.identity):
            raise ValueError("physical profile coordination identity changed")
        self.file.seek(0)
        encoded = self.file.read(16 * 1024 * 1024 + 1)
        marker = json.loads(encoded)
        if marker != {"version": 1, "device": meta.st_dev, "inode": meta.st_ino, "profile": self.profile}:
            raise ValueError("physical profile is unactivated or changed")
        paths = [Path(pool["database"]).parent for pool in self.profile["pools"]]
        paths += [Path(pool[field]) for pool in self.profile["pools"] for field in ("node_state_dir", "chroot_base")]
        if self.profile["public_build"]:
            paths += [Path(self.profile["public_build"][field]) for field in ("root", "registry_root")]
        paths += [Path(cache['root']) for cache in self.profile['host_template_caches']]
        paths += [Path(service['root']) for service in self.profile['service_data']]
        for path in paths:
            metadata = path.lstat()
            public = self.profile['public_build']
            owner = os.geteuid()
            if public is not None:
                for field,owner_field in (('root','workspace_owner_uid'),('registry_root','registry_owner_uid')):
                    if path==Path(public[field]):
                        owner=public[owner_field]
            services = [service for service in self.profile['service_data'] if Path(service['root']) == path]
            if services:
                owner = services[0]['owner_uid']
                if 'redis_aof' in services[0]:
                    check_redis_aof(services[0], meta.st_dev)
            if (not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != owner or metadata.st_mode & 0o077
                    or metadata.st_dev != meta.st_dev or path.resolve(strict=True) != path):
                raise ValueError("physical profile paths must be private on the shared filesystem")
        # The host's cache owns its exclusive lifetime lock. This helper only
        # checks the provisioned original inode; it never takes a second cache
        # lock or creates/repairs a missing one behind the host's authority.
        for cache in self.profile['host_template_caches']:
            lock = Path(cache['root']) / '.cache.lock'
            metadata = lock.lstat()
            if (not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1
                    or metadata.st_uid != os.geteuid() or metadata.st_mode & 0o7777 != 0o600
                    or metadata.st_size != 0 or metadata.st_dev != meta.st_dev
                    or lock.resolve(strict=True) != lock):
                raise ValueError('physical cache lock must retain its exact private provision')
        space = os.statvfs(self.file.fileno())
        if self.inodes * space.f_frsize + len(encoded) > self.profile["filesystem_overhead_bytes"]:
            raise ValueError("physical overhead does not cover block rounding")

    def admit(self, free_bytes):
        self.validate()
        space = os.statvfs(self.file.fileno())
        return free_bytes >= publication_headroom(self.profile) and space.f_favail >= self.inodes

    def close(self):
        if not self.file.closed:
            fcntl.flock(self.file.fileno(), fcntl.LOCK_UN)
            self.file.close()
