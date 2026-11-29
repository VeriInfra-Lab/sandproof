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


AOF_NAMES = r'appendonly\.aof\.(manifest|[0-9]+\.(base\.(rdb|aof)|incr\.aof))'


def stopped_files(path, owner, value):
    import hashlib
    import re

    # The only permitted directory may already be removed during replay.
    children = [p.name for p in path.iterdir()]
    if not children:
        return None, []
    if children != ['appendonlydir']:
        raise ValueError('unexpected files in the stopped Redis working directory')
    flags = os.O_NOFOLLOW | os.O_RDONLY | os.O_CLOEXEC
    fd = os.open(path/'appendonlydir', flags | os.O_DIRECTORY)
    files = []
    try:
        meta = os.fstat(fd)
        if meta.st_dev != value['device'] or meta.st_uid != owner or meta.st_mode & 0o077:
            raise ValueError('stopped Redis AOF subdirectory identity changed')
        names = sorted(os.listdir(fd))
        if len(names) + 2 > value['inode_budget']:
            raise ValueError('stopped Redis AOF entry count exceeds the original budget')
        total = 0
        for name in names:
            if not re.fullmatch(AOF_NAMES, name):
                raise ValueError('unknown file in stopped Redis appendonlydir')
            opened = os.open(name, flags | os.O_NONBLOCK, dir_fd=fd)
            with os.fdopen(opened, 'rb') as source:
                before = os.fstat(source.fileno())
                total += before.st_size
                if (not stat.S_ISREG(before.st_mode) or before.st_dev != value['device']
                        or before.st_uid != owner or before.st_mode & 0o077 or before.st_nlink != 1
                        or total > value['peak_bytes']):
                    raise ValueError('stopped Redis AOF file identity or budget changed')
                checksum = hashlib.file_digest(source, 'sha256').hexdigest()
                after = os.stat(name, dir_fd=fd, follow_symlinks=False)
                if (before.st_ino, before.st_dev, before.st_ctime_ns) != (after.st_ino, after.st_dev, after.st_ctime_ns):
                    raise ValueError('stopped Redis AOF file changed while hashing')
                files.append(dict(name=name, inode=before.st_ino, ctime_ns=before.st_ctime_ns,
                                  bytes=before.st_size, sha256=checksum))
        return meta.st_ino, files
    finally:
        os.close(fd)


def confirmed_inventory(receipt, binding):
    import re

    if (type(receipt) is not dict or set(receipt) != {'binding', 'directory_inode', 'files'}
            or receipt['binding'] != binding or type(receipt['directory_inode']) is not int
            or receipt['directory_inode'] <= 0 or type(receipt['files']) is not list):
        raise ValueError('Redis AOF retirement evidence differs from the original trial')
    files = receipt['files']
    used = binding['observation']['last_stable']
    if len(files) + 2 != used['entries'] or used['entries'] > binding['storage']['inode_budget']:
        raise ValueError('stopped Redis AOF file count differs from original observation')
    by_name = {}
    for row in files:
        if (type(row) is not dict or set(row) != {'name', 'inode', 'ctime_ns', 'bytes', 'sha256'}
                or type(row['name']) is not str or not re.fullmatch(AOF_NAMES, row['name'])
                or row['name'] in by_name or type(row['inode']) is not int or row['inode'] <= 0
                or type(row['ctime_ns']) is not int or type(row['bytes']) is not int or row['bytes'] < 0
                or type(row['sha256']) is not str or not re.fullmatch('[0-9a-f]{64}', row['sha256'])):
            raise ValueError('invalid original Redis AOF file evidence')
        by_name[row['name']] = row
    if ('appendonly.aof.manifest' not in by_name or not any(name.endswith('.incr.aof') for name in by_name)
            or sum(row['bytes'] for row in files) != used['logical_file_bytes']
            or used['logical_file_bytes'] > binding['storage']['peak_bytes']):
        raise ValueError('stopped Redis AOF files differ from final measured inventory')
    return by_name


def retire_files(service, observed, evidence_root, *, host_lease):
    """Caller holds the original HostLease, with Redis, sampler, and VMs stopped."""
    import re
    from tools.benchmark_ci import remove_private_tree
    from tools.check_kvm_host import trusted_path
    from tools.ci_retention import fsync_directory, reject_mounts
    from tools.system_acceptance import json_file, private_path, write_once

    value = redis_aof(service)
    path = Path(value['root'])
    owner = service['owner_uid']
    identity = [value['device'], value['inode']]
    if (type(host_lease) is not str or not re.fullmatch('[0-9a-f]{64}', host_lease)
            or observed['identity'] != identity or observed['owner_uid'] != owner
            or observed['budget'] != dict(logical_file_bytes=value['peak_bytes'], entries=value['inode_budget'])):
        raise ValueError('final observation or lease differs from original Redis AOF storage')
    parent = trusted_path(path.parent).stat()
    run = private_path(evidence_root, directory=True).stat()
    binding = dict(host_lease=host_lease, trial=[run.st_dev, run.st_ino], parent=[parent.st_dev, parent.st_ino],
                   storage=value, owner_uid=owner, observation=observed)
    evidence = evidence_root/'redis-aof-files.json'
    exists = os.path.lexists(path)
    directory_inode, files = None, []
    if exists:
        reject_mounts(path)
        check_directory(service, Path(service['root']).stat().st_dev)
        directory_inode, files = stopped_files(path, owner, value)
    if not os.path.lexists(evidence):
        receipt = dict(binding=binding, directory_inode=directory_inode, files=files)
        confirmed_inventory(receipt, binding)
        write_once(evidence, receipt)
    # This path also handles interruption after publishing a complete record.
    # Confirm its persistence once more before removing any remaining entry.
    private_path(evidence)
    if evidence.stat().st_nlink != 1:
        raise ValueError('Redis AOF retirement evidence must retain its private original file')
    receipt = json_file(evidence)
    originals = confirmed_inventory(receipt, binding)
    if ((directory_inode is not None and receipt['directory_inode'] != directory_inode)
            or any(originals.get(row['name']) != row for row in files)):
        raise ValueError('remaining Redis AOF contents differ from original retirement evidence')
    with evidence.open('rb') as saved:
        os.fsync(saved.fileno())
    fsync_directory(evidence_root)
    if exists:
        remove_private_tree(path, identity, owner_uid=owner)
    fsync_directory(path.parent)
    return dict(identity=identity, removed=True, files=len(originals),
                logical_file_bytes=observed['last_stable']['logical_file_bytes'])

