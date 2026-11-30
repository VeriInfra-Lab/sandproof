"""Entry point assembled into the existing prepared-donor system service."""

import logging
import os
from pathlib import Path

from .checkpoint_linux import _wait
from .control import private_directory
from .workspace_registry import CONFIG, WorkspaceRegistry, boot_runtime

ROOT = Path("/var/lib/sandproof-checkpoint")
CANDIDATES = Path("/sys/fs/cgroup/sandproof-checkpoint-candidates")
LOGGER = logging.getLogger(__name__)


def startup_workspace():
    """Return only a positively registered workspace; legacy startup stays available."""
    try:
        with Path("/proc/cmdline").open() as source:
            cmdline = source.read(16385)
        if len(cmdline) > 16384:
            raise ValueError("kernel command line exceeds protected startup bound")
        runtime = boot_runtime(cmdline)
        if runtime is None or not CONFIG.exists():
            return None
        if os.geteuid() != 0:
            raise ValueError("workspace startup requires the protected boot service")
        private_directory(ROOT)
        CANDIDATES.mkdir(exist_ok=True)
        registry = None

        def registered():
            nonlocal registry
            try:
                registry = WorkspaceRegistry.open(ROOT / "writers")
                return True
            except (OSError, ValueError):
                return False

        _wait(registered)
    except (OSError, ValueError) as error:
        LOGGER.warning("workspace registration unavailable (%s)", type(error).__name__)
        return None
    cfg = registry.profile
    return dict(root=ROOT, candidate_cgroups=CANDIDATES, runtime_id=runtime[0], incarnation=runtime[1],
                scope=cfg["scope"], max_plans=cfg["max_plans"], max_bytes=cfg["max_bytes"],
                volume_sizes=registry.volume_sizes, current_source=registry.current_source,
                capture_boundary=registry.capture_boundary, prove_continuity=registry.prove_continuity,
                registry=registry)
