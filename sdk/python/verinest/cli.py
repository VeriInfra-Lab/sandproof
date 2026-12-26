"""Unified ``verinest`` CLI entrypoint for ops, Mode 1/2 sandbox control, and stdio MCP."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shlex
import sys
from typing import Any

from .client import VeriNestClient
from .mcp_server import VeriNestMcpServer
from .ops import (
    DEFAULT_NAMESPACE,
    DEFAULT_PROJECT_ID,
    DEFAULT_TLS_DAYS,
    OpsError,
    default_state_dir,
    deployment_status,
    down_deployment,
    format_doctor_report,
    init_deployment,
    read_logs,
    renew_tls_material,
    run_doctor,
    up_deployment,
)
from .protocol import PromoteDiffManifest, VeriNestError


def _parse_kv_pairs(items: list[str] | None, *, flag: str) -> dict[str, str]:
    result: dict[str, str] = {}
    for item in items or []:
        if "=" not in item:
            raise ValueError(f"{flag} expects KEY=VALUE, got {item!r}")
        k, v = item.split("=", 1)
        result[k] = v
    return result


def _effective_state_dir(args: argparse.Namespace) -> Path:
    cmd_dir = getattr(args, "cmd_state_dir", None)
    top_dir = getattr(args, "state_dir", None)
    return Path(cmd_dir or top_dir or default_state_dir())


def _resolve_client(args: argparse.Namespace) -> VeriNestClient:
    url = (
        getattr(args, "url", None)
        or os.environ.get("VERINEST_URL")
        or os.environ.get("CERTIBOX_URL")
        or os.environ.get("SANDPROOF_URL")
    )
    api_key = (
        getattr(args, "api_key", None)
        or os.environ.get("VERINEST_API_KEY")
        or os.environ.get("CERTIBOX_API_KEY")
        or os.environ.get("SANDPROOF_API_KEY")
    )
    state_dir = _effective_state_dir(args)
    meta_path = state_dir / "run" / "deployment.json"
    if (not url or not api_key) and meta_path.is_file():
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        url = url or meta.get("api_url")
        if not api_key and meta.get("api_key_file"):
            key_file = Path(meta["api_key_file"])
            if key_file.is_file():
                api_key = key_file.read_text(encoding="utf-8").strip()
    return VeriNestClient(base_url=url, api_key=api_key)


def _emit(payload: Any, *, as_json: bool, text_formatter: Any = None) -> None:
    if as_json:
        print(json.dumps(payload, indent=2, ensure_ascii=False))
    elif text_formatter is not None:
        print(text_formatter(payload))
    elif isinstance(payload, str):
        print(payload)
    else:
        print(json.dumps(payload, indent=2, ensure_ascii=False))


def _add_data_dir_arg(subparser: argparse.ArgumentParser) -> None:
    subparser.add_argument(
        "--state-dir",
        "--data-dir",
        dest="cmd_state_dir",
        type=Path,
        default=None,
        help="Local deployment state/data directory (env: VERINEST_STATE_DIR / VERINEST_DATA_DIR)",
    )


def _add_deployment_init_args(subparser: argparse.ArgumentParser) -> None:
    _add_data_dir_arg(subparser)
    subparser.add_argument("--bind", default=None, help="Center public HTTP bind address (default: 127.0.0.1:3000)")
    subparser.add_argument("--host-bind", default=None, help="Host internal mTLS bind address")
    subparser.add_argument("--artifact-bind", default=None, help="Center artifact service mTLS bind address")
    subparser.add_argument("--redis-port", type=int, default=None)
    subparser.add_argument(
        "--template",
        dest="template_dir",
        type=Path,
        default=None,
        help="Template directory containing kernel (vmlinux/kernel) and rootfs (rootfs.ext4)",
    )
    subparser.add_argument("--firecracker", type=Path, default=None)
    subparser.add_argument("--jailer", type=Path, default=None)
    subparser.add_argument("--kernel", type=Path, default=None)
    subparser.add_argument("--rootfs", type=Path, default=None)
    subparser.add_argument("--cgroup-parent", type=Path, default=None)
    subparser.add_argument("--slots", type=int, default=None, help="Concurrent VM execution slots (default: 2)")
    subparser.add_argument(
        "--inbox-sessions",
        type=int,
        default=None,
        help="Retained session inbox capacity (default: max(slots, 4))",
    )
    subparser.add_argument("--vcpu", type=int, default=None, help="vCPU count per VM (default: 1)")
    subparser.add_argument("--memory-mib", type=int, default=None, help="Guest RAM in MiB (default: 512)")
    subparser.add_argument("--project-id", type=int, default=None, help="XFS project quota ID")
    subparser.add_argument("--center-uid", type=int, default=None, help="Unprivileged UID for sandproof-center")
    subparser.add_argument("--redis-uid", type=int, default=None, help="Unprivileged UID for redis-server")
    subparser.add_argument("--namespace", default=None, help="16-hex-char host namespace")
    subparser.add_argument("--tls-days", type=int, default=None, help="mTLS certificate validity days (default: 365)")
    subparser.add_argument("--template-user", default=None, help="Default guest user in template rootfs (default: root)")
    subparser.add_argument("--template-workdir", default=None, help="Default guest workdir in template rootfs (default: /root)")
    subparser.add_argument(
        "--prewarm-pool-size",
        type=int,
        default=None,
        help="Target fresh-empty prewarmed VM shell pool size (default: 0, or 2 with --template-snapshot-dir)",
    )
    subparser.add_argument(
        "--template-snapshot-dir",
        type=Path,
        default=None,
        help="Absolute directory for base template Firecracker snapshot (enables memory diff tracking)",
    )
    subparser.add_argument(
        "--prewarm-template",
        action="store_true",
        default=None,
        help="Seal base template snapshot before starting host daemon (auto-configures snapshot dir if unset)",
    )


def _collect_init_kwargs(args: argparse.Namespace) -> dict[str, Any]:
    kwargs: dict[str, Any] = {}
    if args.bind is not None:
        kwargs["public_bind"] = args.bind
    if args.host_bind is not None:
        kwargs["host_bind"] = args.host_bind
    if args.artifact_bind is not None:
        kwargs["artifact_bind"] = args.artifact_bind
    if args.redis_port is not None:
        kwargs["redis_port"] = args.redis_port
    if args.template_dir is not None:
        kwargs["template_dir"] = args.template_dir
    if args.firecracker is not None:
        kwargs["firecracker"] = args.firecracker
    if args.jailer is not None:
        kwargs["jailer"] = args.jailer
    if args.kernel is not None:
        kwargs["kernel"] = args.kernel
    if args.rootfs is not None:
        kwargs["rootfs"] = args.rootfs
    if args.cgroup_parent is not None:
        kwargs["cgroup_parent"] = args.cgroup_parent
    if args.slots is not None:
        kwargs["max_active"] = args.slots
    if args.inbox_sessions is not None:
        kwargs["retention_slots"] = args.inbox_sessions
    if args.vcpu is not None:
        kwargs["vcpu_count"] = args.vcpu
    if args.memory_mib is not None:
        kwargs["memory_mib"] = args.memory_mib
    if args.project_id is not None:
        kwargs["project_id"] = args.project_id
    if args.center_uid is not None:
        kwargs["center_uid"] = args.center_uid
    if args.redis_uid is not None:
        kwargs["redis_uid"] = args.redis_uid
    if args.namespace is not None:
        kwargs["namespace"] = args.namespace
    if args.tls_days is not None:
        kwargs["tls_days"] = args.tls_days
    if args.template_user is not None:
        kwargs["template_user"] = args.template_user
    if args.template_workdir is not None:
        kwargs["template_workdir"] = args.template_workdir
    if args.prewarm_pool_size is not None:
        kwargs["prewarm_pool_size"] = args.prewarm_pool_size
    if args.template_snapshot_dir is not None:
        kwargs["template_snapshot_dir"] = args.template_snapshot_dir
    if args.prewarm_template:
        kwargs["prewarm_template"] = True
    return kwargs


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="verinest",
        description="VeriNest unified CLI: local ops, Mode 1/2 sandbox control, and stdio MCP server.",
    )
    parser.add_argument("--url", help="Center API URL (env: VERINEST_URL / SANDPROOF_URL)")
    parser.add_argument("--api-key", help="API key (env: VERINEST_API_KEY / SANDPROOF_API_KEY)")
    parser.add_argument(
        "--state-dir",
        "--data-dir",
        dest="state_dir",
        type=Path,
        default=None,
        help="Local deployment state/data directory (env: VERINEST_STATE_DIR / VERINEST_DATA_DIR)",
    )
    parser.add_argument("--json", action="store_true", help="Emit machine-readable JSON output")

    sub = parser.add_subparsers(dest="command", required=True)

    # --- Ops subcommands ---
    p_doctor = sub.add_parser("doctor", help="Check host KVM, XFS, binaries, sun_path budget, and TLS")
    _add_data_dir_arg(p_doctor)
    p_doctor.add_argument("--chroot-base", type=Path, default=None)
    p_doctor.add_argument("--namespace", default=DEFAULT_NAMESPACE)
    p_doctor.add_argument("--firecracker-name", default="firecracker")
    p_doctor.add_argument("--json", action="store_true", dest="cmd_json")

    p_init = sub.add_parser("init", help="Initialize local mTLS certs, configs, and short socket alias")
    _add_deployment_init_args(p_init)
    p_init.add_argument("--json", action="store_true", dest="cmd_json")

    p_up = sub.add_parser("up", help="Start Redis, sandproof-host, and sandproof-center")
    _add_deployment_init_args(p_up)
    p_up.add_argument("--auto-init", action="store_true", help="Run init automatically if needed")
    p_up.add_argument(
        "--timeout",
        type=float,
        default=90.0,
        help="Readiness and template-cache wait timeout in seconds",
    )
    p_up.add_argument("--center-bin", default=None)
    p_up.add_argument("--host-bin", default=None)
    p_up.add_argument("--redis-bin", default=None)
    p_up.add_argument("--json", action="store_true", dest="cmd_json")

    p_down = sub.add_parser("down", help="Stop local services and verify zero residue")
    _add_data_dir_arg(p_down)
    p_down.add_argument("--force", action="store_true", help="Send SIGKILL immediately")
    p_down.add_argument("--keep-alias", action="store_true", help="Keep /run/vn/<id> alias")
    p_down.add_argument("--json", action="store_true", dest="cmd_json")

    p_status = sub.add_parser("status", help="Show cluster readyz / process status or one sandbox status")
    _add_data_dir_arg(p_status)
    p_status.add_argument("sandbox_id", nargs="?", default=None, help="Optional sandbox ID to query")
    p_status.add_argument("--json", action="store_true", dest="cmd_json")

    p_logs = sub.add_parser("logs", help="Display recent service logs")
    _add_data_dir_arg(p_logs)
    p_logs.add_argument("--service", choices=("all", "center", "host", "redis"), default="all")
    p_logs.add_argument("--tail", type=int, default=100)

    p_tls = sub.add_parser("tls", help="Manage local mTLS certificates")
    tls_sub = p_tls.add_subparsers(dest="tls_command", required=True)
    p_tls_renew = tls_sub.add_parser("renew", help="Renew local mTLS leaf certificates smoothly")
    _add_data_dir_arg(p_tls_renew)
    p_tls_renew.add_argument("--days", type=int, default=DEFAULT_TLS_DAYS)
    p_tls_renew.add_argument(
        "--finalize",
        action="store_true",
        help="Prune previous leaf pins back to single-leaf mode",
    )
    p_tls_renew.add_argument("--rotate-ca", action="store_true", help="Also regenerate local CA")
    p_tls_renew.add_argument("--json", action="store_true", dest="cmd_json")

    # --- Sandbox Mode 1 subcommands ---
    p_create = sub.add_parser("create", help="Create a new sandbox")
    p_create.add_argument("--template", default="base")
    p_create.add_argument("--timeout", type=int, default=None)
    p_create.add_argument("--allow-internet", action="store_true", default=False)
    p_create.add_argument("--env", action="append", default=[], help="Environment variable KEY=VALUE")
    p_create.add_argument("--meta", action="append", default=[], help="Metadata entry KEY=VALUE")
    p_create.add_argument("--json", action="store_true", dest="cmd_json")

    p_exec = sub.add_parser("exec", help="Execute a command inside a sandbox")
    p_exec.add_argument("sandbox_id")
    p_exec.add_argument("--cwd", default=None)
    p_exec.add_argument("--user", default=None)
    p_exec.add_argument("--env", action="append", default=[])
    p_exec.add_argument("--timeout", type=float, default=None)
    p_exec.add_argument("--json", action="store_true", dest="cmd_json")
    p_exec.add_argument("cmd", nargs="+", help="Command to run (use -- before flags)")

    p_read = sub.add_parser("read", help="Read a file from a sandbox")
    p_read.add_argument("sandbox_id")
    p_read.add_argument("path")
    p_read.add_argument("--user", default=None)
    p_read.add_argument("--output", "-o", type=Path, default=None)

    p_write = sub.add_parser("write", help="Write a file into a sandbox")
    p_write.add_argument("sandbox_id")
    p_write.add_argument("path")
    p_write.add_argument("--data", default=None, help="Inline UTF-8 content")
    p_write.add_argument("--input", "-i", type=Path, default=None, help="Local file to upload")
    p_write.add_argument("--user", default=None)
    p_write.add_argument("--json", action="store_true", dest="cmd_json")

    p_pause = sub.add_parser("pause", help="Pause/unload a sandbox (persist RAM + disk)")
    p_pause.add_argument("sandbox_id")
    p_pause.add_argument("--no-wait", action="store_true")
    p_pause.add_argument("--timeout", type=float, default=120.0)
    p_pause.add_argument("--json", action="store_true", dest="cmd_json")

    p_resume = sub.add_parser("resume", help="Resume an unloaded sandbox")
    p_resume.add_argument("sandbox_id")
    p_resume.add_argument("--no-wait", action="store_true")
    p_resume.add_argument("--timeout", type=float, default=120.0)
    p_resume.add_argument("--json", action="store_true", dest="cmd_json")

    p_destroy = sub.add_parser("destroy", help="Destroy a sandbox or branch")
    p_destroy.add_argument("sandbox_id")
    p_destroy.add_argument("--no-wait", action="store_true")
    p_destroy.add_argument("--force", action="store_true", help="Use DELETE /sandboxes/{id}")
    p_destroy.add_argument("--timeout", type=float, default=120.0)
    p_destroy.add_argument("--json", action="store_true", dest="cmd_json")

    p_ls = sub.add_parser("ls", help="List active sandboxes")
    p_ls.add_argument("--limit", type=int, default=None)
    p_ls.add_argument("--state", default=None)
    p_ls.add_argument("--template", default=None)
    p_ls.add_argument("--order", choices=("asc", "desc"), default=None)
    p_ls.add_argument("--json", action="store_true", dest="cmd_json")

    p_promote = sub.add_parser("promote", help="Promote a Mode 2 branch/snapshot into a Mode 1 sandbox")
    p_promote.add_argument("sandbox_id")
    p_promote.add_argument("--winner-branch-id", type=int, required=True)
    p_promote.add_argument("--winner-snapshot-id", type=int, required=True)
    p_promote.add_argument("--expected-version", type=int, default=None)
    p_promote.add_argument("--diff-file", type=Path, default=None, help="JSON file containing a PromoteDiffManifest")
    p_promote.add_argument("--window", type=int, default=None)
    p_promote.add_argument("--sequence", type=int, default=None)
    p_promote.add_argument("--json", action="store_true", dest="cmd_json")

    # --- MCP server subcommand ---
    p_mcp = sub.add_parser("mcp", help="Run native JSON-RPC 2.0 stdio MCP server")
    _add_data_dir_arg(p_mcp)
    p_mcp.add_argument("--url", dest="mcp_url", default=None, help="Center API URL")
    p_mcp.add_argument("--api-key", dest="mcp_api_key", default=None, help="Center API key")
    p_mcp.add_argument("--default-template", default="base")
    p_mcp.add_argument("--no-auto-create", action="store_true")

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    as_json = bool(getattr(args, "json", False) or getattr(args, "cmd_json", False))
    state_dir = _effective_state_dir(args)
    explicit_state_dir = getattr(args, "cmd_state_dir", None) or getattr(args, "state_dir", None)

    try:
        cmd = args.command
        if cmd == "doctor":
            report = run_doctor(
                state_dir=explicit_state_dir,
                chroot_base=args.chroot_base,
                namespace=args.namespace,
                firecracker_name=args.firecracker_name,
            )
            if as_json:
                print(json.dumps(report.to_dict(), indent=2))
            else:
                print(format_doctor_report(report))
            return 0 if report.ok else 1

        if cmd == "init":
            meta = init_deployment(state_dir, **_collect_init_kwargs(args))
            _emit(meta, as_json=as_json)
            return 0

        if cmd == "up":
            init_kwargs = _collect_init_kwargs(args)
            result = up_deployment(
                state_dir,
                auto_init=bool(args.auto_init or init_kwargs),
                init_kwargs=init_kwargs or None,
                wait_ready_timeout=args.timeout,
                center_bin=args.center_bin,
                host_bin=args.host_bin,
                redis_bin=args.redis_bin,
                prewarm_template=args.prewarm_template,
            )
            _emit(result, as_json=as_json)
            return 0

        if cmd == "down":
            result = down_deployment(
                state_dir,
                force=args.force,
                cleanup_alias=not args.keep_alias,
            )
            _emit(result, as_json=as_json)
            return 0 if result["residue"]["clean"] else 1

        if cmd == "status":
            if args.sandbox_id:
                client = _resolve_client(args)
                view = client.status(args.sandbox_id)
                _emit(view.to_dict(), as_json=as_json)
                return 0
            info = deployment_status(
                state_dir,
                api_url=args.url,
                api_key=args.api_key,
            )
            _emit(info, as_json=as_json)
            return 0

        if cmd == "logs":
            logs = read_logs(state_dir, service=args.service, tail=args.tail)
            for svc, lines in logs.items():
                print(f"=== {svc} ({len(lines)} lines) ===")
                for line in lines:
                    print(line)
            return 0

        if cmd == "tls":
            if args.tls_command == "renew":
                bundle = renew_tls_material(
                    state_dir,
                    days=args.days,
                    keep_previous_pin=not args.finalize,
                    rotate_ca=args.rotate_ca,
                )
                _emit(bundle.to_dict(), as_json=as_json)
                return 0

        if cmd == "mcp":
            if args.mcp_url:
                args.url = args.mcp_url
            if args.mcp_api_key:
                args.api_key = args.mcp_api_key
            client = _resolve_client(args)
            server = VeriNestMcpServer(
                client,
                default_template=args.default_template,
                auto_create=not args.no_auto_create,
            )
            return server.serve_forever()

        # --- Sandbox commands ---
        client = _resolve_client(args)

        if cmd == "create":
            envs = _parse_kv_pairs(args.env, flag="--env") or None
            meta = _parse_kv_pairs(args.meta, flag="--meta") or None
            sb = client.create(
                template=args.template,
                timeout=args.timeout,
                allow_internet_access=args.allow_internet,
                metadata=meta,
                env_vars=envs,
            )
            if as_json:
                print(json.dumps(sb.to_dict(), indent=2))
            else:
                print(sb.sandbox_id)
            return 0

        if cmd == "exec":
            raw_cmd = list(args.cmd)
            if raw_cmd and raw_cmd[0] == "--":
                raw_cmd = raw_cmd[1:]
            if not raw_cmd:
                raise ValueError("exec requires a command")
            command_str = raw_cmd[0] if len(raw_cmd) == 1 else shlex.join(raw_cmd)
            envs = _parse_kv_pairs(args.env, flag="--env") or None
            sb = client.connect(args.sandbox_id)
            res = sb.exec(
                command_str,
                cwd=args.cwd,
                envs=envs,
                user=args.user,
                timeout=args.timeout,
            )
            if as_json:
                print(json.dumps(res.to_dict(), indent=2))
            else:
                if res.stdout:
                    sys.stdout.write(res.stdout)
                if res.stderr:
                    sys.stderr.write(res.stderr)
            return res.exit_code

        if cmd == "read":
            sb = client.connect(args.sandbox_id)
            data = sb.read_file(args.path, user=args.user, binary=args.output is not None)
            if args.output is not None:
                args.output.write_bytes(data if isinstance(data, bytes) else data.encode("utf-8"))
            else:
                sys.stdout.write(data if isinstance(data, str) else data.decode("utf-8", errors="replace"))
            return 0

        if cmd == "write":
            sb = client.connect(args.sandbox_id)
            if args.input is not None:
                payload: str | bytes = args.input.read_bytes()
            elif args.data is not None:
                payload = args.data
            else:
                payload = sys.stdin.buffer.read()
            entries = sb.write_file(args.path, payload, user=args.user)
            _emit({"sandbox_id": sb.sandbox_id, "written": entries}, as_json=as_json)
            return 0

        if cmd == "pause":
            view = client.pause(
                args.sandbox_id,
                wait=not args.no_wait,
                poll_timeout=args.timeout,
            )
            _emit(view.to_dict(), as_json=as_json)
            return 0

        if cmd == "resume":
            sb = client.resume(
                args.sandbox_id,
                wait=not args.no_wait,
                poll_timeout=args.timeout,
            )
            _emit(sb.to_dict(), as_json=as_json)
            return 0

        if cmd == "destroy":
            res = client.destroy(
                args.sandbox_id,
                wait=not args.no_wait,
                poll_timeout=args.timeout,
                force_e2b_delete=args.force,
            )
            _emit(
                res.to_dict() if res is not None else {"sandbox_id": args.sandbox_id, "phase": "cleaned"},
                as_json=as_json,
            )
            return 0

        if cmd == "ls":
            items, next_token, total_running = client.list(
                limit=args.limit,
                state=args.state,
                template=args.template,
                order=args.order,
            )
            if as_json:
                print(
                    json.dumps(
                        {
                            "items": [i.to_dict() for i in items],
                            "next_token": next_token,
                            "total_running": total_running,
                        },
                        indent=2,
                    )
                )
            else:
                if not items:
                    print("(no sandboxes)")
                else:
                    for item in items:
                        print(
                            f"{item.sandbox_id}\t{item.state}\t{item.template_id}\t"
                            f"{item.cpu_count}c/{item.memory_mb}MiB\tstarted={item.started_at}"
                        )
            return 0

        if cmd == "promote":
            diff_manifest: PromoteDiffManifest | None = None
            if args.diff_file is not None:
                raw_manifest = json.loads(args.diff_file.read_text(encoding="utf-8"))
                diff_manifest = PromoteDiffManifest.from_dict(raw_manifest)
            deployment: str | None = None
            owner: str | None = None
            expected_version = args.expected_version
            if expected_version is None:
                status_view = client.status(args.sandbox_id)
                expected_version = status_view.current_version
                deployment = status_view.operation.deployment
                owner = status_view.operation.owner
            view = client.promote(
                args.sandbox_id,
                winner_branch_id=args.winner_branch_id,
                winner_snapshot_id=args.winner_snapshot_id,
                expected_accepted_version=expected_version,
                diff_manifest=diff_manifest,
                window=args.window,
                sequence=args.sequence,
                deployment=deployment,
                owner=owner,
            )
            _emit(view.to_dict(), as_json=as_json)
            return 0

        parser.error(f"unhandled command: {cmd}")
        return 2
    except (VeriNestError, OpsError, ValueError, OSError) as exc:
        if as_json:
            err_obj: dict[str, Any] = {"error": type(exc).__name__, "message": str(exc)}
            if isinstance(exc, VeriNestError):
                if exc.status_code is not None:
                    err_obj["status_code"] = exc.status_code
                if exc.reason is not None:
                    err_obj["reason"] = exc.reason
            print(json.dumps(err_obj, indent=2), file=sys.stderr)
        else:
            print(f"error: {exc}", file=sys.stderr)
        return 1
