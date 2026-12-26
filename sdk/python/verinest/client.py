"""High-level VeriNest Python client for Mode 1 lifecycle & Mode 2 speculative branching."""

from __future__ import annotations

import base64
from dataclasses import dataclass, field
import os
import time
from typing import Any, Callable, Iterable, Iterator
import urllib.parse

from .protocol import (
    CHECKPOINT_PROTOCOL_VERSION,
    LIFECYCLE_PREFIX,
    READYZ_PATH,
    VeriNestAuthError,
    VeriNestCapacityError,
    VeriNestError,
    VeriNestExecError,
    VeriNestNotFoundError,
    VeriNestProtocolError,
    VeriNestUnsupportedError,
    ExecResult,
    HttpTransport,
    OperationKey,
    PromoteDiffManifest,
    PromoteView,
    PublicAcceptance,
    ReadyStatus,
    RetryConfig,
    SandboxSummary,
    SessionStatus,
    WindowSequenceManager,
    encode_connect_frame,
    encode_list_metadata,
    parse_process_start_stream,
    poll_until,
)

DEFAULT_BASE_URL = "http://127.0.0.1:3000"


def _path_segment(value: str, label: str = "identifier") -> str:
    if not value or value in (".", "..") or "/" in value or "\0" in value:
        raise ValueError(f"invalid {label}: {value!r}")
    return urllib.parse.quote(value, safe="")


def _basic_auth_header(user: str) -> str:
    encoded = base64.b64encode(f"{user}:".encode("utf-8")).decode("ascii")
    return f"Basic {encoded}"


@dataclass
class PromoteResult:
    """Outcome of promoting a winning branch in a :class:`SpeculativeBatch`."""

    winner: BranchHandle
    closed_branches: list[str] = field(default_factory=list)
    checkpoint: dict[str, Any] | None = None
    restored_parent: dict[str, Any] | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "winner_branch_id": self.winner.sandbox_id,
            "parent_id": self.winner.parent_id,
            "closed_branches": list(self.closed_branches),
            "checkpoint": self.checkpoint,
            "restored_parent": self.restored_parent,
        }


class Sandbox:
    """Handle to a VeriNest sandbox supporting Mode 1 lifecycle and data plane ops."""

    def __init__(
        self,
        client: VeriNestClient,
        *,
        sandbox_id: str,
        template_id: str = "",
        client_id: str = "",
        envd_version: str = "",
        envd_access_token: str | None = None,
        domain: str = "",
        current_version: int | None = None,
        phase: str | None = None,
    ) -> None:
        self.client = client
        self.sandbox_id = sandbox_id
        self.template_id = template_id
        self.client_id = client_id
        self.envd_version = envd_version
        self.envd_access_token = envd_access_token
        self.domain = domain
        self.current_version = current_version
        self.phase = phase

    def __repr__(self) -> str:
        return (
            f"Sandbox(sandbox_id={self.sandbox_id!r}, phase={self.phase!r}, "
            f"version={self.current_version!r})"
        )

    def __enter__(self) -> Sandbox:
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        if self.phase not in ("cleaned", "terminating"):
            try:
                self.destroy()
            except VeriNestNotFoundError:
                pass

    def _ensure_data_token(self) -> str:
        if self.envd_access_token:
            return self.envd_access_token
        refreshed = self.client.connect(
            self.sandbox_id,
            renew=self.sandbox_id.startswith("branch-"),
        )
        if not refreshed.envd_access_token:
            raise VeriNestProtocolError(
                f"sandbox {self.sandbox_id!r} has no active envdAccessToken "
                f"(current phase={refreshed.phase!r}); resume it first"
            )
        self.envd_access_token = refreshed.envd_access_token
        self.domain = refreshed.domain or self.domain
        self.envd_version = refreshed.envd_version or self.envd_version
        self.template_id = refreshed.template_id or self.template_id
        self.client_id = refreshed.client_id or self.client_id
        if refreshed.current_version is not None:
            self.current_version = refreshed.current_version
        if refreshed.phase is not None:
            self.phase = refreshed.phase
        return self.envd_access_token

    def exec(
        self,
        command: str,
        *,
        cwd: str | None = None,
        envs: dict[str, str] | None = None,
        user: str | None = None,
        timeout: float | None = None,
        shell: str = "/bin/bash",
        shell_args: list[str] | None = None,
        check: bool = False,
    ) -> ExecResult:
        """Execute a command via envd ConnectRPC ``POST /process.Process/Start``."""
        token = self._ensure_data_token()
        args = ["-l", "-c", command] if shell_args is None else [*shell_args, command]
        process_cfg: dict[str, Any] = {"cmd": shell, "args": args}
        if envs:
            process_cfg["envs"] = dict(envs)
        if cwd is not None:
            process_cfg["cwd"] = cwd
        payload = {"process": process_cfg, "stdin": False}
        body = encode_connect_frame(payload)

        headers = self.client._data_headers(
            token,
            user=user,
            extra={
                "Content-Type": "application/connect+json",
                "Connect-Protocol-Version": "1",
                "Connect-Accept-Encoding": "identity",
            },
        )
        if timeout is not None and timeout > 0:
            headers["Connect-Timeout-Ms"] = str(int(timeout * 1000))

        status, _, raw = self.client.transport.request_raw(
            "POST",
            "/process.Process/Start",
            headers=headers,
            body=body,
            idempotent=False,
            timeout=timeout,
        )
        if status != 200:
            raise VeriNestProtocolError(
                f"unexpected HTTP {status} from /process.Process/Start",
                status_code=status,
            )
        result = parse_process_start_stream(raw)
        if check and result.exit_code != 0:
            raise VeriNestExecError(
                f"command exited with status {result.exit_code}: {result.stderr.strip() or command}",
                exit_code=result.exit_code,
                stdout=result.stdout,
                stderr=result.stderr,
            )
        return result

    def read_file(
        self,
        path: str,
        *,
        user: str | None = None,
        binary: bool = False,
        timeout: float | None = None,
    ) -> str | bytes:
        """Read a file from the sandbox via ``GET /files?path=...``."""
        token = self._ensure_data_token()
        params: dict[str, str] = {"path": path}
        if user is not None:
            params["username"] = user
        query = urllib.parse.urlencode(params)
        headers = self.client._data_headers(token, user=user)
        status, _, data = self.client.transport.request_raw(
            "GET",
            f"/files?{query}",
            headers=headers,
            idempotent=True,
            timeout=timeout,
        )
        if status != 200:
            raise VeriNestProtocolError(
                f"unexpected HTTP {status} reading file {path!r}",
                status_code=status,
            )
        return data if binary else data.decode("utf-8", errors="replace")

    def write_file(
        self,
        path: str,
        content: str | bytes,
        *,
        user: str | None = None,
        timeout: float | None = None,
    ) -> list[dict[str, Any]]:
        """Write a file in the sandbox via ``POST /files?path=...`` (octet-stream)."""
        token = self._ensure_data_token()
        raw = content.encode("utf-8") if isinstance(content, str) else bytes(content)
        params: dict[str, str] = {"path": path}
        if user is not None:
            params["username"] = user
        query = urllib.parse.urlencode(params)
        headers = self.client._data_headers(
            token,
            user=user,
            extra={"Content-Type": "application/octet-stream"},
        )
        status, _, data = self.client.transport.request_raw(
            "POST",
            f"/files?{query}",
            headers=headers,
            body=raw,
            idempotent=False,
            timeout=timeout,
        )
        if status != 200:
            raise VeriNestProtocolError(
                f"unexpected HTTP {status} writing file {path!r}",
                status_code=status,
            )
        if not data:
            return [{"name": path.rsplit("/", 1)[-1], "path": path, "type": "file"}]
        import json

        parsed = json.loads(data.decode("utf-8"))
        return parsed if isinstance(parsed, list) else [parsed]

    def health(self, *, timeout: float | None = None) -> bool:
        """Check guest envd liveness via ``GET /health``."""
        token = self._ensure_data_token()
        headers = self.client._data_headers(token)
        status, _, _ = self.client.transport.request_raw(
            "GET",
            "/health",
            headers=headers,
            idempotent=True,
            timeout=timeout,
        )
        return status in (200, 204)

    def status(self) -> SessionStatus:
        """Fetch current lifecycle status and synchronize local version."""
        view = self.client.status(self.sandbox_id)
        self.current_version = view.current_version
        self.phase = view.phase
        return view

    def pause(self, *, wait: bool = True, poll_timeout: float = 120.0) -> SessionStatus:
        """Persistently unload/pause this sandbox (snapshot RAM + disk)."""
        view = self.client.pause(
            self.sandbox_id,
            expected_version=self.current_version,
            wait=wait,
            poll_timeout=poll_timeout,
        )
        self.current_version = view.current_version
        self.phase = view.phase
        # Unload revokes the previous incarnation's data token.
        self.envd_access_token = None
        return view

    def resume(self, *, wait: bool = True, poll_timeout: float = 120.0) -> Sandbox:
        """Resume an unloaded sandbox and refresh its envd access token."""
        resumed = self.client.resume(
            self.sandbox_id,
            expected_version=self.current_version,
            wait=wait,
            poll_timeout=poll_timeout,
        )
        self.current_version = resumed.current_version
        self.phase = resumed.phase
        self.envd_access_token = resumed.envd_access_token
        self.domain = resumed.domain or self.domain
        self.envd_version = resumed.envd_version or self.envd_version
        return self

    def destroy(
        self,
        *,
        wait: bool = True,
        poll_timeout: float = 120.0,
        force_e2b_delete: bool = False,
    ) -> SessionStatus | None:
        """Terminate and clean up this sandbox."""
        result = self.client.destroy(
            self.sandbox_id,
            expected_version=self.current_version,
            wait=wait,
            poll_timeout=poll_timeout,
            force_e2b_delete=force_e2b_delete,
        )
        self.envd_access_token = None
        if result is not None:
            self.current_version = result.current_version
            self.phase = result.phase
        else:
            self.phase = "cleaned"
        return result

    def set_timeout(self, seconds: int) -> None:
        """Update remaining sandbox lifetime in seconds."""
        self.client.set_timeout(self.sandbox_id, seconds)

    def speculate(
        self,
        count: int,
        *,
        checkpoint: str = "default",
        wait: bool = True,
        poll_timeout: float = 120.0,
        connect_branches: bool = True,
    ) -> SpeculativeBatch:
        """Mode 2: spawn ``count`` speculative branches from this sandbox."""
        return self.client.start_branch_batch(
            self.sandbox_id,
            count=count,
            checkpoint=checkpoint,
            expected_version=self.current_version,
            wait=wait,
            poll_timeout=poll_timeout,
            connect_branches=connect_branches,
        )

    def branch(
        self,
        *,
        checkpoint: str = "default",
        wait: bool = True,
        poll_timeout: float = 120.0,
        connect: bool = True,
    ) -> BranchHandle:
        """Mode 2 convenience wrapper: spawn a single branch."""
        batch = self.speculate(
            count=1,
            checkpoint=checkpoint,
            wait=wait,
            poll_timeout=poll_timeout,
            connect_branches=connect,
        )
        if not batch.branches:
            raise VeriNestProtocolError("branch batch returned no branches")
        return batch.branches[0]

    def promote(
        self,
        *,
        winner_branch_id: int,
        winner_snapshot_id: int,
        diff_manifest: PromoteDiffManifest | None = None,
        expected_accepted_version: int | None = None,
        window: int | None = None,
        sequence: int | None = None,
        timeout: float | None = None,
    ) -> PromoteView:
        """Mode 2 -> Mode 1: durably promote a winning branch/snapshot into this sandbox."""
        version = (
            int(expected_accepted_version)
            if expected_accepted_version is not None
            else self.status().current_version
        )
        view = self.client.promote(
            self.sandbox_id,
            winner_branch_id=winner_branch_id,
            winner_snapshot_id=winner_snapshot_id,
            expected_accepted_version=version,
            diff_manifest=diff_manifest,
            window=window,
            sequence=sequence,
            timeout=timeout,
        )
        if view.state == "settled":
            self.phase = "unloaded"
            self.envd_access_token = None
            self.current_version = view.mode1_commit_version
        elif view.state == "mode1_committed" and view.mode1_commit_version > 0:
            self.current_version = view.mode1_commit_version
        return view

    def to_dict(self) -> dict[str, Any]:
        return {
            "sandbox_id": self.sandbox_id,
            "template_id": self.template_id,
            "client_id": self.client_id,
            "envd_version": self.envd_version,
            "domain": self.domain,
            "current_version": self.current_version,
            "phase": self.phase,
        }


class BranchHandle(Sandbox):
    """Handle to a Mode 2 branch inside a :class:`SpeculativeBatch`."""

    def __init__(
        self,
        client: VeriNestClient,
        *,
        sandbox_id: str,
        parent_id: str,
        branch_index: int = 0,
        target_precondition: dict[str, Any] | None = None,
        template_id: str = "",
        client_id: str = "",
        envd_version: str = "",
        envd_access_token: str | None = None,
        domain: str = "",
    ) -> None:
        super().__init__(
            client,
            sandbox_id=sandbox_id,
            template_id=template_id,
            client_id=client_id,
            envd_version=envd_version,
            envd_access_token=envd_access_token,
            domain=domain,
            phase="running",
        )
        self.parent_id = parent_id
        self.branch_index = branch_index
        self.target_precondition = target_precondition
        self.closed = False

    def __repr__(self) -> str:
        return (
            f"BranchHandle(sandbox_id={self.sandbox_id!r}, "
            f"parent_id={self.parent_id!r}, closed={self.closed!r})"
        )

    def close(self, *, wait: bool = True, poll_timeout: float = 60.0) -> None:
        """Revoke and release this branch."""
        if self.closed:
            return
        self.client.close_branch(
            self.sandbox_id,
            expected_target=self.target_precondition,
            wait=wait,
            poll_timeout=poll_timeout,
        )
        self.closed = True
        self.phase = "cleaned"
        self.envd_access_token = None

    def destroy(
        self,
        *,
        wait: bool = True,
        poll_timeout: float = 120.0,
        force_e2b_delete: bool = True,
    ) -> SessionStatus | None:
        self.close(wait=wait, poll_timeout=poll_timeout)
        return None


class SpeculativeBatch:
    """Mode 2 batch of speculative branches derived from a parent sandbox or checkpoint."""

    def __init__(
        self,
        client: VeriNestClient,
        *,
        parent_id: str,
        operation: OperationKey,
        checkpoint: str,
        branches: list[BranchHandle],
        state: str = "ready",
    ) -> None:
        self.client = client
        self.parent_id = parent_id
        self.operation = operation
        self.checkpoint = checkpoint
        self.branches = list(branches)
        self.state = state
        self.promoted_branch_id: str | None = None

    def __len__(self) -> int:
        return len(self.branches)

    def __iter__(self) -> Iterator[BranchHandle]:
        return iter(self.branches)

    def __getitem__(self, index: int) -> BranchHandle:
        return self.branches[index]

    def __enter__(self) -> SpeculativeBatch:
        return self

    def __exit__(self, _exc_type: Any, _exc: Any, _tb: Any) -> None:
        keep = {self.promoted_branch_id} if self.promoted_branch_id else set()
        self.close_all(exclude=keep)

    @property
    def batch_id(self) -> str:
        return f"{self.parent_id}:{self.operation.window}:{self.operation.sequence}"

    def get(self, branch_id: str) -> BranchHandle:
        for branch in self.branches:
            if branch.sandbox_id == branch_id:
                return branch
        raise VeriNestNotFoundError(
            f"branch {branch_id!r} does not belong to batch {self.batch_id!r}"
        )

    def promote(
        self,
        winner: str | BranchHandle,
        *,
        close_losers: bool = True,
        restore_parent: bool = False,
        parent_target: dict[str, Any] | None = None,
        retention_ms: int | None = None,
        poll_timeout: float = 120.0,
    ) -> PromoteResult:
        """Promote a winning branch and clean up losing branches.

        - In hot-branch mode (``restore_parent=False``), keeps ``winner`` active
          and revokes all losing sibling branches via ``DELETE /sandboxes/{id}``
          (or conditional checkpoint close when target preconditions are known).
        - When ``restore_parent=True``, saves a persistent checkpoint from
          ``winner`` and restores ``parent_target`` via
          ``POST /sandproof/lifecycle/checkpoint-operations`` (raising
          :class:`VeriNestUnsupportedError` if the server does not enable the
          checkpoint extension).
        """
        winner_id = winner.sandbox_id if isinstance(winner, BranchHandle) else str(winner)
        chosen = self.get(winner_id)
        if chosen.closed:
            raise VeriNestError(f"cannot promote already closed branch {winner_id!r}")

        saved_checkpoint: dict[str, Any] | None = None
        restored_parent: dict[str, Any] | None = None

        if restore_parent:
            if chosen.target_precondition is None or parent_target is None:
                raise VeriNestUnsupportedError(
                    "restore_parent=True requires checkpoint target preconditions for both "
                    "winner and parent (requires server checkpoint_save extension)"
                )
            saved_checkpoint = self.client.save_checkpoint(
                chosen.target_precondition["execution"],
                version=int(chosen.target_precondition["version"]),
                retention_ms=retention_ms,
                wait=True,
                poll_timeout=poll_timeout,
            )
            restored_parent = self.client.restore_checkpoint(
                parent_target["execution"],
                version=int(parent_target["version"]),
                checkpoint_id=str(saved_checkpoint["checkpoint"]),
                wait=True,
                poll_timeout=poll_timeout,
            )

        closed_ids: list[str] = []
        if close_losers:
            closed_ids = self.close_all(exclude={chosen.sandbox_id})

        self.promoted_branch_id = chosen.sandbox_id
        return PromoteResult(
            winner=chosen,
            closed_branches=closed_ids,
            checkpoint=saved_checkpoint,
            restored_parent=restored_parent,
        )

    def close_all(self, *, exclude: set[str] | None = None) -> list[str]:
        """Close all open branches in this batch except any IDs in ``exclude``."""
        skip = exclude or set()
        closed: list[str] = []
        for branch in self.branches:
            if branch.sandbox_id in skip or branch.closed:
                continue
            try:
                branch.close()
            except VeriNestNotFoundError:
                branch.closed = True
            closed.append(branch.sandbox_id)
        return closed

    def to_dict(self) -> dict[str, Any]:
        return {
            "batch_id": self.batch_id,
            "parent_id": self.parent_id,
            "checkpoint": self.checkpoint,
            "operation": self.operation.to_dict(),
            "state": self.state,
            "promoted_branch_id": self.promoted_branch_id,
            "branches": [
                {
                    "sandbox_id": b.sandbox_id,
                    "branch_index": b.branch_index,
                    "closed": b.closed,
                }
                for b in self.branches
            ],
        }


class VeriNestClient:
    """Official stdlib-only client for ``sandproof-center`` management, lifecycle, and envd APIs."""

    def __init__(
        self,
        base_url: str | None = None,
        api_key: str | None = None,
        *,
        timeout: float = 30.0,
        retry_config: RetryConfig | None = None,
        transport: HttpTransport | None = None,
        poll_interval: float = 0.02,
        clock: Callable[[], float] = time.monotonic,
        sleep: Callable[[float], None] = time.sleep,
    ) -> None:
        resolved_url = (
            base_url
            or os.environ.get("VERINEST_URL")
            or os.environ.get("CERTIBOX_URL")
            or os.environ.get("SANDPROOF_URL")
            or DEFAULT_BASE_URL
        )
        resolved_key = (
            api_key
            if api_key is not None
            else (
                os.environ.get("VERINEST_API_KEY")
                or os.environ.get("CERTIBOX_API_KEY")
                or os.environ.get("SANDPROOF_API_KEY")
                or ""
            )
        )
        self.base_url = resolved_url.rstrip("/")
        self.api_key = resolved_key
        self.poll_interval = poll_interval
        self._clock = clock
        self._sleep = sleep
        self.transport = transport or HttpTransport(
            self.base_url,
            timeout=timeout,
            retry_config=retry_config,
            sleep=sleep,
        )
        self.window_manager = WindowSequenceManager()

    def _mgmt_headers(self) -> dict[str, str]:
        if not self.api_key:
            raise VeriNestAuthError(
                "missing API key: pass api_key=... or set VERINEST_API_KEY / SANDPROOF_API_KEY"
            )
        return {"X-API-Key": self.api_key}

    def _data_headers(
        self,
        token: str,
        *,
        user: str | None = None,
        extra: dict[str, str] | None = None,
    ) -> dict[str, str]:
        headers = {
            "X-Access-Token": token,
            "Accept-Encoding": "identity",
        }
        if user is not None:
            headers["Authorization"] = _basic_auth_header(user)
        if extra:
            headers.update(extra)
        return headers

    # ------------------------------------------------------------------
    # Readiness & Window management
    # ------------------------------------------------------------------

    def readyz(self) -> ReadyStatus:
        """Query ``GET /sandproof/readyz`` (PR 1 readiness contract)."""
        try:
            _, _, data = self.transport.request_json(
                "GET",
                READYZ_PATH,
                headers=self._mgmt_headers(),
                idempotent=True,
                expected_statuses=(200,),
            )
        except VeriNestNotFoundError as exc:
            raise VeriNestUnsupportedError(
                "server does not expose GET /sandproof/readyz",
                status_code=404,
            ) from exc
        return ReadyStatus.from_dict(data)

    def wait_ready(
        self,
        *,
        timeout: float = 30.0,
        required_templates: Iterable[str] | None = None,
    ) -> ReadyStatus:
        """Poll ``GET /sandproof/readyz`` until ``ready`` is True (and required templates are cached)."""
        req = tuple(str(r) for r in required_templates if r) if required_templates else ()

        def _check() -> tuple[bool, ReadyStatus | None]:
            status = self.readyz()
            return status.ready and status.has_templates(req), status

        desc = (
            f"cluster readiness with templates {list(req)} (/sandproof/readyz)"
            if req
            else "cluster readiness (/sandproof/readyz)"
        )
        return poll_until(
            _check,
            timeout_s=timeout,
            interval_s=self.poll_interval,
            description=desc,
            clock=self._clock,
            sleep=self._sleep,
        )

    def request_window(self) -> int:
        """Query ``GET /sandproof/lifecycle/request-window`` and return the active window."""
        _, _, data = self.transport.request_json(
            "GET",
            f"{LIFECYCLE_PREFIX}/request-window",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        if not isinstance(data, dict) or "window" not in data:
            raise VeriNestProtocolError("malformed request-window response", body=data)
        window = data["window"]
        if window is None:
            raise VeriNestProtocolError(
                "owner request window is exhausted (window=null); cannot issue new mutations",
                body=data,
            )
        return self.window_manager.set_window(int(window))

    def _allocate_key(self) -> tuple[int, int]:
        return self.window_manager.allocate(self.request_window)

    # ------------------------------------------------------------------
    # Mode 1: Sandbox lifecycle & E2B-compatible management
    # ------------------------------------------------------------------

    def create(
        self,
        template: str = "base",
        *,
        timeout: int | None = None,
        allow_internet_access: bool | None = False,
        network: dict[str, Any] | None = None,
        metadata: dict[str, str] | None = None,
        env_vars: dict[str, str] | None = None,
        lifecycle_parameters: dict[str, Any] | None = None,
        wait_ready: bool = True,
        poll_timeout: float = 120.0,
    ) -> Sandbox:
        """Create a sandbox via ``POST /v2/sandboxes`` (or explicit lifecycle create)."""
        if lifecycle_parameters is not None:
            return self.create_lifecycle(
                lifecycle_parameters,
                wait_ready=wait_ready,
                poll_timeout=poll_timeout,
            )

        body: dict[str, Any] = {"templateID": template}
        if timeout is not None:
            body["timeout"] = int(timeout)
        if allow_internet_access is not None:
            body["allow_internet_access"] = bool(allow_internet_access)
        if network is not None:
            body["network"] = network
        if metadata is not None:
            body["metadata"] = dict(metadata)
        if env_vars is not None:
            body["envVars"] = dict(env_vars)

        _, _, session = self.transport.request_json(
            "POST",
            "/v2/sandboxes",
            headers=self._mgmt_headers(),
            json_body=body,
            idempotent=False,
            expected_statuses=(201,),
        )
        sandbox_id = str(session["sandboxID"])
        sb = Sandbox(
            self,
            sandbox_id=sandbox_id,
            template_id=str(session.get("templateID", template)),
            client_id=str(session.get("clientID", "")),
            envd_version=str(session.get("envdVersion", "")),
            envd_access_token=str(session["envdAccessToken"]),
            domain=str(session.get("domain", "")),
            current_version=1,
            phase="running",
        )
        # Synchronize authoritative lifecycle version when available.
        try:
            view = self.status(sandbox_id)
            sb.current_version = view.current_version
            sb.phase = view.phase
        except (VeriNestNotFoundError, VeriNestUnsupportedError):
            pass
        return sb

    def create_lifecycle(
        self,
        parameters: dict[str, Any],
        *,
        wait_ready: bool = True,
        poll_timeout: float = 120.0,
    ) -> Sandbox:
        """Idempotent lifecycle create via ``POST /sandproof/lifecycle/create``."""
        window, sequence = self._allocate_key()
        payload = {
            "window": window,
            "sequence": sequence,
            "parameters": parameters,
        }
        _, _, accepted_raw = self.transport.request_json(
            "POST",
            f"{LIFECYCLE_PREFIX}/create",
            headers=self._mgmt_headers(),
            json_body=payload,
            idempotent=True,
            expected_statuses=(202,),
        )
        accepted = PublicAcceptance.from_dict(accepted_raw)
        sb = Sandbox(
            self,
            sandbox_id=accepted.session,
            current_version=accepted.accepted_version,
            phase="creating",
        )
        if not wait_ready:
            return sb

        def _poll_create() -> tuple[bool, SessionStatus | None]:
            view = self.status(accepted.session)
            if view.create_refusal is not None:
                raise VeriNestCapacityError(
                    f"sandbox create refused: {view.create_refusal}",
                    status_code=429,
                    reason="capacity_exhausted",
                    body=view.to_dict(),
                )
            if view.phase == "running":
                return True, view
            if view.phase in ("creating", "renewing"):
                return False, None
            raise VeriNestError(
                f"sandbox {accepted.session!r} entered unexpected phase {view.phase!r} during create",
                body=view.to_dict(),
            )

        view = poll_until(
            _poll_create,
            timeout_s=poll_timeout,
            interval_s=self.poll_interval,
            description=f"sandbox {accepted.session} creation",
            clock=self._clock,
            sleep=self._sleep,
        )
        sb.current_version = view.current_version
        sb.phase = view.phase
        try:
            detail = self.get_detail(accepted.session)
            sb.envd_access_token = detail.get("envdAccessToken")
            sb.domain = str(detail.get("domain", ""))
            sb.envd_version = str(detail.get("envdVersion", ""))
            sb.template_id = str(detail.get("templateID", ""))
            sb.client_id = str(detail.get("clientID", ""))
        except VeriNestNotFoundError:
            pass
        return sb

    def connect(
        self,
        sandbox_id: str,
        *,
        timeout: int | None = None,
        renew: bool = False,
    ) -> Sandbox:
        """Attach to an existing sandbox (or branch) and obtain a fresh data token."""
        seg = _path_segment(sandbox_id, "sandbox_id")
        is_branch = sandbox_id.startswith("branch-")
        detail: dict[str, Any] | None = None
        if renew or is_branch:
            req_body: dict[str, Any] = {}
            if timeout is not None:
                req_body["timeout"] = int(timeout)
            _, _, detail = self.transport.request_json(
                "POST",
                f"/v2/sandboxes/{seg}/connect",
                headers=self._mgmt_headers(),
                json_body=req_body,
                idempotent=is_branch,
                expected_statuses=(200,),
            )
        else:
            try:
                detail = self.get_detail(sandbox_id)
            except VeriNestNotFoundError:
                # A paused (unloaded) sandbox has no active data route, so GET /sandboxes/{id}
                # returns 404 while GET /sandproof/lifecycle/sessions/{id} succeeds.
                view = self.status(sandbox_id)
                return Sandbox(
                    self,
                    sandbox_id=sandbox_id,
                    current_version=view.current_version,
                    phase=view.phase,
                )

        sb = Sandbox(
            self,
            sandbox_id=str(detail.get("sandboxID", sandbox_id)),
            template_id=str(detail.get("templateID", "")),
            client_id=str(detail.get("clientID", "")),
            envd_version=str(detail.get("envdVersion", "")),
            envd_access_token=detail.get("envdAccessToken"),
            domain=str(detail.get("domain", "")),
            phase=str(detail.get("state", "running")),
        )
        if not is_branch:
            try:
                view = self.status(sandbox_id)
                sb.current_version = view.current_version
                sb.phase = view.phase
            except (VeriNestNotFoundError, VeriNestUnsupportedError):
                pass
        return sb

    def get_detail(self, sandbox_id: str) -> dict[str, Any]:
        """Fetch owner-authorized sandbox details via ``GET /sandboxes/{sandbox_id}``."""
        seg = _path_segment(sandbox_id, "sandbox_id")
        _, _, data = self.transport.request_json(
            "GET",
            f"/sandboxes/{seg}",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        if not isinstance(data, dict):
            raise VeriNestProtocolError("malformed sandbox detail response", body=data)
        return data

    def status(self, sandbox_id: str) -> SessionStatus:
        """Query authoritative lifecycle state via ``GET /sandproof/lifecycle/sessions/{id}``."""
        seg = _path_segment(sandbox_id, "sandbox_id")
        _, _, data = self.transport.request_json(
            "GET",
            f"{LIFECYCLE_PREFIX}/sessions/{seg}",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        view = SessionStatus.from_dict(data)
        self.window_manager.observe_operation(view.operation.window, view.operation.sequence)
        return view

    def list(
        self,
        *,
        limit: int | None = None,
        next_token: str | None = None,
        metadata: dict[str, str] | None = None,
        state: str | None = None,
        started_after: str | None = None,
        template: str | None = None,
        order: str | None = None,
    ) -> tuple[list[SandboxSummary], str | None, int | None]:
        """List sandboxes via ``GET /v2/sandboxes``; returns ``(items, next_token, total_running)``."""
        params: dict[str, str] = {}
        if limit is not None:
            params["limit"] = str(int(limit))
        if next_token is not None:
            params["nextToken"] = next_token
        if metadata:
            params["metadata"] = encode_list_metadata(metadata)
        if state is not None:
            params["state"] = state
        if started_after is not None:
            params["startedAfter"] = started_after
        if template is not None:
            params["template"] = template
        if order is not None:
            params["order"] = order
        path = "/v2/sandboxes"
        if params:
            path = f"{path}?{urllib.parse.urlencode(params)}"
        _, resp_headers, data = self.transport.request_json(
            "GET",
            path,
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        if not isinstance(data, list):
            raise VeriNestProtocolError("GET /v2/sandboxes must return a JSON list", body=data)
        items = [SandboxSummary.from_dict(row) for row in data]
        returned_next = resp_headers.get("x-next-token")
        raw_total = resp_headers.get("x-total-running")
        total_running = int(raw_total) if raw_total is not None and raw_total.isdigit() else None
        return items, returned_next, total_running

    def _resolve_expected_version(self, sandbox_id: str, expected_version: int | None) -> int:
        if expected_version is not None:
            return int(expected_version)
        view = self.status(sandbox_id)
        return view.current_version

    def pause(
        self,
        sandbox_id: str,
        *,
        expected_version: int | None = None,
        wait: bool = True,
        poll_timeout: float = 120.0,
    ) -> SessionStatus:
        """Persistently pause/unload a sandbox via ``POST /sandproof/lifecycle/sessions/{id}/unload``."""
        seg = _path_segment(sandbox_id, "sandbox_id")
        version = self._resolve_expected_version(sandbox_id, expected_version)
        window, sequence = self._allocate_key()
        body = {
            "window": window,
            "sequence": sequence,
            "expected_version": version,
        }
        _, _, accepted_raw = self.transport.request_json(
            "POST",
            f"{LIFECYCLE_PREFIX}/sessions/{seg}/unload",
            headers=self._mgmt_headers(),
            json_body=body,
            idempotent=True,
            expected_statuses=(202,),
        )
        accepted = PublicAcceptance.from_dict(accepted_raw)
        if not wait:
            return SessionStatus(
                session=accepted.session,
                operation=accepted.key,
                current_version=accepted.accepted_version,
                phase="unloading",
                unload_outcome={"state": "pending"},
            )

        def _poll_unload() -> tuple[bool, SessionStatus | None]:
            view = self.status(sandbox_id)
            if view.phase == "unloaded":
                return True, view
            if view.phase == "unloading":
                return False, None
            if (
                view.phase == "running"
                and isinstance(view.unload_outcome, dict)
                and view.unload_outcome.get("state") == "original_continued"
            ):
                raise VeriNestError(
                    f"pause aborted and original sandbox {sandbox_id!r} continued running",
                    body=view.to_dict(),
                )
            raise VeriNestError(
                f"sandbox {sandbox_id!r} entered unexpected phase {view.phase!r} during pause",
                body=view.to_dict(),
            )

        return poll_until(
            _poll_unload,
            timeout_s=poll_timeout,
            interval_s=self.poll_interval,
            description=f"sandbox {sandbox_id} pause/unload",
            clock=self._clock,
            sleep=self._sleep,
        )

    def resume(
        self,
        sandbox_id: str,
        *,
        expected_version: int | None = None,
        wait: bool = True,
        poll_timeout: float = 120.0,
    ) -> Sandbox:
        """Resume an unloaded sandbox via ``POST /sandproof/lifecycle/sessions/{id}/resume``."""
        seg = _path_segment(sandbox_id, "sandbox_id")
        version = self._resolve_expected_version(sandbox_id, expected_version)
        window, sequence = self._allocate_key()
        body = {
            "window": window,
            "sequence": sequence,
            "expected_version": version,
        }
        _, _, accepted_raw = self.transport.request_json(
            "POST",
            f"{LIFECYCLE_PREFIX}/sessions/{seg}/resume",
            headers=self._mgmt_headers(),
            json_body=body,
            idempotent=True,
            expected_statuses=(202,),
        )
        accepted = PublicAcceptance.from_dict(accepted_raw)
        if not wait:
            return Sandbox(
                self,
                sandbox_id=accepted.session,
                current_version=accepted.accepted_version,
                phase="resuming",
            )

        def _poll_resume() -> tuple[bool, SessionStatus | None]:
            view = self.status(sandbox_id)
            if view.phase == "running":
                return True, view
            if view.phase == "resuming":
                return False, None
            raise VeriNestError(
                f"sandbox {sandbox_id!r} failed to resume (phase={view.phase!r})",
                body=view.to_dict(),
            )

        view = poll_until(
            _poll_resume,
            timeout_s=poll_timeout,
            interval_s=self.poll_interval,
            description=f"sandbox {sandbox_id} resume",
            clock=self._clock,
            sleep=self._sleep,
        )
        sb = Sandbox(
            self,
            sandbox_id=sandbox_id,
            current_version=view.current_version,
            phase=view.phase,
        )
        try:
            detail = self.get_detail(sandbox_id)
            sb.envd_access_token = detail.get("envdAccessToken")
            sb.domain = str(detail.get("domain", ""))
            sb.envd_version = str(detail.get("envdVersion", ""))
            sb.template_id = str(detail.get("templateID", ""))
            sb.client_id = str(detail.get("clientID", ""))
        except VeriNestNotFoundError:
            pass
        return sb

    def destroy(
        self,
        sandbox_id: str,
        *,
        expected_version: int | None = None,
        wait: bool = True,
        poll_timeout: float = 120.0,
        force_e2b_delete: bool = False,
    ) -> SessionStatus | None:
        """Destroy a sandbox via lifecycle ``/destroy`` or ``DELETE /sandboxes/{id}``."""
        seg = _path_segment(sandbox_id, "sandbox_id")
        if force_e2b_delete or sandbox_id.startswith("branch-"):
            self.transport.request_json(
                "DELETE",
                f"/sandboxes/{seg}",
                headers=self._mgmt_headers(),
                idempotent=True,
                expected_statuses=(204,),
            )
            return None

        version = self._resolve_expected_version(sandbox_id, expected_version)
        window, sequence = self._allocate_key()
        body = {
            "window": window,
            "sequence": sequence,
            "expected_version": version,
        }
        _, _, accepted_raw = self.transport.request_json(
            "POST",
            f"{LIFECYCLE_PREFIX}/sessions/{seg}/destroy",
            headers=self._mgmt_headers(),
            json_body=body,
            idempotent=True,
            expected_statuses=(202,),
        )
        accepted = PublicAcceptance.from_dict(accepted_raw)
        if not wait:
            return SessionStatus(
                session=accepted.session,
                operation=accepted.key,
                current_version=accepted.accepted_version,
                phase="terminating",
            )

        def _poll_destroy() -> tuple[bool, SessionStatus | None]:
            view = self.status(sandbox_id)
            if view.phase == "cleaned":
                return True, view
            if view.phase == "terminating":
                return False, None
            raise VeriNestError(
                f"sandbox {sandbox_id!r} entered unexpected phase {view.phase!r} during destroy",
                body=view.to_dict(),
            )

        return poll_until(
            _poll_destroy,
            timeout_s=poll_timeout,
            interval_s=self.poll_interval,
            description=f"sandbox {sandbox_id} destroy",
            clock=self._clock,
            sleep=self._sleep,
        )

    def set_timeout(self, sandbox_id: str, seconds: int) -> None:
        """Set sandbox remaining lifetime via ``POST /sandboxes/{id}/timeout``."""
        seg = _path_segment(sandbox_id, "sandbox_id")
        self.transport.request_json(
            "POST",
            f"/sandboxes/{seg}/timeout",
            headers=self._mgmt_headers(),
            json_body={"timeout": int(seconds)},
            idempotent=False,
            expected_statuses=(204,),
        )

    # ------------------------------------------------------------------
    # Mode 2: Speculative branching & persistent checkpoint extensions
    # ------------------------------------------------------------------

    def start_branch_batch(
        self,
        parent_id: str,
        *,
        count: int,
        checkpoint: str = "default",
        expected_version: int | None = None,
        wait: bool = True,
        poll_timeout: float = 120.0,
        connect_branches: bool = True,
    ) -> SpeculativeBatch:
        """Spawn ``count`` speculative branches via ``POST /sandproof/lifecycle/sessions/{parent}/branch-batches``."""
        if not isinstance(count, int) or count <= 0:
            raise ValueError(f"branch count must be a positive integer, got {count!r}")
        seg = _path_segment(parent_id, "parent_id")
        version = self._resolve_expected_version(parent_id, expected_version)
        window, sequence = self._allocate_key()
        payload = {
            "window": window,
            "sequence": sequence,
            "expected_version": version,
            "checkpoint": checkpoint,
            "count": count,
        }
        try:
            _, _, batch_raw = self.transport.request_json(
                "POST",
                f"{LIFECYCLE_PREFIX}/sessions/{seg}/branch-batches",
                headers=self._mgmt_headers(),
                json_body=payload,
                idempotent=True,
                expected_statuses=(202,),
            )
        except VeriNestNotFoundError as exc:
            # Distinguish missing parent from unmounted optional branching extension.
            try:
                self.status(parent_id)
            except VeriNestNotFoundError:
                raise exc from None
            raise VeriNestUnsupportedError(
                "branch-batches extension is not enabled on this server "
                "(configure `branching` in center.json and `hot_fanout` in host.json)",
                status_code=404,
            ) from exc

        op = OperationKey.from_dict(batch_raw["operation"])
        result = batch_raw.get("result", {})
        state = str(result.get("state", "pending"))

        if wait and state in ("pending", "cleaning_up"):

            def _poll_batch() -> tuple[bool, dict[str, Any] | None]:
                latest = self.get_branch_batch(parent_id, op.window, op.sequence)
                res = latest.get("result", {})
                st = str(res.get("state", ""))
                if st == "ready":
                    return True, latest
                if st in ("pending", "cleaning_up"):
                    return False, None
                reason = res.get("reason")
                raise VeriNestError(
                    f"branch batch {parent_id}:{op.window}:{op.sequence} failed "
                    f"(state={st!r}, reason={reason!r})",
                    reason=str(reason) if reason else None,
                    body=latest,
                )

            batch_raw = poll_until(
                _poll_batch,
                timeout_s=poll_timeout,
                interval_s=self.poll_interval,
                description=f"branch batch {parent_id}:{op.window}:{op.sequence}",
                clock=self._clock,
                sleep=self._sleep,
            )
            result = batch_raw.get("result", {})
            state = str(result.get("state", "ready"))
        elif state in ("failed", "retired"):
            reason = result.get("reason")
            raise VeriNestError(
                f"branch batch {parent_id}:{op.window}:{op.sequence} did not succeed "
                f"(state={state!r}, reason={reason!r})",
                reason=str(reason) if reason else None,
                body=batch_raw,
            )

        branch_ids = list(result.get("branches") or [])
        handles = self._build_branch_handles(
            parent_id=parent_id,
            branch_ids=branch_ids,
            preconditions=None,
            connect=connect_branches,
        )
        return SpeculativeBatch(
            self,
            parent_id=parent_id,
            operation=op,
            checkpoint=checkpoint,
            branches=handles,
            state=state,
        )

    def get_branch_batch(self, parent_id: str, window: int, sequence: int) -> dict[str, Any]:
        """Query ``GET /sandproof/lifecycle/sessions/{parent}/branch-batches/{window}/{sequence}``."""
        seg = _path_segment(parent_id, "parent_id")
        _, _, data = self.transport.request_json(
            "GET",
            f"{LIFECYCLE_PREFIX}/sessions/{seg}/branch-batches/{int(window)}/{int(sequence)}",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        return data

    def _build_branch_handles(
        self,
        *,
        parent_id: str,
        branch_ids: list[str],
        preconditions: list[dict[str, Any]] | None,
        connect: bool,
    ) -> list[BranchHandle]:
        handles: list[BranchHandle] = []
        for idx, branch_id in enumerate(branch_ids):
            precondition = preconditions[idx] if preconditions and idx < len(preconditions) else None
            if connect:
                connected = self.connect(branch_id, renew=True)
                handles.append(
                    BranchHandle(
                        self,
                        sandbox_id=branch_id,
                        parent_id=parent_id,
                        branch_index=idx,
                        target_precondition=precondition,
                        template_id=connected.template_id,
                        client_id=connected.client_id,
                        envd_version=connected.envd_version,
                        envd_access_token=connected.envd_access_token,
                        domain=connected.domain,
                    )
                )
            else:
                handles.append(
                    BranchHandle(
                        self,
                        sandbox_id=branch_id,
                        parent_id=parent_id,
                        branch_index=idx,
                        target_precondition=precondition,
                    )
                )
        return handles

    def _submit_checkpoint_op(
        self,
        path: str,
        action: dict[str, Any],
        *,
        wait: bool = True,
        expected_completion: str | None = None,
        poll_timeout: float = 120.0,
    ) -> tuple[OperationKey, dict[str, Any] | None]:
        window, sequence = self._allocate_key()
        payload = {
            "protocol_version": CHECKPOINT_PROTOCOL_VERSION,
            "window": window,
            "sequence": sequence,
            "action": action,
        }
        try:
            _, _, accepted = self.transport.request_json(
                "POST",
                path,
                headers=self._mgmt_headers(),
                json_body=payload,
                idempotent=True,
                expected_statuses=(202,),
            )
        except VeriNestNotFoundError as exc:
            raise VeriNestUnsupportedError(
                f"checkpoint extension route {path} is not enabled on this server "
                "(configure `checkpoint_save` in center.json)",
                status_code=404,
            ) from exc
        op = OperationKey.from_dict(accepted["operation"])
        if not wait:
            return op, None

        def _poll_op() -> tuple[bool, dict[str, Any] | None]:
            view = self.get_checkpoint_operation(op.window, op.sequence)
            outcome = view.get("outcome", {})
            state = outcome.get("state")
            if state == "ready":
                completion = outcome.get("completion", {})
                if expected_completion and completion.get("kind") != expected_completion:
                    raise VeriNestProtocolError(
                        f"expected checkpoint completion {expected_completion!r}, "
                        f"got {completion.get('kind')!r}",
                        body=view,
                    )
                return True, completion
            if state in ("pending", "reconciling", "cleaning_up"):
                return False, None
            if state == "failed":
                reason = outcome.get("reason")
                raise VeriNestError(
                    f"checkpoint operation {op.window}/{op.sequence} failed: {reason}",
                    reason=str(reason) if reason else None,
                    body=view,
                )
            raise VeriNestProtocolError(
                f"unknown checkpoint operation state {state!r}",
                body=view,
            )

        completion = poll_until(
            _poll_op,
            timeout_s=poll_timeout,
            interval_s=self.poll_interval,
            description=f"checkpoint operation {op.window}/{op.sequence}",
            clock=self._clock,
            sleep=self._sleep,
        )
        return op, completion

    def get_checkpoint_operation(self, window: int, sequence: int) -> dict[str, Any]:
        """Query ``GET /sandproof/lifecycle/operations/{window}/{sequence}``."""
        _, _, data = self.transport.request_json(
            "GET",
            f"{LIFECYCLE_PREFIX}/operations/{int(window)}/{int(sequence)}",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        return data

    def get_checkpoint(self, checkpoint_id: str) -> dict[str, Any]:
        """Query ``GET /sandproof/lifecycle/checkpoints/{id}``."""
        seg = _path_segment(checkpoint_id, "checkpoint_id")
        _, _, data = self.transport.request_json(
            "GET",
            f"{LIFECYCLE_PREFIX}/checkpoints/{seg}",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        return data

    def save_checkpoint(
        self,
        target_execution: dict[str, Any],
        *,
        version: int,
        retention_ms: int | None = None,
        wait: bool = True,
        poll_timeout: float = 120.0,
    ) -> dict[str, Any]:
        """Save a persistent checkpoint via ``POST /sandproof/lifecycle/checkpoint-operations``."""
        action = {
            "kind": "checkpoint",
            "expected": {"execution": target_execution, "version": int(version)},
            "retention_ms": retention_ms,
        }
        op, completion = self._submit_checkpoint_op(
            f"{LIFECYCLE_PREFIX}/checkpoint-operations",
            action,
            wait=wait,
            expected_completion="saved",
            poll_timeout=poll_timeout,
        )
        if completion is None:
            return {"operation": op.to_dict()}
        return completion["checkpoint"]

    def restore_checkpoint(
        self,
        target_execution: dict[str, Any],
        *,
        version: int,
        checkpoint_id: str,
        wait: bool = True,
        poll_timeout: float = 120.0,
    ) -> dict[str, Any]:
        """Restore a target from a checkpoint via ``POST /sandproof/lifecycle/checkpoint-operations``."""
        action = {
            "kind": "restore",
            "expected": {"execution": target_execution, "version": int(version)},
            "checkpoint": checkpoint_id,
        }
        op, completion = self._submit_checkpoint_op(
            f"{LIFECYCLE_PREFIX}/checkpoint-operations",
            action,
            wait=wait,
            expected_completion="restored",
            poll_timeout=poll_timeout,
        )
        if completion is None:
            return {"operation": op.to_dict()}
        return completion["current"]

    def fork_checkpoint(
        self,
        checkpoint_id: str,
        *,
        count: int,
        wait: bool = True,
        poll_timeout: float = 120.0,
        connect_branches: bool = True,
    ) -> SpeculativeBatch:
        """Fork ``count`` branches from a saved checkpoint via ``POST /sandproof/lifecycle/checkpoints/{id}/branch-batches``."""
        if not isinstance(count, int) or count <= 0:
            raise ValueError(f"fork count must be a positive integer, got {count!r}")
        seg = _path_segment(checkpoint_id, "checkpoint_id")
        action = {
            "kind": "fork",
            "source": {"kind": "checkpoint", "checkpoint": checkpoint_id},
            "count": count,
        }
        op, completion = self._submit_checkpoint_op(
            f"{LIFECYCLE_PREFIX}/checkpoints/{seg}/branch-batches",
            action,
            wait=wait,
            expected_completion="forked",
            poll_timeout=poll_timeout,
        )
        if completion is None:
            return SpeculativeBatch(
                self,
                parent_id=checkpoint_id,
                operation=op,
                checkpoint=checkpoint_id,
                branches=[],
                state="pending",
            )
        preconditions = list(completion.get("branches") or [])
        branch_ids = [
            str(item["execution"]["target"]["branch"])
            for item in preconditions
        ]
        parent_id = (
            str(preconditions[0]["execution"]["session"])
            if preconditions
            else checkpoint_id
        )
        handles = self._build_branch_handles(
            parent_id=parent_id,
            branch_ids=branch_ids,
            preconditions=preconditions,
            connect=connect_branches,
        )
        return SpeculativeBatch(
            self,
            parent_id=parent_id,
            operation=op,
            checkpoint=checkpoint_id,
            branches=handles,
            state="ready",
        )

    def close_branch(
        self,
        branch_id: str,
        *,
        expected_target: dict[str, Any] | None = None,
        wait: bool = True,
        poll_timeout: float = 60.0,
    ) -> None:
        """Close a branch unconditionally via ``DELETE /sandboxes/{id}`` or conditionally via checkpoint-operations."""
        if expected_target is not None:
            try:
                self._submit_checkpoint_op(
                    f"{LIFECYCLE_PREFIX}/checkpoint-operations",
                    {"kind": "close", "expected": expected_target},
                    wait=wait,
                    expected_completion="closed",
                    poll_timeout=poll_timeout,
                )
                return
            except VeriNestUnsupportedError:
                pass
        seg = _path_segment(branch_id, "branch_id")
        self.transport.request_json(
            "DELETE",
            f"/sandboxes/{seg}",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(204,),
        )

    def delete_checkpoint(
        self,
        checkpoint_id: str,
        *,
        wait: bool = True,
        poll_timeout: float = 60.0,
    ) -> None:
        """Delete a published checkpoint via ``POST /sandproof/lifecycle/checkpoint-operations``."""
        self._submit_checkpoint_op(
            f"{LIFECYCLE_PREFIX}/checkpoint-operations",
            {"kind": "delete", "checkpoint": checkpoint_id},
            wait=wait,
            expected_completion="deleted",
            poll_timeout=poll_timeout,
        )

    def promote(
        self,
        session_id: str,
        *,
        winner_branch_id: int,
        winner_snapshot_id: int,
        expected_accepted_version: int,
        diff_manifest: PromoteDiffManifest | None = None,
        diff_digest: list[int] | None = None,
        diff_bytes: int | None = None,
        window: int | None = None,
        sequence: int | None = None,
        deployment: str | None = None,
        owner: str | None = None,
        timeout: float | None = None,
    ) -> PromoteView:
        """Mode 2 -> Mode 1: promote a winning branch/snapshot via ``POST /sandproof/lifecycle/sessions/{session}/promote``."""
        seg = _path_segment(session_id, "session_id")
        if (window is None) != (sequence is None):
            raise ValueError("window and sequence must both be provided or both omitted")

        if deployment is None or owner is None:
            status_view = self.status(session_id)
            if deployment is None:
                deployment = status_view.operation.deployment
            if owner is None:
                owner = status_view.operation.owner

        if window is None or sequence is None:
            resolved_window, resolved_sequence = self._allocate_key()
        else:
            resolved_window = int(window)
            resolved_sequence = int(sequence)

        if diff_manifest is not None:
            resolved_digest = (
                list(diff_digest) if diff_digest is not None else diff_manifest.diff_digest()
            )
            resolved_bytes = (
                int(diff_bytes) if diff_bytes is not None else diff_manifest.diff_bytes()
            )
        elif diff_digest is not None:
            resolved_digest = list(diff_digest)
            resolved_bytes = 0 if diff_bytes is None else int(diff_bytes)
        else:
            empty_manifest = PromoteDiffManifest()
            resolved_digest = empty_manifest.diff_digest()
            resolved_bytes = 0 if diff_bytes is None else int(diff_bytes)

        if len(resolved_digest) != 32 or any(
            isinstance(b, bool) or not isinstance(b, int) or not (0 <= b <= 255)
            for b in resolved_digest
        ):
            raise ValueError("diff_digest must be a 32-element list of byte integers")

        payload: dict[str, Any] = {
            "key": {
                "deployment": deployment,
                "owner": owner,
                "window": resolved_window,
                "sequence": resolved_sequence,
            },
            "winner_branch_id": int(winner_branch_id),
            "winner_snapshot_id": int(winner_snapshot_id),
            "expected_accepted_version": int(expected_accepted_version),
            "diff_digest": resolved_digest,
            "diff_bytes": resolved_bytes,
        }
        if diff_manifest is not None:
            payload["diff_manifest"] = diff_manifest.to_dict()

        _, _, data = self.transport.request_json(
            "POST",
            f"{LIFECYCLE_PREFIX}/sessions/{seg}/promote",
            headers=self._mgmt_headers(),
            json_body=payload,
            idempotent=True,
            expected_statuses=(202,),
            timeout=timeout,
        )
        return PromoteView.from_dict(data)

    def query_promote(self, session_id: str, promote_key: str) -> PromoteView:
        """Query promote state via ``GET /sandproof/lifecycle/sessions/{session}/promote/{promote_key}``."""
        seg = _path_segment(session_id, "session_id")
        key_seg = _path_segment(promote_key, "promote_key")
        _, _, data = self.transport.request_json(
            "GET",
            f"{LIFECYCLE_PREFIX}/sessions/{seg}/promote/{key_seg}",
            headers=self._mgmt_headers(),
            idempotent=True,
            expected_statuses=(200,),
        )
        return PromoteView.from_dict(data)
