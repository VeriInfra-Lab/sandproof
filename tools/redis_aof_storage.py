"""The optional Redis persistence directory on the host root filesystem."""
import os
from pathlib import Path
import stat

FIELDS = {'root', 'device', 'inode', 'peak_bytes', 'inode_budget'}
U64_MAX = 2**64 - 1


def redis_aof(service):
    """Validate the immutable extension to one service_data row."""
    value = service['redis_aof']
    if (type(value) is not dict or set(value) != FIELDS
            or type(service.get('root')) is not str or Path(service['root']).name != 'redis'
            or type(service.get('owner_uid')) is not int or not 0 < service['owner_uid'] < 2**32
            or 'on_demand_capture' in service
            or type(value['root']) is not str or Path(value['root']).name != 'redis-aof'
            or not value['root'].startswith('/')
            or any(part in ('', '.', '..') for part in value['root'].split('/')[1:])
            or type(value['device']) is not int or not 0 < value['device'] <= U64_MAX
            or type(value['inode']) is not int or not 0 < value['inode'] <= U64_MAX
            or any(type(value[key]) is not int or not 0 < value[key] <= 2**63 - 1
                   for key in ('peak_bytes', 'inode_budget'))
            or 2 * value['inode_budget'] > 2**63 - 1):
        raise ValueError('invalid dedicated Redis AOF storage declaration')
    return value


def check_directory(service, primary_device, *, fresh=False):
    from tools.check_kvm_host import trusted_path
    from tools.single_host_storage import mount_info

    value = redis_aof(service)
    path = Path(value['root'])
    trusted_path(path.parent)
    fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if (path.resolve(strict=True) != path
                or (info.st_dev, info.st_ino) != (value['device'], value['inode'])
                or info.st_dev == primary_device or info.st_dev != os.stat('/').st_dev
                or info.st_uid != service['owner_uid'] or stat.S_IMODE(info.st_mode) != 0o700
                or mount_info(Path('/'))['fstype'] != 'ext4'):
            raise ValueError('dedicated Redis AOF directory identity or filesystem changed')
        if fresh:
            space = os.fstatvfs(fd)
            required = value['peak_bytes'] + value['inode_budget'] * space.f_frsize
            if (required > 2**63 - 1
                    or space.f_bavail * space.f_frsize < required
                    or space.f_favail < 2 * value['inode_budget']):
                raise ValueError('fresh Redis AOF directory or independent physical capacity unavailable')
        current = path.lstat()
        if (info.st_dev, info.st_ino) != (current.st_dev, current.st_ino):
            raise ValueError('dedicated Redis AOF directory replaced')
    finally:
        os.close(fd)


def retire_files(service, observed, evidence_root):
    """After original service exit, record the Redis AOF files before exact-inode removal."""
    import hashlib
    import re
    from tools.benchmark_ci import remove_private_tree
    from tools.system_acceptance import write_once

    value = redis_aof(service)
    path = Path(value['root'])
    owner = service['owner_uid']
    identity = [value['device'], value['inode']]
    check_directory(service, Path(service['root']).stat().st_dev)
    if (observed['identity'] != identity or observed['owner_uid'] != owner
            or observed['budget'] != dict(logical_file_bytes=value['peak_bytes'], entries=value['inode_budget'])):
        raise ValueError('final observation differs from original Redis AOF storage')
    # A completed shutdown leaves the Redis multipart manifest and segments.
    # Reject other contents before removing anything, including rewrite leftovers.
    directory = path/'appendonlydir'
    if {p.name for p in path.iterdir()} != {'appendonlydir'}:
        raise ValueError('unexpected files in the stopped Redis working directory')
    flags = os.O_NOFOLLOW | os.O_RDONLY | os.O_CLOEXEC
    fd = os.open(directory, flags | os.O_DIRECTORY)
    files = []
    try:
        meta = os.fstat(fd)
        if meta.st_dev != identity[0] or meta.st_uid != owner or meta.st_mode & 0o077:
            raise ValueError('stopped Redis AOF subdirectory identity changed')
        names = sorted(os.listdir(fd))
        if len(names) + 2 > value['inode_budget'] or 'appendonly.aof.manifest' not in names:
            raise ValueError('original bounded Redis AOF manifest required')
        total = 0
        for name in names:
            if not re.fullmatch(r'appendonly\.aof\.(manifest|[0-9]+\.(base\.(rdb|aof)|incr\.aof))', name):
                raise ValueError('unknown file in stopped Redis appendonlydir')
            opened = os.open(name, flags | os.O_NONBLOCK, dir_fd=fd)
            with os.fdopen(opened, 'rb') as source:
                before = os.fstat(source.fileno())
                total += before.st_size
                if (not stat.S_ISREG(before.st_mode) or before.st_dev != identity[0]
                        or before.st_uid != owner or before.st_mode & 0o077 or before.st_nlink != 1
                        or total > value['peak_bytes']):
                    raise ValueError('stopped Redis AOF file identity or budget changed')
                checksum = hashlib.file_digest(source, 'sha256').hexdigest()
                after = os.stat(name, dir_fd=fd, follow_symlinks=False)
                if (before.st_ino, before.st_dev, before.st_ctime_ns) != (after.st_ino, after.st_dev, after.st_ctime_ns):
                    raise ValueError('stopped Redis AOF file changed while hashing')
                files.append(dict(name=name, bytes=before.st_size, sha256=checksum))
        if (not any(item['name'].endswith('.incr.aof') for item in files)
                or total != observed['last_stable']['logical_file_bytes']
                or len(files) + 2 != observed['last_stable']['entries']):
            raise ValueError('stopped Redis AOF files differ from the final measured inventory')
    finally:
        os.close(fd)
    write_once(evidence_root/'redis-aof-files.json', dict(observation=observed, files=files))
    remove_private_tree(path, identity, owner_uid=owner)
    return dict(identity=identity, removed=True, files=len(files), logical_file_bytes=total)
