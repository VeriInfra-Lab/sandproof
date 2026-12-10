#!/usr/bin/env python3
"""Zero-dependency Linux userfaultfd (UFFD) page-fault handler for Firecracker 1.16.1.

Supports both:
  1. Importable `UffdPagerSession` for in-process benchmark harnesses.
  2. Standalone CLI daemon (`uffd_pager.py --sock ... --mem-file ...`) for
     external/jailer-based launches.

Uses pure Python 3 stdlib (`socket.recvmsg` SCM_RIGHTS + `fcntl.ioctl` UFFDIO_COPY /
UFFDIO_ZEROPAGE + `mmap.mmap` with `MADV_RANDOM`).
"""

from __future__ import annotations

import argparse
import array
import ctypes
from dataclasses import dataclass
import errno
import fcntl
import json
import mmap
import os
from pathlib import Path
import select
import signal
import socket
import struct
import sys
import threading
import time
from typing import Any

PAGE_SIZE = 4096
ZERO_PAGE_4K = b"\x00" * PAGE_SIZE
UFFD_EVENT_PAGEFAULT = 0x12
UFFD_MSG_SIZE = 32


def _iowr(ioc_type: int, nr: int, size: int) -> int:
    return (3 << 30) | (size << 16) | (ioc_type << 8) | nr


UFFDIO_COPY = _iowr(0xAA, 0x03, 40)
UFFDIO_ZEROPAGE = _iowr(0xAA, 0x04, 32)


@dataclass
class UffdStats:
    handshake_received: bool = False
    regions: int = 0
    faults: int = 0
    copied: int = 0
    zeroed: int = 0
    errors: int = 0
    bytes_copied: int = 0
    bytes_zeroed: int = 0


def _validate_regions(raw_json: bytes) -> list[tuple[int, int, int]]:
    items = json.loads(raw_json.decode("utf-8"))
    if not isinstance(items, list) or not items:
        raise ValueError("UFFD handshake mapping list is empty or invalid")
    parsed: list[tuple[int, int, int]] = []
    for item in items:
        base = int(item["base_host_virt_addr"])
        size = int(item["size"])
        offset = int(item["offset"])
        if size <= 0 or (base & (PAGE_SIZE - 1)) or (size & (PAGE_SIZE - 1)) or (offset & (PAGE_SIZE - 1)):
            raise ValueError(f"Unaligned UFFD region: {item!r}")
        parsed.append((base, base + size, offset))
    parsed.sort(key=lambda r: r[0])
    for idx in range(len(parsed) - 1):
        if parsed[idx][1] > parsed[idx + 1][0]:
            raise ValueError("Overlapping UFFD regions")
    return parsed


class UffdPagerSession:
    """Thread-backed Linux userfaultfd pager for one Firecracker instance."""

    def __init__(
        self,
        sock_path: Path | str,
        mem_file: Path | str,
        *,
        uid: int | None = None,
        gid: int | None = None,
        mode: int = 0o600,
    ) -> None:
        self.sock_path = Path(sock_path)
        self.mem_file = Path(mem_file)
        self.uid = uid
        self.gid = gid
        self.mode = mode
        self.stats = UffdStats()
        self._stop = threading.Event()
        self._ready = threading.Event()
        self._error: BaseException | None = None
        self._srv: socket.socket | None = None
        self._thread: threading.Thread | None = None
        self._mem_fd: int | None = None
        self._mem_mm: mmap.mmap | None = None

    def start(self, ready_timeout: float = 5.0) -> None:
        if self.sock_path.exists():
            self.sock_path.unlink()
        self._mem_fd = os.open(self.mem_file, os.O_RDONLY)
        self._mem_mm = mmap.mmap(self._mem_fd, 0, access=mmap.ACCESS_READ)
        if hasattr(mmap, "MADV_RANDOM"):
            self._mem_mm.madvise(mmap.MADV_RANDOM)

        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(self.sock_path))
        os.chmod(self.sock_path, self.mode)
        if self.uid is not None or self.gid is not None:
            os.chown(
                self.sock_path,
                self.uid if self.uid is not None else -1,
                self.gid if self.gid is not None else -1,
            )
        srv.listen(4)
        srv.settimeout(0.05)
        self._srv = srv

        self._thread = threading.Thread(target=self._serve, name=f"uffd-{self.sock_path.name}", daemon=True)
        self._thread.start()
        if not self._ready.wait(timeout=ready_timeout):
            raise TimeoutError(f"UFFD pager thread failed to start on {self.sock_path}")

    def _serve(self) -> None:
        assert self._srv is not None
        assert self._mem_mm is not None
        conn: socket.socket | None = None
        ufd: int | None = None
        try:
            self._ready.set()
            while not self._stop.is_set():
                try:
                    conn, _ = self._srv.accept()
                    break
                except socket.timeout:
                    continue
            if conn is None or self._stop.is_set():
                return

            data, ancdata, _, _ = conn.recvmsg(65536, socket.CMSG_SPACE(4))
            if not data:
                raise RuntimeError("UFFD handshake socket closed without mapping payload")
            fds = array.array("i")
            for cmsg_level, cmsg_type, cmsg_data in ancdata:
                if cmsg_level == socket.SOL_SOCKET and cmsg_type == socket.SCM_RIGHTS:
                    fds.frombytes(cmsg_data[: len(cmsg_data) - (len(cmsg_data) % fds.itemsize)])
            if len(fds) != 1:
                raise RuntimeError(f"Expected 1 SCM_RIGHTS fd, got {len(fds)}")
            ufd = fds[0]

            regions = _validate_regions(data)
            self.stats.handshake_received = True
            self.stats.regions = len(regions)

            scratch = (ctypes.c_char * PAGE_SIZE)()
            scratch_addr = ctypes.addressof(scratch)
            scratch_mv = memoryview(scratch).cast("B")
            mem_mv = memoryview(self._mem_mm)

            poller = select.poll()
            poller.register(ufd, select.POLLIN)

            copy_buf = bytearray(40)
            zero_buf = bytearray(32)

            while not self._stop.is_set():
                events = poller.poll(25)
                if not events:
                    continue
                _, revents = events[0]
                if revents & (select.POLLERR | select.POLLHUP | select.POLLNVAL):
                    break
                try:
                    buf = os.read(ufd, UFFD_MSG_SIZE * 128)
                except OSError as exc:
                    if exc.errno in (errno.EAGAIN, errno.EINTR):
                        continue
                    break
                if not buf:
                    break

                for off in range(0, len(buf), UFFD_MSG_SIZE):
                    if off + UFFD_MSG_SIZE > len(buf):
                        break
                    if buf[off] != UFFD_EVENT_PAGEFAULT:
                        continue
                    self.stats.faults += 1
                    _, addr = struct.unpack_from("<QQ", buf, off + 8)
                    addr &= ~(PAGE_SIZE - 1)

                    foff = -1
                    for base, end, region_off in regions:
                        if base <= addr < end:
                            foff = region_off + (addr - base)
                            break
                    if foff < 0:
                        self.stats.errors += 1
                        continue

                    page_slice = mem_mv[foff : foff + PAGE_SIZE]
                    if page_slice == ZERO_PAGE_4K:
                        struct.pack_into("<QQQQ", zero_buf, 0, addr, PAGE_SIZE, 0, 0)
                        try:
                            fcntl.ioctl(ufd, UFFDIO_ZEROPAGE, zero_buf, True)
                            self.stats.zeroed += 1
                            self.stats.bytes_zeroed += PAGE_SIZE
                        except OSError as exc:
                            if exc.errno != errno.EEXIST:
                                self.stats.errors += 1
                    else:
                        scratch_mv[:] = page_slice
                        struct.pack_into("<QQQQQ", copy_buf, 0, addr, scratch_addr, PAGE_SIZE, 0, 0)
                        try:
                            fcntl.ioctl(ufd, UFFDIO_COPY, copy_buf, True)
                            self.stats.copied += 1
                            self.stats.bytes_copied += PAGE_SIZE
                        except OSError as exc:
                            if exc.errno != errno.EEXIST:
                                self.stats.errors += 1
        except BaseException as exc:
            self._error = exc
        finally:
            if ufd is not None:
                try:
                    os.close(ufd)
                except OSError:
                    pass
            if conn is not None:
                try:
                    conn.close()
                except OSError:
                    pass

    def stop(self, unlink_socket: bool = True) -> UffdStats:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=3.0)
        if self._srv is not None:
            try:
                self._srv.close()
            except OSError:
                pass
            self._srv = None
        if self._mem_mm is not None:
            try:
                self._mem_mm.close()
            except Exception:
                pass
            self._mem_mm = None
        if self._mem_fd is not None:
            try:
                os.close(self._mem_fd)
            except OSError:
                pass
            self._mem_fd = None
        if unlink_socket and self.sock_path.exists():
            try:
                self.sock_path.unlink()
            except OSError:
                pass
        if self._error is not None:
            raise self._error
        return self.stats


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Standalone Firecracker UFFD page-fault daemon")
    parser.add_argument("--sock", required=True, help="Unix domain socket path to listen on")
    parser.add_argument("--mem-file", required=True, help="Guest memory snapshot file")
    parser.add_argument("--uid", type=int, default=None, help="Optional chown UID for socket")
    parser.add_argument("--gid", type=int, default=None, help="Optional chown GID for socket")
    parser.add_argument("--ready-file", default=None, help="Optional path touched once socket is listening")
    args = parser.parse_args(argv)

    session = UffdPagerSession(args.sock, args.mem_file, uid=args.uid, gid=args.gid)
    session.start()
    if args.ready_file:
        Path(args.ready_file).write_text("ready\n", encoding="utf-8")

    stop_event = threading.Event()

    def _on_sig(_signum: int, _frame: Any) -> None:
        stop_event.set()

    signal.signal(signal.SIGTERM, _on_sig)
    signal.signal(signal.SIGINT, _on_sig)

    try:
        while not stop_event.is_set():
            time.sleep(0.05)
    finally:
        stats = session.stop()
        print(json.dumps(stats.__dict__), file=sys.stderr, flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
