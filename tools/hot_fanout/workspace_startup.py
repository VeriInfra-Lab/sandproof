"""Entry point assembled into the existing prepared-donor system service."""

import logging
import os
from pathlib import Path

from .control import private_directory
from .workspace_registry import CONFIG, WorkspaceRegistry

ROOT = Path("/var/lib/sandproof-checkpoint")
CANDIDATES = Path("/sys/fs/cgroup/sandproof-checkpoint-candidates")
LOGGER = logging.getLogger(__name__)


def startup_workspace(checkpoint_id):
    """Open static scopes with an empty runtime until HOST CID binds it."""
    try:
        if not CONFIG.exists():
            return None
        if os.geteuid() != 0:
            raise ValueError("workspace startup requires the protected boot service")
        private_directory(ROOT)
        CANDIDATES.mkdir(exist_ok=True)
        registry = WorkspaceRegistry.open(ROOT / "writers")
    except (OSError, ValueError) as error:
        LOGGER.warning("workspace registration unavailable (%s)", type(error).__name__)
        return None
    cfg = registry.profile
    scratch = cfg.get("capture_scratch")
    return dict(root=ROOT, candidate_cgroups=CANDIDATES, runtime_id=None, incarnation=None,
                initial_checkpoint_id=checkpoint_id,
                scope=cfg["scope"], max_plans=cfg["max_plans"], max_bytes=cfg["max_bytes"],
                staging_runtime_reserve_bytes=cfg.get("staging_runtime_reserve_bytes", 0),
                max_capture_history=cfg.get("max_capture_history"),
                capture_scratch=None if scratch is None else (scratch["bytes"], scratch["inodes"]),
                restore_resources=cfg.get("restore_resources"),
                volume_sizes=registry.volume_sizes, current_source=registry.current_source,
                capture_boundary=registry.capture_boundary, prove_continuity=registry.prove_continuity,
                registry=registry)
