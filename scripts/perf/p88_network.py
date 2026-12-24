#!/usr/bin/env python3
"""Compare Vector's TLS HTTP transports from Arch Linux with curl 8.2 or newer.

Run --help for matrix selection. Each row records a fresh single-worker server
and one persistent curl connection per client process. Full-body verification
runs separately from the scored spans.
"""

import argparse
import asyncio
import contextlib
import hashlib
import itertools
import json
import math
import os
import random
import select
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path


MIB = 1024 * 1024
BLOCK = bytes(range(256)) * 1024
PROTOCOLS = {
    "h1": ("--http1.1", "1.1"),
    "h2": ("--http2", "2"),
    "h3": ("--http3-only", "3"),
}
WORKLOADS = {
    "json": ("GET", 0, 800, 60),
    "download-1": ("GET", MIB, 15, 8),
    "download-100": ("GET", 100 * MIB, 2, 2),
    "upload-1": ("PUT", MIB, 15, 8),
    "upload-100": ("PUT", 100 * MIB, 2, 2),
}
JSON_REPLY = b'{"hello":"vector"}'
CLOCK_TICKS = os.sysconf("SC_CLK_TCK") if sys.platform == "linux" else None
WRITE_OUT = r"%{http_code} %{http_version} %{num_connects} %{conn_id} " \
            r"%{size_download} %{size_upload} %{time_total} %{time_connect} %{time_appconnect}\n"


def fixture(workdir):
    from vector2 import App, Limits, Reply, Request, raw, unit
    from vector2.api.certificate import dev_certificate
    from vector2.core.osfs import selector_loop_factory

    async def chunks(size):
        for _ in range(size // len(BLOCK)):
            yield BLOCK

    @unit(path="/bench")
    class Bench:
        @raw("GET", "/json", public=True)
        async def small(self, request: Request) -> Reply:
            return Reply(headers=(("content-type", "application/json"),), body=JSON_REPLY)

        @raw("GET", "/download/{mib}", public=True)
        async def download(self, request: Request) -> Reply:
            if request.params[0] not in {"1", "100"}:
                return Reply(status=404)
            size = int(request.params[0]) * MIB
            return Reply(
                headers=(("content-type", "application/octet-stream"), ("content-length", str(size))),
                body=chunks(size),
            )

        @raw("PUT", "/upload/{mib}", public=True)
        async def upload(self, request: Request) -> Reply:
            mib = request.params[0]
            if mib not in {"1", "100"} or len(request.body) != int(mib) * MIB:
                return Reply(status=400)
            if request.query == "verify":
                return Reply(body=hashlib.sha256(request.body).hexdigest().encode("ascii"))
            return Reply(status=204)

    async def serve():
        cert, key = dev_certificate(workdir)
        # The transfer fixture has a finite request cap exactly as large as
        # its largest payload. All other limits and TLS validation are active.
        app = App(Bench, limits=Limits(max_body_bytes=100 * MIB),
                  config={"server": {"http_tcp": True}})
        async with app.serve(cert=cert, key=key, persist_pulse=False) as server:
            stop = asyncio.Event()
            asyncio.get_running_loop().add_signal_handler(signal.SIGTERM, stop.set)
            print(server.port, flush=True)
            await stop.wait()

    asyncio.run(serve(), loop_factory=selector_loop_factory())


class Refused(Exception):
    """The benchmark failed its preflight or a timed transfer."""


@contextlib.contextmanager
def server(workdir, cpu):
    command = [sys.executable, str(Path(__file__).resolve()), "--fixture", str(workdir)]
    if cpu:
        command = ["taskset", "-c", cpu, *command]
    with tempfile.TemporaryFile() as errors, subprocess.Popen(
        command, cwd=workdir, stdout=subprocess.PIPE, stderr=errors, stdin=subprocess.DEVNULL,
    ) as process:
        try:
            ready, _, _ = select.select([process.stdout], [], [], 15)
            port = process.stdout.readline().strip() if ready else b""
            if not port.isdigit():
                errors.seek(0)
                detail = errors.read(2000).decode(errors="replace").strip()
                raise Refused(f"Vector server did not report a port. {detail}")
            yield process.pid, int(port)
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()


def curl_base(protocol, workdir, port, cpu=None):
    command = [
        "curl", "--disable", "--silent", "--show-error", "--fail",
        "--noproxy", "*", "--ipv4", "--resolve", f"localhost:{port}:127.0.0.1",
        "--cacert", str(workdir / ".vector" / "cert.pem"), "--tlsv1.3", "--tls-max", "1.3",
        "--connect-timeout", "12", "--max-time", "35", PROTOCOLS[protocol][0],
    ]
    return ["taskset", "-c", cpu, *command] if cpu else command


def path_for(workload):
    test, _, amount = workload.partition("-")
    return f"/bench/{test}/{amount}" if amount else f"/bench/{test}"


def prefix_path(workdir, size):
    return workdir / f"data-{size // MIB}"


def fill_payloads(workdir, sizes):
    digests = {}
    for size in sorted(set(sizes) - {0}):
        digest = hashlib.sha256()
        with prefix_path(workdir, size).open("wb") as destination:
            for _ in range(size // len(BLOCK)):
                destination.write(BLOCK)
                digest.update(BLOCK)
        digests[size] = digest.hexdigest()
    return digests


def preflight(workdir, protocol, workload, digests, server_cpu):
    method, size, _, _ = WORKLOADS[workload]
    with server(workdir, server_cpu) as (_, port):
        command = curl_base(protocol, workdir, port)
        url = f"https://localhost:{port}{path_for(workload)}"
        if method == "PUT":
            command += ["--header", "Expect:", "--upload-file", str(prefix_path(workdir, size))]
            url += "?verify"
        # Avoid holding the 100 MiB response in Python. The digest pass does
        # incur extra CPU so it runs outside all scores.
        with tempfile.TemporaryFile() as output:
            checked = subprocess.run([*command, "--write-out", "\n%{http_version}", url],
                                     stdout=output, stderr=subprocess.PIPE,
                                     check=False, timeout=40)
            if checked.returncode:
                detail = checked.stderr.decode(errors="replace").strip()
                raise Refused(f"curl preflight failed ({checked.returncode}). {detail}")
            version = PROTOCOLS[protocol][1].encode("ascii")
            suffix = b"\n" + version
            length = output.tell() - len(suffix)
            if length < 0 or output.seek(length) != length or output.read() != suffix:
                raise Refused(f"preflight did not negotiate HTTP/{version.decode()}")
            output.seek(0)
            if method == "PUT":
                match = length == 64 and output.read(64).decode("ascii") == digests[size]
            elif size:
                match = length == size
                if match:
                    output.truncate(length)
                    match = hashlib.file_digest(output, "sha256").hexdigest() == digests[size]
            else:
                match = length == len(JSON_REPLY) and output.read(length) == JSON_REPLY
            if not match:
                raise Refused("preflight did not receive the expected bytes")


def process_cpu(pid):
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return (int(stat[11]) + int(stat[12])) / CLOCK_TICKS


def memory(pid, field):
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith(field):
                return int(line.split()[1])
    except (FileNotFoundError, ProcessLookupError):
        pass
    return 0


def curl_config(port, workload, count, workdir):
    method, size, _, _ = WORKLOADS[workload]
    url = f"https://localhost:{port}{path_for(workload)}"
    upload = (f"upload-file = {json.dumps(str(prefix_path(workdir, size)), ensure_ascii=False)}\n"
              if method == "PUT" else "")
    return (f'url = "{url}"\noutput = "/dev/null"\n' + upload) * count


def read_lane(output, errors, status, protocol, workload, count):
    method, size, _, _ = WORKLOADS[workload]
    if status:
        errors.seek(0)
        detail = errors.read(1000).decode(errors="replace").strip()
        raise Refused(f"curl measured lane returned {status}. {detail}")
    output.seek(0)
    rows = [line.split() for line in output.read().decode("ascii").splitlines()]
    if len(rows) != count or any(len(row) != 9 for row in rows):
        raise Refused("curl did not report every measured transfer")
    wanted = ("204", 0, size) if method == "PUT" else ("200", size or len(JSON_REPLY), 0)
    handshakes = []
    latencies = []
    connection_ids = set()
    for code, version, connects, conn_id, down, up, total, connect, appconnect in rows:
        if version != PROTOCOLS[protocol][1] or (code, int(down), int(up)) != wanted:
            raise Refused(f"unexpected HTTP result: status {code}, version {version}, {down} in, {up} out")
        connection_ids.add(conn_id)
        latencies.append(float(total) * 1000)
        if int(connects) == 1:
            # Keep both raw timers. TCP TLS is appconnect minus connect.
            # QUIC includes transport and TLS together; do not subtract.
            tcp_seconds = float(connect) if protocol != "h3" else 0
            handshakes.append({
                "connect_ms": float(connect) * 1000,
                "appconnect_ms": float(appconnect) * 1000,
                "handshake_ms": (float(appconnect) - tcp_seconds) * 1000,
            })
        elif int(connects) != 0:
            raise Refused("curl opened an unexpected number of connections")
    if len(handshakes) != 1 or len(connection_ids) != 1 or "-1" in connection_ids:
        raise Refused("measured lane did not reuse a single connection")
    return latencies, handshakes[0]


def p99(values):
    return sorted(values)[math.ceil(.99 * len(values)) - 1]


def add_lane(stack, command, config):
    configuration = stack.enter_context(tempfile.TemporaryFile())
    configuration.write(config.encode("utf-8"))
    configuration.seek(0)
    output, errors = (stack.enter_context(tempfile.TemporaryFile()) for _ in range(2))
    process = stack.enter_context(subprocess.Popen([*command, "--config", "-"],
                                                    stdin=configuration, stdout=output, stderr=errors))
    return process, output, errors


def collect_lanes(lanes, started):
    waiting = {process.pid: process for process, _, _ in lanes}
    client_peaks = []
    client_cpu = []
    client_cpu_cores = []
    simultaneous_peak = 0
    while waiting:
        simultaneous_peak = max(simultaneous_peak, sum(memory(pid, "VmRSS:") for pid in waiting))
        for pid in tuple(waiting):
            reaped, status, usage = os.wait4(pid, os.WNOHANG)
            if reaped:
                waiting.pop(pid).returncode = os.waitstatus_to_exitcode(status)
                client_peaks.append(usage.ru_maxrss)
                cpu = usage.ru_utime + usage.ru_stime
                client_cpu.append(cpu)
                client_cpu_cores.append(cpu / max(time.monotonic() - started, 1e-9))
        if waiting:
            time.sleep(0.002)
    return client_cpu, client_peaks, client_cpu_cores, simultaneous_peak


@contextlib.contextmanager
def profile(pid, destination):
    if destination is None:
        yield
        return
    with tempfile.TemporaryFile() as errors, subprocess.Popen(
        ["perf", "record", "-F", "199", "-e", "cpu-clock:u", "--call-graph", "dwarf",
         "-p", str(pid), "-o", str(destination)],
        stdout=subprocess.DEVNULL, stderr=errors, stdin=subprocess.DEVNULL,
    ) as recorder:
        try:
            time.sleep(.15)
            yield
        finally:
            if recorder.poll() is None:
                recorder.send_signal(signal.SIGINT)
                recorder.wait(timeout=15)
            # Some perf versions write the data and then exit on our SIGINT.
            completed = recorder.returncode in (0, -signal.SIGINT, 128 + signal.SIGINT)
            if not completed or not destination.is_file() or not destination.stat().st_size:
                errors.seek(0)
                detail = errors.read(2000).decode(errors="replace").strip()
                raise Refused(f"perf record returned {recorder.returncode}. {detail}")


def measure(workdir, protocol, workload, connections, args):
    _, size, local_count, netem_count = WORKLOADS[workload]
    count = args.requests_per_connection or (netem_count if args.network == "netem" else local_count)
    client_cpus = args.client_cpus.split(",") if args.client_cpus else (None,)
    with server(workdir, args.server_cpus) as (pid, port):
        with profile(pid, args.perf_data), contextlib.ExitStack() as stack:
            config = curl_config(port, workload, count, workdir)
            start_cpu = process_cpu(pid)
            start = time.monotonic()
            lanes = [add_lane(stack, [*curl_base(protocol, workdir, port, client_cpus[i % len(client_cpus)]),
                                     "--header", "Expect:", "--write-out", WRITE_OUT], config)
                     for i in range(connections)]
            client_cpu, client_peaks, client_cores, client_peak = collect_lanes(lanes, start)
            elapsed = time.monotonic() - start
            server_cpu = process_cpu(pid) - start_cpu
            server_peak = memory(pid, "VmHWM:")
            times, handshakes = [], []
            for process, output, errors in lanes:
                latencies, handshake = read_lane(output, errors, process.returncode, protocol, workload, count)
                times.extend(latencies)
                handshakes.append(handshake)
    total_bytes = (size or len(JSON_REPLY)) * count * connections
    gibibytes = total_bytes / (1024 * MIB)
    return {
        "duration_s": elapsed, "requests": count * connections, "bytes": total_bytes,
        "requests_per_s": count * connections / elapsed,
        "mib_per_s": total_bytes / MIB / elapsed,
        "p50_ms": statistics.median(times), "p99_ms": p99(times),
        "server_cpu_s": server_cpu, "server_cpu_s_per_gib": server_cpu / gibibytes,
        "server_peak_kib": server_peak,
        "client_cpu_s": sum(client_cpu), "client_cpu_s_per_gib": sum(client_cpu) / gibibytes,
        "client_max_lane_cpu_cores": max(client_cores),
        "client_max_lane_peak_kib": max(client_peaks), "client_sampled_sum_peak_kib": client_peak,
        "handshakes": handshakes,
    }


def emit(destination, row):
    destination.write(json.dumps(row, sort_keys=True) + "\n")
    destination.flush()


def run(args):
    matrix = list(itertools.product(args.protocol or PROTOCOLS,
                                    args.workload or WORKLOADS, args.connections))
    if args.perf_data and (len(matrix) != 1 or args.rounds != 1):
        raise SystemExit("--perf-data needs a single cell and one round")
    qdisc = subprocess.run(["tc", "-j", "qdisc", "show", "dev", "lo"],
                           check=True, text=True, capture_output=True).stdout
    netem = any(item["kind"] == "netem" for item in json.loads(qdisc))
    if netem != (args.network == "netem"):
        raise SystemExit("the selected network does not match the loopback queuing discipline")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x", encoding="utf-8", newline="\n") as destination, \
            tempfile.TemporaryDirectory(prefix="p88-", dir=args.output.parent) as temporary:
        workdir = Path(temporary)
        emit(destination, {
            "type": "environment", "network": args.network, "qdisc": json.loads(qdisc),
            "kernel": os.uname().release, "python": sys.version.split()[0],
            "curl": subprocess.check_output(["curl", "--version"], text=True).splitlines()[0],
            "cpu_clock_ticks": CLOCK_TICKS, "server_cpus": args.server_cpus,
            "client_cpus": args.client_cpus, "diagnostic": args.perf_data is not None,
        })
        digests = fill_payloads(workdir, (WORKLOADS[workload][1] for _, workload, _ in matrix))
        failures = set()
        for protocol, workload in dict.fromkeys((p, w) for p, w, _ in matrix):
            try:
                preflight(workdir, protocol, workload, digests, args.server_cpus)
            except (OSError, Refused, subprocess.TimeoutExpired, ValueError) as error:
                failures.add((protocol, workload))
                emit(destination, {"type": "preflight", "protocol": protocol, "workload": workload,
                                   "error": str(error)})
            else:
                emit(destination, {"type": "preflight", "protocol": protocol, "workload": workload,
                                   "ok": True})
        errors = 0
        for round_no in range(1, args.rounds + 1):
            order = matrix.copy()
            random.Random(88 + round_no).shuffle(order)
            for protocol, workload, connections in order:
                if (protocol, workload) in failures:
                    continue
                row = {"type": "run", "round": round_no, "protocol": protocol, "workload": workload,
                       "connections": connections}
                try:
                    row.update(measure(workdir, protocol, workload, connections, args))
                except (OSError, Refused, subprocess.TimeoutExpired, ValueError) as error:
                    errors += 1
                    row["error"] = str(error)
                emit(destination, row)
        return int(errors > 0 or bool(failures))


def options():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--protocol", action="append", choices=PROTOCOLS)
    parser.add_argument("--workload", action="append", choices=WORKLOADS)
    parser.add_argument("--connections", type=int, nargs="+", default=[1, 4])
    parser.add_argument("--network", choices=("loopback", "netem"), default="loopback")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--requests-per-connection", type=int)
    parser.add_argument("--server-cpus", help="taskset CPU list for the Vector process")
    parser.add_argument("--client-cpus", help="comma-separated CPU numbers for separate curl lanes")
    parser.add_argument("--perf-data", type=Path, help="record a single diagnostic cell using perf")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.fixture is None and (args.output is None or not 1 <= args.rounds <= 20 or
                                not all(1 <= n <= 8 for n in args.connections) or
                                args.requests_per_connection is not None and
                                not 1 <= args.requests_per_connection <= 5_000):
        parser.error("choose an output, 1–20 rounds, 1–8 connections and 1–5,000 requests")
    return args


if __name__ == "__main__":
    settings = options()
    if settings.fixture is not None:
        fixture(settings.fixture)
    else:
        raise SystemExit(run(settings))
