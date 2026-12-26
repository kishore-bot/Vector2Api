"""Measure a single Vector HTTP/3 server with the Test 3 Go load client."""

import argparse
import asyncio
import importlib.util
import json
import os
from contextlib import suppress
from dataclasses import asdict, dataclass
from datetime import UTC, datetime
from pathlib import Path
import signal
from statistics import median
import sys
from vector2.core.osfs import selector_loop_factory


CONNECTIONS = 8
WARMUP = 20
DURATION = 3600
INTERVAL = 60
TIMING_TOLERANCE = 2
CLIENT_EXIT_GRACE = 30
DRAIN_GRACE = 10
RSS_DRIFT_KIB = 8 * 1024
RSS_PEAK_KIB = 16 * 1024
MAX_CLIENT_REPORT = 16 * 1024
RSS_TREND_KIB = 1024


@dataclass(frozen=True, slots=True)
class Schedule:
    duration: int = DURATION
    interval: int = INTERVAL
    tolerance: float = TIMING_TOLERANCE

    def minutes(self) -> range:
        return range(WARMUP, WARMUP + self.duration + 1, self.interval)


@dataclass(frozen=True, slots=True)
class Sample:
    seconds: float
    rss_kib: int
    fds: int
    python_tasks: int
    h3_connections: int
    native_tasks: int
    in_flight: int
    served: int
    cancelled: int
    shed: int
    refused_connections: int


@dataclass(frozen=True, slots=True)
class ClientReport:
    protocol: str | None
    seconds: float
    connections: int
    verified: int
    errors: int
    exit_code: int


def sample(server, seconds: float) -> Sample:
    """Read current process and server counters synchronously in the serving loop."""
    with open("/proc/self/status", encoding="ascii") as status:
        rss = next(int(line.split()[1]) for line in status if line.startswith("VmRSS:"))
    # Listing /proc/self/fd counts the descriptor used by the listing itself.
    fds = len(os.listdir("/proc/self/fd")) - 1
    stats = server.stats()
    connections, native_tasks = server.transport_activity()
    return Sample(seconds, rss, fds, len(asyncio.all_tasks()), connections, native_tasks,
                  stats.in_flight, stats.served, stats.cancelled, stats.shed,
                  stats.refused_connections)


def _sustained_growth(samples: list[Sample], field: str, minimum: int) -> bool:
    if len(samples) != DURATION // INTERVAL + 1:
        return False
    # Five 12-minute block medians filter transient request work and allocations.
    blocks = [median(getattr(row, field) for row in samples[start:start + 12])
              for start in range(0, len(samples) - 1, 12)]
    rises = [right - left for left, right in zip(blocks, blocks[1:])]
    return blocks[-1] - blocks[0] > minimum and min(rises) >= 0 and sum(rise > 0 for rise in rises) >= 3


def evaluate(samples: list[Sample], idle: Sample, drained: Sample,
             client: ClientReport | None, *, completion: float,
             schedule: Schedule = Schedule()) -> list[str]:
    """Return stable failure codes for the fixed one-hour soak criteria."""
    expected = schedule.minutes()
    failures = []
    if len(samples) != len(expected) or any(
        abs(row.seconds - scheduled) > schedule.tolerance
        for row, scheduled in zip(samples, expected)
    ):
        failures.append("sample_schedule")
    if completion < WARMUP + schedule.duration - schedule.tolerance:
        failures.append("client_early_exit")
    if (client is None or client.protocol != "h3" or client.seconds != schedule.duration
            or client.connections != CONNECTIONS):
        failures.append("client_report")
    if client is None or client.errors != 0 or client.exit_code != 0:
        failures.append("client_errors")
    if client is None or client.verified <= 0:
        failures.append("client_progress")

    for counter in ("cancelled", "shed", "refused_connections"):
        if any(getattr(row, counter) != 0 for row in (idle, *samples, drained)):
            failures.append(counter)
    if drained.h3_connections != 0 or drained.in_flight != 0:
        failures.append("connection_drain")
    if not samples:
        return failures
    if any(row.h3_connections != CONNECTIONS for row in samples[:-1]) or not (
        0 <= samples[-1].h3_connections <= CONNECTIONS
    ):
        failures.append("connection_load")
    if any(after.served <= before.served for before, after in zip(samples, samples[1:])):
        failures.append("server_progress")
    if client is not None and client.verified > drained.served - idle.served:
        failures.append("request_counts")
    if max(row.fds for row in samples) > samples[0].fds or drained.fds != idle.fds:
        failures.append("fd_growth")

    # One pending request per connection can vary between snapshots. Require
    # bounded counts under load and exact task recovery when all requests finish.
    early = samples[:5]
    late = samples[-6:-1] or samples[-1:]
    for counter in ("python_tasks", "native_tasks"):
        first = median(getattr(row, counter) for row in early)
        last = median(getattr(row, counter) for row in late)
        if (last - first > CONNECTIONS or _sustained_growth(samples, counter, 0)
                or getattr(drained, counter) != getattr(idle, counter)):
            failures.append(counter + "_growth")
    baseline = median(row.rss_kib for row in early)
    if median(row.rss_kib for row in late) - baseline > RSS_DRIFT_KIB:
        failures.append("rss_drift")
    if max(row.rss_kib for row in (*samples, drained)) - baseline > RSS_PEAK_KIB:
        failures.append("rss_peak")
    if _sustained_growth(samples, "rss_kib", RSS_TREND_KIB):
        failures.append("rss_sustained_growth")
    return failures


def parse_client_report(raw: bytes, exit_code: int) -> ClientReport | None:
    """Keep only approved numeric fields and a known protocol marker."""
    if len(raw) > MAX_CLIENT_REPORT:
        return None
    try:
        data = json.loads(raw)
        counts = [data[key] for key in ("connections", "ok", "errors")]
        seconds = data["seconds"]
        if not all(type(count) is int and count >= 0 for count in counts):
            return None
        if type(seconds) not in (int, float) or not 0 < seconds <= DURATION * 2:
            return None
        return ClientReport("h3" if data["proto"] == "h3" else None, seconds, *counts, exit_code)
    except (KeyError, ValueError, TypeError, OverflowError, RecursionError):
        return None


def emit(event: str, **fields) -> None:
    print(json.dumps({"event": event, **fields}, separators=(",", ":")), flush=True)


async def _read_client(process, clock) -> tuple[bytes, float]:
    try:
        await process.stdout.readexactly(MAX_CLIENT_REPORT + 1)
    except asyncio.IncompleteReadError as error:
        await process.wait()
        return error.partial, clock()
    # Stop an invalid child before its output can fill the pipe.
    return b"", clock()


async def run_soak(server, client_executable: Path, cert: Path, *,
                   schedule: Schedule = Schedule()) -> list[str]:
    """Run the external client and stream bounded, sanitized server samples."""
    loop = asyncio.get_running_loop()
    idle = sample(server, 0)
    emit("start", utc=datetime.now(UTC).isoformat(), warmup_seconds=WARMUP,
         duration_seconds=schedule.duration, interval_seconds=schedule.interval,
         timing_tolerance_seconds=schedule.tolerance, connections=CONNECTIONS,
         rss_drift_kib=RSS_DRIFT_KIB, rss_peak_kib=RSS_PEAK_KIB, rss_trend_kib=RSS_TREND_KIB,
         idle=asdict(idle))
    start = loop.time()
    process = await asyncio.create_subprocess_exec(
        str(client_executable.resolve()), "-addr", f"{server.host}:{server.port}",
        "-proto", "h3", "-ca", str(cert.resolve()), "-connections", str(CONNECTIONS),
        "-warmup", f"{WARMUP}s", "-duration", f"{schedule.duration}s", start_new_session=True,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL,
        limit=MAX_CLIENT_REPORT + 1,
    )
    capture = asyncio.create_task(_read_client(process, loop.time))
    rows = []
    report = None
    completion = 0.0
    timed_out = False
    try:
        for scheduled in schedule.minutes():
            await asyncio.wait({capture}, timeout=max(0, start + scheduled - loop.time()))
            if capture.done() and loop.time() < start + WARMUP + schedule.duration - schedule.tolerance:
                break
            await asyncio.sleep(max(0, start + scheduled - loop.time()))
            row = sample(server, loop.time() - start)
            rows.append(row)
            emit("minute", scheduled=scheduled, **asdict(row))
        try:
            async with asyncio.timeout(CLIENT_EXIT_GRACE):
                raw, stop = await asyncio.shield(capture)
                completion = stop - start
                if process.returncode is not None:
                    report = parse_client_report(raw, process.returncode)
        except TimeoutError:
            timed_out = True
    finally:
        with suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)
        # Keep reading until the pipe closes so asyncio can finish the process transport.
        await asyncio.gather(capture, return_exceptions=True)
        while await process.stdout.read(MAX_CLIENT_REPORT):
            pass
        await process.wait()

    deadline = loop.time() + DRAIN_GRACE
    while True:
        drained = sample(server, loop.time() - start)
        if ((drained.fds, drained.python_tasks, drained.native_tasks,
              drained.h3_connections, drained.in_flight)
                == (idle.fds, idle.python_tasks, idle.native_tasks, 0, 0)
                or loop.time() >= deadline):
            break
        await asyncio.sleep(0.1)
    failures = evaluate(rows, idle, drained, report, completion=completion, schedule=schedule)
    if timed_out:
        failures.append("client_timeout")
    # Keep the chart compact while the minute events retain every observed value.
    chart = [[round(row.seconds, 3), row.rss_kib, row.fds, row.python_tasks,
              row.h3_connections, row.native_tasks] for row in rows[::10]]
    emit("finish", utc=datetime.now(UTC).isoformat(), client_elapsed_seconds=completion,
         client=asdict(report) if report else None, drained=asdict(drained), failures=failures,
         chart_columns=["seconds", "rss_kib", "fds", "python_tasks", "h3_connections", "native_tasks"],
         chart=chart)
    return failures


async def _main(args) -> int:
    loop = asyncio.get_running_loop()
    runner = asyncio.current_task()
    loop.add_signal_handler(signal.SIGTERM, runner.cancel)
    try:
        return await _serve_peer(args)
    except asyncio.CancelledError:
        emit("interrupted", utc=datetime.now(UTC).isoformat())
        raise
    finally:
        loop.remove_signal_handler(signal.SIGTERM)


async def _first_child() -> None:
    """uvloop keeps /dev/null open from the first child with a pipe on. Without this child, the
    load client is the first one, and that file looks like a leak of the server."""
    child = await asyncio.create_subprocess_exec(
        sys.executable, "-I", "-c", "", stdout=asyncio.subprocess.PIPE)
    await child.communicate()


async def _serve_peer(args) -> int:
    from vector2 import App, Caller

    peer = importlib.util.spec_from_file_location("_p46_peer", args.peer)
    module = importlib.util.module_from_spec(peer)
    sys.modules[peer.name] = module
    peer.loader.exec_module(module)
    # These public demo credentials are fixed by the isolated Test 3 workload.
    app = App(module.Orders, provide=[module.Store()], config={},
              tokens={f"demo-{tenant}": Caller(tenant) for tenant in ("blue", "green")})
    async with app.serve(cert=args.cert, key=args.key, persist_pulse=False) as server:
        await _first_child()
        schedule = Schedule(duration=12, interval=2, tolerance=0.5) if args.rehearsal else Schedule()
        return int(bool(await run_soak(server, args.client, args.cert, schedule=schedule)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("client", "peer", "cert", "key"):
        parser.add_argument(f"--{flag}", type=Path, required=True)
    parser.add_argument("--rehearsal", action="store_true", help="Measure for 12 seconds after warmup.")
    try:
        raise SystemExit(asyncio.run(_main(parser.parse_args()), loop_factory=selector_loop_factory()))
    except KeyboardInterrupt:
        raise SystemExit(130) from None
    except asyncio.CancelledError:
        raise SystemExit(128 + signal.SIGTERM) from None
