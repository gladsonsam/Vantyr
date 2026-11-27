#!/usr/bin/env python3
"""Loopback-only load and overload/recovery probe for an already built binary.

Dependency free: Python 3 standard library only (asyncio, subprocess,
tempfile, ...). No bindings, no DNS, no external network, no Cargo, no database.
The executable under test is supplied with --binary and is never built here.

The probe owns an ephemeral loopback origin, one or two child processes, a
private temporary config directory and every task it creates. Everything is
released in a finally block, including on error.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import collections
import contextlib
import json
import os
import hashlib
import platform
import re
import secrets
import shutil
import signal
import sys
import tempfile
import time
import uuid

# Hard caps. All user supplied bounds are clamped by argparse before use.
MAX_REQUESTS = 5000
MAX_CONCURRENCY = 256
MAX_STARTUP_S = 30.0
MAX_REQUEST_S = 30.0
MAX_SHUTDOWN_S = 15.0
MAX_RESOURCE_INTERVAL_S = 5.0
MAX_OVERLOAD_LIMIT = 16
MAX_HOLDERS = 32
MAX_OVERLOAD_PROBES = 128
MAX_RECOVERY_REQUESTS = 128
MAX_RESPONSE_BYTES = 64 * 1024
MAX_STDERR_LINES = 200
MAX_STDERR_LINE_BYTES = 4096

HOST = "probe.test"  # synthetic authority; never resolved, pinned to loopback


# --------------------------------------------------------------------------
# Argument parsing
# --------------------------------------------------------------------------

def _bounded_int(lo: int, hi: int, name: str):
    def parse(value: str) -> int:
        try:
            n = int(value)
        except ValueError:
            raise argparse.ArgumentTypeError(f"{name} must be an integer") from None
        if not lo <= n <= hi:
            raise argparse.ArgumentTypeError(f"{name} must be {lo}..{hi}")
        return n
    return parse


def _bounded_float(lo: float, hi: float, name: str):
    def parse(value: str) -> float:
        try:
            f = float(value)
        except ValueError:
            raise argparse.ArgumentTypeError(f"{name} must be a number") from None
        if not lo <= f <= hi or f != f:
            raise argparse.ArgumentTypeError(f"{name} must be {lo}..{hi}")
        return f
    return parse


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Loopback load / overload-recovery probe for a local proxy binary.",
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    p.add_argument("--binary", required=True, help="path to an already built executable")
    p.add_argument("--requests", default=200,
                   type=_bounded_int(1, MAX_REQUESTS, "requests"))
    p.add_argument("--concurrency", default=8,
                   type=_bounded_int(1, MAX_CONCURRENCY, "concurrency"))
    p.add_argument("--startup-timeout", default=10.0,
                   type=_bounded_float(0.5, MAX_STARTUP_S, "startup-timeout"),
                   help="seconds to wait for a child to report its listener")
    p.add_argument("--request-timeout", default=5.0,
                   type=_bounded_float(0.1, MAX_REQUEST_S, "request-timeout"))
    p.add_argument("--shutdown-timeout", default=10.0,
                   type=_bounded_float(0.5, MAX_SHUTDOWN_S, "shutdown-timeout"))
    p.add_argument("--no-resource-sampling", action="store_true",
                   help="do not sample Linux max RSS / open FDs")
    p.add_argument("--resource-interval", default=0.1,
                   type=_bounded_float(0.01, MAX_RESOURCE_INTERVAL_S, "resource-interval"))
    p.add_argument("--no-overload", action="store_true",
                   help="skip the separate overload/recovery phase")
    p.add_argument("--overload-limit", default=2,
                   type=_bounded_int(1, MAX_OVERLOAD_LIMIT, "overload-limit"),
                   help="connection limit of the overload-phase child")
    p.add_argument("--overload-holders", default=6,
                   type=_bounded_int(1, MAX_HOLDERS, "overload-holders"))
    p.add_argument("--overload-probes", default=6,
                   type=_bounded_int(1, MAX_OVERLOAD_PROBES, "overload-probes"))
    p.add_argument("--recovery-requests", default=6,
                   type=_bounded_int(1, MAX_RECOVERY_REQUESTS, "recovery-requests"))
    return p


# --------------------------------------------------------------------------
# Small helpers
# --------------------------------------------------------------------------

def percentile(sorted_values, fraction):
    if not sorted_values:
        return None
    if len(sorted_values) == 1:
        return round(sorted_values[0], 3)
    pos = (len(sorted_values) - 1) * fraction
    low = int(pos)
    high = min(low + 1, len(sorted_values) - 1)
    value = sorted_values[low] + (sorted_values[high] - sorted_values[low]) * (pos - low)
    return round(value, 3)


def latency_stats(values):
    ordered = sorted(values)
    return {
        "count": len(ordered),
        "min": round(ordered[0], 3) if ordered else None,
        "p50": percentile(ordered, 0.50),
        "p90": percentile(ordered, 0.90),
        "p95": percentile(ordered, 0.95),
        "p99": percentile(ordered, 0.99),
        "max": round(ordered[-1], 3) if ordered else None,
        "mean": round(sum(ordered) / len(ordered), 3) if ordered else None,
    }


def parse_listening(line: str):
    match = re.search(r"listening on \S+\s+(\S+)", line)
    if not match:
        raise ValueError(f"cannot parse listener from: {line!r}")
    token = match.group(1).rstrip(",")
    host, port = token.rsplit(":", 1)
    host = host.strip("[]")
    if host not in ("127.0.0.1", "::1", "localhost"):
        raise ValueError(f"listener is not loopback: {token!r}")
    return host, int(port)


def build_config(*, bind_port, origin_port, max_connections, request_timeout_s,
                 household_id, device_id, client_id, token):
    return {
        "household_id": household_id,
        "policy_revision": 1,
        "bind": {"address": "127.0.0.1", "port": bind_port},
        "limits": {
            "max_connections": max_connections,
            "max_header_bytes": 16384,
            "max_body_bytes": 65536,
            "connect_timeout_ms": 1000,
            "request_timeout_secs": max(1, int(round(request_timeout_s))),
            "tunnel_idle_secs": 60,
        },
        "profiles": {
            "open": [
                {"effect": "allow", "match": {"type": "suffix", "value": HOST}}
            ]
        },
        "default_device_profile": "open",
        "devices": [{"id": device_id, "default_profile": "open"}],
        "clients": [{"id": client_id, "token": token, "device_id": device_id}],
        "destinations": [
            {"host": HOST, "port": origin_port, "pin": f"127.0.0.1:{origin_port}"}
        ],
    }


def write_private_config(path: str, config: dict) -> None:
    raw = json.dumps(config, separators=(",", ":")).encode("utf-8")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as handle:
        handle.write(raw)
    os.chmod(path, 0o600)


def basic_auth(client_id: str, token: str) -> str:
    raw = f"{client_id}:{token}".encode("utf-8")
    return "Basic " + base64.b64encode(raw).decode("ascii")


def build_request(port: int, auth: str, path: str) -> bytes:
    authority = f"{HOST}:{port}"
    return (
        f"GET http://{authority}{path} HTTP/1.1\r\n"
        f"Host: {authority}\r\n"
        f"Proxy-Authorization: {auth}\r\n"
        f"Connection: close\r\n\r\n"
    ).encode("ascii")


# --------------------------------------------------------------------------
# Resource sampling (Linux /proc only; never reads command environment)
# --------------------------------------------------------------------------

def _read_proc(pid: int, stop: asyncio.Event, out: dict) -> None:
    rss = None
    fds = None
    try:
        with open(f"/proc/{pid}/status", "rb") as handle:
            for line in handle:
                if line.startswith(b"VmHWM:"):
                    rss = int(line.split()[1])  # kibibytes
                    break
        fds = len(os.listdir(f"/proc/{pid}/fd"))
    except (OSError, ValueError, IndexError):
        pass
    if rss is not None:
        out["max_rss_kib"] = max(out.get("max_rss_kib") or 0, rss)
    if fds is not None:
        out["max_open_fds"] = max(out.get("max_open_fds") or 0, fds)
    out["samples"] = out.get("samples", 0) + 1


async def sample_resources(pid: int, interval: float, stop: asyncio.Event,
                           out: dict) -> None:
    while not stop.is_set():
        _read_proc(pid, stop, out)
        try:
            await asyncio.wait_for(stop.wait(), timeout=interval)
        except asyncio.TimeoutError:
            pass


# --------------------------------------------------------------------------
# Owned origin
# --------------------------------------------------------------------------

class Origin:
    def __init__(self, payload: bytes):
        self.payload = payload
        self.response = (
            b"HTTP/1.1 200 OK\r\n"
            + b"Content-Length: " + str(len(payload)).encode("ascii") + b"\r\n"
            + b"Connection: close\r\n\r\n" + payload
        )
        self.hits = 0
        self.auth_leaks = 0
        self.server = None
        self.tasks = set()

    async def start(self) -> int:
        self.server = await asyncio.start_server(self._accept, "127.0.0.1", 0)
        return self.server.sockets[0].getsockname()[1]

    async def _accept(self, reader, writer) -> None:
        task = asyncio.current_task()
        self.tasks.add(task)
        try:
            buf = bytearray()
            while b"\r\n\r\n" not in buf and len(buf) < 16384:
                chunk = await reader.read(4096)
                if not chunk:
                    break
                buf.extend(chunk)
            self.hits += 1
            head = bytes(buf[:MAX_STDERR_LINE_BYTES]).decode("latin-1", "replace")
            if "proxy-authorization" in head.lower():
                self.auth_leaks += 1
            writer.write(self.response)
            await writer.drain()
        except Exception:
            pass
        finally:
            with contextlib.suppress(Exception):
                writer.close()
                await asyncio.wait_for(writer.wait_closed(), 1.0)
            self.tasks.discard(task)

    async def close(self) -> None:
        if self.server is not None:
            self.server.close()
            with contextlib.suppress(Exception):
                await asyncio.wait_for(self.server.wait_closed(), 2.0)
        pending = list(self.tasks)
        for task in pending:
            task.cancel()
        if pending:
            await asyncio.gather(*pending, return_exceptions=True)
        self.tasks.clear()


# --------------------------------------------------------------------------
# Child process stderr tap
# --------------------------------------------------------------------------

class StderrTap:
    def __init__(self, proc):
        self.proc = proc
        self.lines = collections.deque(maxlen=MAX_STDERR_LINES)
        self.eof = False
        self.task = None

    def start(self) -> None:
        self.task = asyncio.create_task(self._pump())

    async def _pump(self) -> None:
        try:
            while True:
                raw = await self.proc.stderr.readline()
                if not raw:
                    break
                line = raw[:MAX_STDERR_LINE_BYTES].decode("utf-8", "replace").rstrip("\r\n")
                self.lines.append(line)
        except asyncio.CancelledError:
            raise
        except Exception:
            pass
        finally:
            self.eof = True

    async def find(self, needle: str, timeout: float) -> str:
        deadline = time.monotonic() + timeout
        while True:
            for line in self.lines:
                if needle in line:
                    return line
            if self.eof or self.proc.returncode is not None:
                tail = list(self.lines)[-5:]
                raise RuntimeError(f"child ended before {needle!r}; stderr tail: {tail}")
            if time.monotonic() >= deadline:
                raise TimeoutError(f"timed out waiting for {needle!r}")
            await asyncio.sleep(0.02)

    async def close(self) -> None:
        if self.task is not None:
            self.task.cancel()
            with contextlib.suppress(asyncio.CancelledError, Exception):
                await self.task
        with contextlib.suppress(Exception):
            self.proc.stderr.close()


# --------------------------------------------------------------------------
# Ownership / cleanup
# --------------------------------------------------------------------------

class Owner:
    def __init__(self):
        self.tempdir = None
        self.children = []  # (proc, tap, label)
        self.origin = None
        self.tasks = []
        self.forced_cleanup = []

    async def cleanup(self) -> None:
        for proc, tap, label in self.children:
            if proc.returncode is None:
                self.forced_cleanup.append(label)
                with contextlib.suppress(Exception):
                    proc.kill()
                with contextlib.suppress(Exception):
                    await asyncio.wait_for(proc.wait(), 2.0)
            if tap is not None:
                await tap.close()
        for task in self.tasks:
            task.cancel()
        if self.tasks:
            await asyncio.gather(*self.tasks, return_exceptions=True)
        if self.origin is not None:
            await self.origin.close()
        if self.tempdir is not None:
            shutil.rmtree(self.tempdir, ignore_errors=True)


# --------------------------------------------------------------------------
# Process lifecycle
# --------------------------------------------------------------------------

async def spawn_proxy(binary, config_path, owner, label, startup_timeout):
    proc = await asyncio.create_subprocess_exec(
        binary, "--config", config_path,
        stdout=asyncio.subprocess.DEVNULL,
        stderr=asyncio.subprocess.PIPE,
    )
    tap = StderrTap(proc)
    tap.start()
    owner.children.append((proc, tap, label))
    line = await tap.find("listening on", startup_timeout)
    host, port = parse_listening(line)
    return proc, tap, host, port


async def stop_proxy(proc, tap, timeout):
    result = {
        "signal": "SIGINT",
        "clean": False,
        "returncode": None,
        "escalated": False,
        "shutdown_message_seen": False,
    }
    if proc.returncode is None:
        with contextlib.suppress(Exception):
            proc.send_signal(signal.SIGINT)
    try:
        result["returncode"] = await asyncio.wait_for(proc.wait(), timeout)
        result["clean"] = result["returncode"] == 0
    except asyncio.TimeoutError:
        result["escalated"] = True
        for sig in (signal.SIGTERM, signal.SIGKILL):
            with contextlib.suppress(Exception):
                proc.send_signal(sig)
            try:
                result["returncode"] = await asyncio.wait_for(proc.wait(), 2.0)
                break
            except asyncio.TimeoutError:
                continue
    result["shutdown_message_seen"] = any("shutting down" in line for line in tap.lines)
    return result


# --------------------------------------------------------------------------
# HTTP exchange
# --------------------------------------------------------------------------

async def read_response(reader, max_bytes):
    buf = bytearray()
    head_end = None
    content_length = None
    status = None
    while len(buf) <= max_bytes:
        chunk = await reader.read(8192)
        if not chunk:
            break
        buf.extend(chunk)
        if len(buf) > max_bytes:
            return None, "response_too_large"
        if head_end is None:
            index = buf.find(b"\r\n\r\n")
            if index == -1:
                continue
            head_end = index + 4
            head = bytes(buf[:index]).decode("latin-1", "replace")
            status_match = re.match(r"HTTP/\d\.\d\s+(\d{3})\b", head)
            if not status_match:
                return None, "bad_status_line"
            status = int(status_match.group(1))
            length_match = re.search(r"(?im)^content-length:\s*(\d+)\s*$", head)
            if length_match:
                content_length = int(length_match.group(1))
        if head_end is not None:
            if content_length is not None and len(buf) >= head_end + content_length:
                break
            # No declared length: the origin closes the socket at the end.
    if head_end is None:
        return None, "incomplete_head"
    if content_length is not None:
        body = bytes(buf[head_end:head_end + content_length])
        if len(body) < content_length:
            return None, "incomplete_body"
    else:
        body = bytes(buf[head_end:])
    return (status, body), None


async def _request_inner(host, port, request_bytes, expected, timeout, max_bytes):
    writer = None
    try:
        reader, writer = await asyncio.wait_for(
            asyncio.open_connection(host, port), timeout
        )
        writer.write(request_bytes)
        await asyncio.wait_for(writer.drain(), timeout)
        parsed, error = await asyncio.wait_for(
            read_response(reader, max_bytes), timeout
        )
        if error:
            return False, error
        status, body = parsed
        if status != 200:
            return False, f"http_{status}"
        if body != expected:
            return False, "payload_mismatch"
        return True, None
    except asyncio.TimeoutError:
        return False, "timeout"
    except (ConnectionError, OSError):
        return False, "connection_error"
    except Exception:
        return False, "client_exception"
    finally:
        if writer is not None:
            with contextlib.suppress(Exception):
                writer.close()
                await asyncio.wait_for(writer.wait_closed(), 1.0)


async def do_request(host, port, request_bytes, expected, timeout, max_bytes):
    started = time.perf_counter()
    ok, reason = await _request_inner(host, port, request_bytes, expected, timeout, max_bytes)
    return ok, reason, (time.perf_counter() - started) * 1000.0


def collect_results(results):
    ok_latencies = []
    bad_latencies = []
    reasons = collections.Counter()
    mismatches = 0
    for ok, reason, latency in results:
        if ok:
            ok_latencies.append(latency)
        else:
            bad_latencies.append(latency)
            reasons[reason] += 1
            if reason == "payload_mismatch":
                mismatches += 1
    return {
        "attempts": len(results),
        "successes": len(ok_latencies),
        "failures": len(bad_latencies),
        "failure_reasons": dict(sorted(reasons.items())),
        "payload_mismatches": mismatches,
        "latency_ms": {
            "success": latency_stats(ok_latencies),
            "failure": latency_stats(bad_latencies),
        },
    }


# --------------------------------------------------------------------------
# Phases
# --------------------------------------------------------------------------

async def run_load_phase(args, owner, binary, config_path, proxy_port, auth,
                         payload, host, sample_resources_flag):
    max_connections = min(4096, max(64, args.concurrency + 16))
    config = build_config(
        bind_port=0, origin_port=owner.origin_port,
        max_connections=max_connections,
        request_timeout_s=args.request_timeout,
        household_id=args.household_id, device_id=args.device_id,
        client_id=args.client_id, token=args.client_token,
    )
    write_private_config(config_path, config)

    proc, tap, phost, pport = await spawn_proxy(
        binary, config_path, owner, "load", args.startup_timeout
    )
    resource_out = {"samples": 0, "max_rss_kib": None, "max_open_fds": None}
    stop = asyncio.Event()
    sampler = None
    if sample_resources_flag:
        sampler = asyncio.create_task(
            sample_resources(proc.pid, args.resource_interval, stop, resource_out)
        )
        owner.tasks.append(sampler)

    semaphore = asyncio.Semaphore(args.concurrency)

    async def worker(index):
        async with semaphore:
            request = build_request(owner.origin_port, auth, f"/p/{index}")
            return await do_request(phost, pport, request, payload,
                                    args.request_timeout, MAX_RESPONSE_BYTES)

    started = time.perf_counter()
    raw = await asyncio.gather(
        *(worker(i) for i in range(args.requests)), return_exceptions=True
    )
    elapsed = time.perf_counter() - started
    results = []
    for item in raw:
        if isinstance(item, BaseException):
            results.append((False, "worker_exception", 0.0))
        else:
            results.append(item)

    stop.set()
    if sampler is not None:
        sampler.cancel()
        with contextlib.suppress(asyncio.CancelledError, Exception):
            await sampler
        if sampler in owner.tasks:
            owner.tasks.remove(sampler)

    stats = collect_results(results)
    stats["elapsed_s"] = round(elapsed, 3)
    stats["rps"] = {
        "attempts": round(len(results) / elapsed, 3) if elapsed > 0 else None,
        "successes": round(stats["successes"] / elapsed, 3) if elapsed > 0 else None,
    }
    stats["origin_connections"] = owner.origin.hits
    stats["max_connections_configured"] = max_connections
    shutdown = await stop_proxy(proc, tap, args.shutdown_timeout)
    return stats, resource_out, shutdown


async def run_overload_phase(args, owner, binary, config_path, auth, payload,
                             host):
    config = build_config(
        bind_port=0, origin_port=owner.origin_port,
        max_connections=args.overload_limit,
        request_timeout_s=300,
        household_id=args.household_id, device_id=args.device_id,
        client_id=args.client_id, token=args.client_token,
    )
    write_private_config(config_path, config)
    proc, tap, phost, pport = await spawn_proxy(
        binary, config_path, owner, "overload", args.startup_timeout
    )

    holders = []
    try:
        for _ in range(args.overload_holders):
            _, writer = await asyncio.wait_for(
                asyncio.open_connection(phost, pport), args.request_timeout
            )
            holders.append(writer)
        await asyncio.sleep(0.25)
        before = owner.origin.hits

        probe_timeout = min(1.0, args.request_timeout)
        probes = []
        for index in range(args.overload_probes):
            request = build_request(owner.origin_port, auth, f"/overload/{index}")
            probes.append(await do_request(
                phost, pport, request, payload, probe_timeout, MAX_RESPONSE_BYTES
            ))
        after = owner.origin.hits

        for writer in holders:
            with contextlib.suppress(Exception):
                writer.close()
                await asyncio.wait_for(writer.wait_closed(), 1.0)
        holders.clear()
        await asyncio.sleep(0.1)

        # Recovery tests released admission, without introducing a second
        # overload by launching more simultaneous requests than the low limit.
        recovery_raw = []
        for i in range(args.recovery_requests):
            recovery_raw.append(await do_request(
                phost, pport,
                build_request(owner.origin_port, auth, f"/recovery/{i}"),
                payload, args.request_timeout, MAX_RESPONSE_BYTES,
            ))
        recovery = []
        for item in recovery_raw:
            if isinstance(item, BaseException):
                recovery.append((False, "worker_exception", 0.0))
            else:
                recovery.append(item)

        probe_stats = collect_results(probes)
        result = {
            "performed": True,
            "limit": args.overload_limit,
            "holders": args.overload_holders,
            "probes": {
                "attempts": probe_stats["attempts"],
                "dropped": probe_stats["failures"],
                "served_unexpectedly": probe_stats["successes"],
                "reasons": probe_stats["failure_reasons"],
            },
            "origin_connections_before_overload": before,
            "origin_connections_after_overload": after,
            "recovery": collect_results(recovery),
        }
    finally:
        for writer in holders:
            with contextlib.suppress(Exception):
                writer.close()
        shutdown = await stop_proxy(proc, tap, args.shutdown_timeout)
    result["shutdown"] = shutdown
    return result


# --------------------------------------------------------------------------
# Entry point
# --------------------------------------------------------------------------

def orderly_exit(result):
    return bool(result and result["clean"] and result["shutdown_message_seen"]
                and not result["escalated"])


def file_digest(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


async def probe(args) -> dict:
    if not os.path.isfile(args.binary):
        raise FileNotFoundError(f"--binary is not a file: {args.binary}")
    if not os.access(args.binary, os.X_OK):
        raise PermissionError(f"--binary is not executable: {args.binary}")

    # Allow supervisor termination to unwind owned children and private files.
    # asyncio.run already translates SIGINT into cancellation on supported Python.
    if sys.platform != "win32":
        task = asyncio.current_task()
        asyncio.get_running_loop().add_signal_handler(signal.SIGTERM, task.cancel)
    owner = Owner()
    errors = []
    main_stats = None
    resources = {"sampled": False, "samples": 0,
                 "max_rss_kib": None, "max_open_fds": None}
    main_shutdown = None
    overload = None

    try:
        owner.tempdir = tempfile.mkdtemp(prefix="proxy-load-probe-")
        payload = secrets.token_hex(16).encode("ascii")
        owner.origin = Origin(payload)
        owner.origin_port = await owner.origin.start()

        args.household_id = str(uuid.uuid4())
        args.device_id = str(uuid.uuid4())
        args.client_id = str(uuid.uuid4())
        args.client_token = secrets.token_urlsafe(32)
        auth = basic_auth(args.client_id, args.client_token)
        main_config = os.path.join(owner.tempdir, "load-config.json")
        overload_config = os.path.join(owner.tempdir, "overload-config.json")

        sample = not args.no_resource_sampling and sys.platform.startswith("linux")
        main_stats, sampled, main_shutdown = await run_load_phase(
            args, owner, args.binary, main_config, owner.origin_port, auth,
            payload, HOST, sample,
        )
        resources.update(sampled)
        resources["sampled"] = sample

        if not args.no_overload:
            overload = await run_overload_phase(
                args, owner, args.binary, overload_config, auth, payload, HOST
            )
    except Exception as error:  # gathered here; cleanup still runs in finally
        errors.append(f"{type(error).__name__}: {error}")
    finally:
        await owner.cleanup()

    checks = {
        "main_all_requests_succeeded": bool(
            main_stats and main_stats["failures"] == 0
        ),
        "main_payloads_exact": bool(
            main_stats and main_stats["payload_mismatches"] == 0
        ),
        "origin_saw_every_request": bool(
            main_stats and main_stats["origin_connections"] == main_stats["successes"]
        ),
        "origin_saw_no_proxy_auth": owner.origin is not None and owner.origin.auth_leaks == 0,
        "main_clean_exit": orderly_exit(main_shutdown),
    }
    if overload is not None:
        checks.update({
            "overload_dropped_all_probes": (
                overload["probes"]["served_unexpectedly"] == 0
                and set(overload["probes"]["reasons"]) <= {"connection_error", "incomplete_head"}
                and overload["origin_connections_before_overload"]
                == overload["origin_connections_after_overload"]
            ),
            "recovery_all_succeeded": (
                overload["recovery"]["failures"] == 0
                and overload["recovery"]["payload_mismatches"] == 0
            ),
            "overload_clean_exit": orderly_exit(overload["shutdown"]),
        })
    checks["no_forced_child_kill"] = not owner.forced_cleanup
    checks["no_runtime_errors"] = not errors

    result = {
        "schema_version": 1,
        "generated_at_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "machine": {
            "system": platform.system(), "release": platform.release(),
            "architecture": platform.machine(), "cpu_count": os.cpu_count(),
            "python": platform.python_version(),
            "binary_sha256": file_digest(args.binary),
        },
        "parameters": {
            "requests": args.requests,
            "concurrency": args.concurrency,
            "startup_timeout_s": args.startup_timeout,
            "request_timeout_s": args.request_timeout,
            "shutdown_timeout_s": args.shutdown_timeout,
            "max_response_bytes": MAX_RESPONSE_BYTES,
            "resource_sampling": {
                "enabled": resources["sampled"],
                "interval_s": args.resource_interval,
            },
            "overload": {
                "enabled": overload is not None,
                "limit": args.overload_limit,
                "holders": args.overload_holders,
                "probes": args.overload_probes,
                "recovery_requests": args.recovery_requests,
            },
            "hard_caps": {
                "requests": MAX_REQUESTS, "concurrency": MAX_CONCURRENCY,
                "startup_timeout_s": MAX_STARTUP_S, "request_timeout_s": MAX_REQUEST_S,
                "shutdown_timeout_s": MAX_SHUTDOWN_S,
            },
        },
        "limitations": [
            "Loopback only: the synthetic .test authority is never resolved; every dial uses an explicit loopback pin.",
            "Bootstrap credential mode only; no central authority, TLS or inspection is exercised.",
            "No performance threshold is asserted; latency and RPS are informational only.",
            "Overload is emulated by holding transport connections to exhaust the configured connection limit; dropped connections surface as EOF or reset.",
            "Resource figures are Linux /proc VmHWM and /proc/<pid>/fd snapshots; unavailable off Linux or if /proc is restricted.",
            "One child process per phase; no distributed or real client workload is modelled.",
            "Credentials are generated per run, written only to a private 0600 config file and never printed.",
        ],
        "main": main_stats,
        "resources": resources,
        "overload_recovery": overload,
        "shutdown": {"main": main_shutdown},
        "errors": errors,
        "forced_cleanup": owner.forced_cleanup,
        "checks": checks,
        "functional_ok": all(checks.values()),
    }
    return result


def main() -> int:
    args = build_parser().parse_args()
    try:
        result = asyncio.run(probe(args))
    except Exception as error:
        sys.stderr.write(f"probe failed before reporting: {type(error).__name__}: {error}\n")
        return 2
    sys.stdout.write(json.dumps(result, indent=2) + "\n")
    return 0 if result["functional_ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
